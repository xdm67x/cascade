//! Pure graph helpers for the Cascade dependency DAG.
//!
//! No database or UI imports here: every function takes plain ticket data and
//! edges so it can be unit tested and reused by both the orchestrator and the
//! UI. Convention: an edge `ticket -> depends_on` means *ticket is blocked by
//! `depends_on`*, i.e. the parent must reach `done` first.
//!
//! `layout` replaces the Mermaid/dagre rendering of the Python version: the
//! graph is ranked here (longest path from the roots, barycentre ordering to
//! reduce crossings) and drawn natively by the GPUI DAG canvas.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::models::{Edge, Status};

/// Anything with the fields the scheduler needs (tickets or lightweight refs).
pub trait TicketLike {
    fn id(&self) -> i64;
    fn status(&self) -> Status;
}

impl TicketLike for crate::models::Ticket {
    fn id(&self) -> i64 {
        self.id
    }

    fn status(&self) -> Status {
        self.status
    }
}

impl TicketLike for crate::models::TicketRef {
    fn id(&self) -> i64 {
        self.id
    }

    fn status(&self) -> Status {
        self.status
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("dependency cycle: {cycle:?}")]
pub struct CycleError {
    pub cycle: Vec<i64>,
}

impl CycleError {
    pub fn path(&self) -> String {
        self.cycle
            .iter()
            .map(|node| node.to_string())
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

pub type Parents = BTreeMap<i64, BTreeSet<i64>>;

/// Map each ticket id to the set of tickets it depends on.
pub fn build_parents(edges: &[Edge]) -> Parents {
    let mut parents: Parents = BTreeMap::new();
    for (ticket_id, depends_on_id) in edges {
        parents.entry(*ticket_id).or_default().insert(*depends_on_id);
    }
    parents
}

pub fn build_children(edges: &[Edge]) -> Parents {
    let mut children: Parents = BTreeMap::new();
    for (ticket_id, depends_on_id) in edges {
        children.entry(*depends_on_id).or_default().insert(*ticket_id);
    }
    children
}

/// Return one cycle as a list of ids (first repeated at the end) or `None`.
pub fn detect_cycle(ids: &[i64], edges: &[Edge]) -> Option<Vec<i64>> {
    let parents = build_parents(edges);
    let known: BTreeSet<i64> = ids.iter().copied().collect();

    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }

    fn visit(
        node: i64,
        parents: &Parents,
        known: &BTreeSet<i64>,
        marks: &mut HashMap<i64, Mark>,
        stack: &mut Vec<i64>,
    ) -> Option<Vec<i64>> {
        marks.insert(node, Mark::Visiting);
        stack.push(node);
        if let Some(parent_ids) = parents.get(&node) {
            for parent in parent_ids {
                if !known.contains(parent) {
                    continue;
                }
                match marks.get(parent) {
                    Some(Mark::Visiting) => {
                        let start = stack.iter().position(|id| id == parent).unwrap_or(0);
                        let mut cycle = stack[start..].to_vec();
                        cycle.push(*parent);
                        return Some(cycle);
                    }
                    Some(Mark::Done) => {}
                    None => {
                        if let Some(found) = visit(*parent, parents, known, marks, stack) {
                            return Some(found);
                        }
                    }
                }
            }
        }
        marks.insert(node, Mark::Done);
        stack.pop();
        None
    }

    let mut marks: HashMap<i64, Mark> = HashMap::new();
    let mut stack: Vec<i64> = Vec::new();
    for node in ids {
        if !marks.contains_key(node) {
            if let Some(cycle) = visit(*node, &parents, &known, &mut marks, &mut stack) {
                return Some(cycle);
            }
        }
    }
    None
}

/// Kahn's algorithm, parents first. Fails on a cycle.
pub fn topological_order(ids: &[i64], edges: &[Edge]) -> Result<Vec<i64>, CycleError> {
    let parents = build_parents(edges);
    let children = build_children(edges);
    let mut indegree: BTreeMap<i64, usize> = ids.iter().map(|id| (*id, 0)).collect();
    for ticket_id in ids {
        if let Some(parent_ids) = parents.get(ticket_id) {
            for parent in parent_ids {
                if indegree.contains_key(parent) {
                    indegree.insert(*ticket_id, indegree[ticket_id] + 1);
                }
            }
        }
    }

    let mut queue: VecDeque<i64> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut order = Vec::with_capacity(ids.len());
    while let Some(node) = queue.pop_front() {
        order.push(node);
        if let Some(child_ids) = children.get(&node) {
            for child in child_ids {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree -= 1;
                    if *degree == 0 {
                        queue.push_back(*child);
                    }
                }
            }
        }
    }
    if order.len() != indegree.len() {
        let cycle = detect_cycle(ids, edges).unwrap_or_default();
        return Err(CycleError { cycle });
    }
    Ok(order)
}

/// Group ids by dependency depth: wave 0 can start immediately.
pub fn execution_waves<T: TicketLike>(
    tickets: &[T],
    edges: &[Edge],
) -> Result<Vec<Vec<i64>>, CycleError> {
    let ids: Vec<i64> = tickets.iter().map(TicketLike::id).collect();
    let parents = build_parents(edges);
    let order = topological_order(&ids, edges)?;
    let mut depth: HashMap<i64, usize> = HashMap::new();
    for node in order {
        let deepest = parents
            .get(&node)
            .map(|parent_ids| {
                parent_ids
                    .iter()
                    .filter_map(|parent| depth.get(parent).copied())
                    .max()
            })
            .unwrap_or(None);
        depth.insert(node, deepest.map(|value| value + 1).unwrap_or(0));
    }
    let mut waves: BTreeMap<usize, Vec<i64>> = BTreeMap::new();
    for (node, level) in &depth {
        waves.entry(*level).or_default().push(*node);
    }
    Ok(waves
        .into_values()
        .map(|mut wave| {
            wave.sort_unstable();
            wave
        })
        .collect())
}

/// Tickets in `ready` whose every parent is `done`.
pub fn ready_ticket_ids<T: TicketLike>(tickets: &[T], edges: &[Edge]) -> Vec<i64> {
    let parents = build_parents(edges);
    let by_id: HashMap<i64, &T> = tickets.iter().map(|ticket| (ticket.id(), ticket)).collect();
    tickets
        .iter()
        .filter(|ticket| ticket.status() == Status::Ready)
        .filter(|ticket| {
            parents
                .get(&ticket.id())
                .map(|parent_ids| {
                    parent_ids.iter().all(|parent| {
                        by_id
                            .get(parent)
                            .map(|value| value.status() == Status::Done)
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(true)
        })
        .map(TicketLike::id)
        .collect()
}

/// Map ticket id -> ids of parents still preventing execution.
pub fn blocked_ticket_ids<T: TicketLike>(tickets: &[T], edges: &[Edge]) -> BTreeMap<i64, Vec<i64>> {
    let parents = build_parents(edges);
    let by_id: HashMap<i64, &T> = tickets.iter().map(|ticket| (ticket.id(), ticket)).collect();
    let mut blocked = BTreeMap::new();
    for (ticket_id, parent_ids) in &parents {
        if !by_id.contains_key(ticket_id) {
            continue;
        }
        let pending: Vec<i64> = parent_ids
            .iter()
            .filter(|parent| {
                by_id
                    .get(parent)
                    .map(|value| value.status() != Status::Done)
                    .unwrap_or(false)
            })
            .copied()
            .collect();
        if !pending.is_empty() {
            blocked.insert(*ticket_id, pending);
        }
    }
    blocked
}

/// Longest chain of dependencies (unweighted) — the flow's backbone.
pub fn critical_path<T: TicketLike>(tickets: &[T], edges: &[Edge]) -> Vec<i64> {
    let ids: Vec<i64> = tickets.iter().map(TicketLike::id).collect();
    let parents = build_parents(edges);
    let Ok(order) = topological_order(&ids, edges) else {
        return Vec::new();
    };
    let mut length: HashMap<i64, usize> = HashMap::new();
    let mut previous: HashMap<i64, Option<i64>> = HashMap::new();
    for node in order {
        let mut best = 0;
        let mut best_parent = None;
        if let Some(parent_ids) = parents.get(&node) {
            for parent in parent_ids {
                if let Some(parent_length) = length.get(parent) {
                    if *parent_length > best {
                        best = *parent_length;
                        best_parent = Some(*parent);
                    }
                }
            }
        }
        length.insert(node, best + 1);
        previous.insert(node, best_parent);
    }
    let Some(end) = length
        .iter()
        .max_by_key(|(node, value)| (**value, **node))
        .map(|(node, _)| *node)
    else {
        return Vec::new();
    };
    let mut path = Vec::new();
    let mut cursor = Some(end);
    while let Some(node) = cursor {
        path.push(node);
        cursor = previous.get(&node).copied().flatten();
    }
    path.reverse();
    path
}

// --------------------------------------------------------------------------- //
// Native layout for the DAG canvas
// --------------------------------------------------------------------------- //

/// One node of the laid-out graph, in graph coordinates (pixels, unscaled).
#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    pub id: i64,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Column index of the node (execution depth).
    pub rank: usize,
}

/// One edge of the laid-out graph, parents drawn before children.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphEdge {
    pub parent: i64,
    pub child: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphLayout {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub width: f32,
    pub height: f32,
}

pub const NODE_WIDTH: f32 = 196.0;
pub const NODE_HEIGHT: f32 = 44.0;
pub const COLUMN_GAP: f32 = 72.0;
pub const ROW_GAP: f32 = 22.0;
pub const GRAPH_MARGIN: f32 = 18.0;

/// Compute the left-to-right layered layout of the DAG.
///
/// Ranking uses the longest path from a root so every edge points to the
/// right, and two barycentre passes order the nodes inside a rank to keep the
/// crossing count low. Cyclic graphs fall back to input order instead of
/// looping: the UI shows the cycle banner in that case.
pub fn layout(ids: &[i64], edges: &[Edge]) -> GraphLayout {
    let known: BTreeSet<i64> = ids.iter().copied().collect();
    let edges: Vec<GraphEdge> = edges
        .iter()
        .filter(|(child, parent)| known.contains(child) && known.contains(parent))
        .map(|(child, parent)| GraphEdge {
            parent: *parent,
            child: *child,
        })
        .collect();
    if ids.is_empty() {
        return GraphLayout::default();
    }

    let parents = build_parents(
        &edges
            .iter()
            .map(|edge| (edge.child, edge.parent))
            .collect::<Vec<_>>(),
    );
    let children = build_children(
        &edges
            .iter()
            .map(|edge| (edge.child, edge.parent))
            .collect::<Vec<_>>(),
    );

    // Rank = longest path from a root (Kahn order keeps it cycle-safe).
    let mut rank: HashMap<i64, usize> = ids.iter().map(|id| (*id, 0)).collect();
    if let Ok(order) = topological_order(ids, &edges.iter().map(|e| (e.child, e.parent)).collect::<Vec<_>>()) {
        for node in order {
            let mut next = 0;
            if let Some(parent_ids) = parents.get(&node) {
                for parent in parent_ids {
                    next = next.max(rank.get(parent).copied().unwrap_or(0) + 1);
                }
            }
            rank.insert(node, next);
        }
    }

    let max_rank = rank.values().copied().max().unwrap_or(0);
    let mut columns: Vec<Vec<i64>> = vec![Vec::new(); max_rank + 1];
    for id in ids {
        columns[rank[id]].push(*id);
    }

    // Barycentre ordering: place nodes under the average row of their parents,
    // then push them apart to keep a stable gap.
    let mut row: HashMap<i64, f32> = HashMap::new();
    for (index, column) in columns.iter().enumerate() {
        for (position, id) in column.iter().enumerate() {
            row.insert(*id, position as f32 + if index == 0 { 0.5 } else { 0.0 });
        }
    }
    for _ in 0..2 {
        for (index, column) in columns.iter_mut().enumerate() {
            if index == 0 {
                continue;
            }
            column.sort_by(|a, b| {
                let score = |id: &i64| {
                    parents
                        .get(id)
                        .map(|parent_ids| {
                            let values: Vec<f32> = parent_ids
                                .iter()
                                .filter_map(|parent| row.get(parent).copied())
                                .collect();
                            if values.is_empty() {
                                f32::MAX
                            } else {
                                values.iter().sum::<f32>() / values.len() as f32
                            }
                        })
                        .unwrap_or(f32::MAX)
                };
                score(a).partial_cmp(&score(b)).unwrap_or(std::cmp::Ordering::Equal)
            });
            for (position, id) in column.iter().enumerate() {
                row.insert(*id, position as f32);
            }
        }
    }

    // Reverse pass: align parents over the average row of their children.
    for (index, column) in columns.iter_mut().enumerate().rev() {
        if index == max_rank {
            continue;
        }
        column.sort_by(|a, b| {
            let score = |id: &i64| {
                children
                    .get(id)
                    .map(|child_ids| {
                        let values: Vec<f32> = child_ids
                            .iter()
                            .filter_map(|child| row.get(child).copied())
                            .collect();
                        if values.is_empty() {
                            f32::MAX
                        } else {
                            values.iter().sum::<f32>() / values.len() as f32
                        }
                    })
                    .unwrap_or(f32::MAX)
            };
            score(a).partial_cmp(&score(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        for (position, id) in column.iter().enumerate() {
            row.insert(*id, position as f32);
        }
    }

    // Convert ranks/rows into pixel coordinates, centring each column.
    let tallest = columns.iter().map(Vec::len).max().unwrap_or(1) as f32;
    let mut nodes = Vec::with_capacity(ids.len());
    for (index, column) in columns.iter().enumerate() {
        let column_height =
            column.len() as f32 * NODE_HEIGHT + (column.len().saturating_sub(1)) as f32 * ROW_GAP;
        let offset = (tallest * NODE_HEIGHT + (tallest - 1.0) * ROW_GAP - column_height) / 2.0;
        for (position, id) in column.iter().enumerate() {
            nodes.push(GraphNode {
                id: *id,
                x: GRAPH_MARGIN + index as f32 * (NODE_WIDTH + COLUMN_GAP),
                y: GRAPH_MARGIN + offset + position as f32 * (NODE_HEIGHT + ROW_GAP),
                width: NODE_WIDTH,
                height: NODE_HEIGHT,
                rank: index,
            });
        }
    }
    nodes.sort_by(|left, right| {
        left.rank
            .cmp(&right.rank)
            .then(left.y.partial_cmp(&right.y).unwrap_or(std::cmp::Ordering::Equal))
    });

    let width = if nodes.is_empty() {
        0.0
    } else {
        nodes.iter().map(|node| node.x + node.width).fold(0.0, f32::max) + GRAPH_MARGIN
    };
    let height = if nodes.is_empty() {
        0.0
    } else {
        nodes.iter().map(|node| node.y + node.height).fold(0.0, f32::max) + GRAPH_MARGIN
    };
    GraphLayout {
        nodes,
        edges,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TicketRef;

    fn tickets(statuses: &[Status]) -> Vec<TicketRef> {
        statuses
            .iter()
            .enumerate()
            .map(|(index, status)| TicketRef {
                id: index as i64 + 1,
                code: format!("CASC-{}", index + 1),
                title: format!("Ticket {}", index + 1),
                status: *status,
            })
            .collect()
    }

    #[test]
    fn detects_cycle_path() {
        let cycle = detect_cycle(&[1, 2, 3], &[(2, 1), (3, 2), (1, 3)]).unwrap();
        assert_eq!(cycle.first(), cycle.last());
        assert_eq!(cycle.iter().copied().collect::<BTreeSet<_>>(), BTreeSet::from([1, 2, 3]));
    }

    #[test]
    fn no_cycle_for_dag() {
        assert_eq!(detect_cycle(&[1, 2, 3], &[(2, 1), (3, 2)]), None);
    }

    #[test]
    fn topological_order_is_parents_first() {
        assert_eq!(
            topological_order(&[3, 2, 1], &[(3, 2), (2, 1)]).unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn topological_order_fails_on_cycle() {
        let error = topological_order(&[1, 2], &[(1, 2), (2, 1)]).unwrap_err();
        assert!(!error.cycle.is_empty());
    }

    #[test]
    fn ready_requires_done_parents() {
        let mut data = tickets(&[Status::Ready, Status::Ready, Status::Ready]);
        assert_eq!(ready_ticket_ids(&data, &[(2, 1), (3, 2)]), vec![1]);
        data[0].status = Status::Done;
        assert_eq!(ready_ticket_ids(&data, &[(2, 1), (3, 2)]), vec![2]);
    }

    #[test]
    fn execution_waves_group_by_depth() {
        let data = tickets(&[Status::Done, Status::Done, Status::Ready, Status::Ready]);
        assert_eq!(
            execution_waves(&data, &[(2, 1), (3, 2), (3, 1)]).unwrap(),
            vec![vec![1, 4], vec![2], vec![3]]
        );
    }

    #[test]
    fn critical_path_is_the_longest_chain() {
        let data = tickets(&[Status::Done, Status::Done, Status::Ready, Status::Ready]);
        assert_eq!(critical_path(&data, &[(2, 1), (3, 2), (3, 1)]), vec![1, 2, 3]);
    }

    #[test]
    fn blocked_lists_pending_parents() {
        let data = tickets(&[Status::Done, Status::Ready, Status::Ready]);
        let blocked = blocked_ticket_ids(&data, &[(2, 1), (3, 2)]);
        assert_eq!(blocked.get(&3).map(Vec::as_slice), Some(&[2][..]));
    }

    #[test]
    fn layout_ranks_every_edge_left_to_right() {
        let ids = [1, 2, 3, 4];
        let graph = layout(&ids, &[(2, 1), (3, 2), (3, 1), (4, 1)]);
        let by_id: HashMap<i64, &GraphNode> =
            graph.nodes.iter().map(|node| (node.id, node)).collect();
        assert_eq!(by_id[&1].rank, 0);
        assert_eq!(by_id[&2].rank, 1);
        assert_eq!(by_id[&3].rank, 2);
        assert_eq!(by_id[&4].rank, 1);
        assert!(by_id[&4].y != by_id[&2].y, "nodes of a rank must not overlap");
        assert!(graph.width > 0.0 && graph.height > 0.0);
        assert_eq!(graph.edges.len(), 4);
    }

    #[test]
    fn layout_survives_a_cycle() {
        let graph = layout(&[1, 2], &[(1, 2), (2, 1)]);
        assert_eq!(graph.nodes.len(), 2);
    }
}
