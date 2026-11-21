//! Pure graph helpers for the Cascade dependency DAG.
//!
//! No database or UI imports here: every function takes plain ticket data and
//! edges so it can be unit tested and reused by both the orchestrator and the
//! UI. Convention: an edge `ticket -> depends_on` means *ticket is blocked by
//! `depends_on`*, i.e. the parent must reach `done` first.
//!
//! `layout` delegates the placement to [dagre](https://crates.io/crates/dagre),
//! the pure-Rust port of dagre.js — the Sugiyama pipeline mermaid and d2 use
//! (network-simplex ranking, barycentre crossing minimisation, Brandes-Köpf
//! coordinates, edge routing through waypoints). We only convert the result to
//! plain coordinates so the GPUI canvas can paint it without a web view.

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
        parents
            .entry(*ticket_id)
            .or_default()
            .insert(*depends_on_id);
    }
    parents
}

pub fn build_children(edges: &[Edge]) -> Parents {
    let mut children: Parents = BTreeMap::new();
    for (ticket_id, depends_on_id) in edges {
        children
            .entry(*depends_on_id)
            .or_default()
            .insert(*ticket_id);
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
    /// Top-left corner, not the centre dagre hands back.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Column index of the node (execution depth).
    pub rank: usize,
}

/// One edge of the laid-out graph, with the route dagre computed for it.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphEdge {
    pub parent: i64,
    pub child: i64,
    /// Waypoints from the parent's border to the child's border.
    pub points: Vec<(f32, f32)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphLayout {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub width: f32,
    pub height: f32,
}

pub const NODE_WIDTH: f32 = 204.0;
pub const NODE_HEIGHT: f32 = 46.0;
/// Horizontal gap between two dependency levels.
pub const RANK_GAP: f32 = 66.0;
/// Vertical gap between two nodes of the same level.
pub const NODE_GAP: f32 = 24.0;
pub const GRAPH_MARGIN: f32 = 22.0;

/// Left-to-right layered layout of the DAG, via dagre.
///
/// Edges are registered parent → child so dagre ranks ancestors first, and the
/// waypoints it returns already run from the parent's right border to the
/// child's left border. Cycles are handled by dagre's own acyclic pass, so the
/// canvas always gets coordinates even when the data is invalid.
pub fn layout(ids: &[i64], edges: &[Edge]) -> GraphLayout {
    if ids.is_empty() {
        return GraphLayout::default();
    }
    let known: BTreeSet<i64> = ids.iter().copied().collect();

    let mut graph = dagre::graph::Graph::with_options(dagre::graph::GraphOptions {
        directed: true,
        multigraph: false,
        compound: false,
    });
    for id in ids {
        graph.set_node(
            id.to_string(),
            Some(dagre::NodeLabel {
                width: f64::from(NODE_WIDTH),
                height: f64::from(NODE_HEIGHT),
                ..Default::default()
            }),
        );
    }

    let mut pairs: Vec<(i64, i64)> = Vec::new();
    for (child, parent) in edges {
        if child == parent || !known.contains(child) || !known.contains(parent) {
            continue;
        }
        if pairs.contains(&(*parent, *child)) {
            continue;
        }
        pairs.push((*parent, *child));
        graph.set_edge(
            parent.to_string(),
            child.to_string(),
            Some(dagre::EdgeLabel::default()),
            None,
        );
    }

    dagre::layout(
        &mut graph,
        Some(dagre::LayoutOptions {
            rankdir: dagre::RankDir::LR,
            nodesep: f64::from(NODE_GAP),
            ranksep: f64::from(RANK_GAP),
            marginx: f64::from(GRAPH_MARGIN),
            marginy: f64::from(GRAPH_MARGIN),
            ..Default::default()
        }),
    );

    let mut nodes: Vec<GraphNode> = graph
        .nodes()
        .iter()
        .filter_map(|key| {
            let id = key.parse::<i64>().ok()?;
            let label = graph.node(key)?;
            let (x, y) = (label.x?, label.y?);
            Some(GraphNode {
                id,
                x: (x - label.width / 2.0) as f32,
                y: (y - label.height / 2.0) as f32,
                width: label.width as f32,
                height: label.height as f32,
                rank: label.rank.unwrap_or(0).max(0) as usize,
            })
        })
        .collect();
    nodes.sort_by(|left, right| left.rank.cmp(&right.rank).then(left.y.total_cmp(&right.y)));

    let by_id: HashMap<i64, &GraphNode> = nodes.iter().map(|node| (node.id, node)).collect();
    let mut routed: Vec<GraphEdge> = Vec::with_capacity(pairs.len());
    for (parent, child) in pairs {
        let Some(label) = graph.edge(&parent.to_string(), &child.to_string(), None) else {
            continue;
        };
        let mut points: Vec<(f32, f32)> = label
            .points
            .iter()
            .map(|point| (point.x as f32, point.y as f32))
            .collect();
        let (Some(parent_node), Some(child_node)) = (by_id.get(&parent), by_id.get(&child)) else {
            continue;
        };
        snap_route(&mut points, parent_node, child_node);
        routed.push(GraphEdge {
            parent,
            child,
            points,
        });
    }

    let (graph_width, graph_height) = graph
        .graph_label::<dagre::GraphLabel>()
        .map(|label| (label.width as f32, label.height as f32))
        .unwrap_or_default();
    let width = nodes
        .iter()
        .map(|node| node.x + node.width)
        .fold(graph_width, f32::max);
    let height = nodes
        .iter()
        .map(|node| node.y + node.height)
        .fold(graph_height, f32::max);

    GraphLayout {
        nodes,
        edges: routed,
        width,
        height,
    }
}

/// Dock both ends of a route on the exact node border: dagre's first and last
/// waypoints can sit a few pixels inside the box, which reads as a line
/// piercing the card.
fn snap_route(points: &mut [(f32, f32)], parent: &GraphNode, child: &GraphNode) {
    if points.len() < 2 {
        return;
    }
    let last = points.len() - 1;
    let start = border_point(parent, points[1]);
    let end = border_point(child, points[last - 1]);
    points[0] = start;
    points[last] = end;
}

/// Where the segment `centre -> toward` leaves the node's rectangle.
fn border_point(node: &GraphNode, toward: (f32, f32)) -> (f32, f32) {
    let center_x = node.x + node.width / 2.0;
    let center_y = node.y + node.height / 2.0;
    let dx = toward.0 - center_x;
    let dy = toward.1 - center_y;
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        return (center_x + node.width / 2.0, center_y);
    }
    let tx = if dx.abs() > 0.01 {
        (node.width / 2.0) / dx.abs()
    } else {
        f32::INFINITY
    };
    let ty = if dy.abs() > 0.01 {
        (node.height / 2.0) / dy.abs()
    } else {
        f32::INFINITY
    };
    let scale = tx.min(ty).min(1.0);
    (center_x + dx * scale, center_y + dy * scale)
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
        assert_eq!(
            cycle.iter().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from([1, 2, 3])
        );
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
        assert_eq!(
            critical_path(&data, &[(2, 1), (3, 2), (3, 1)]),
            vec![1, 2, 3]
        );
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
        assert_eq!(graph.nodes.len(), 4);
        for edge in &graph.edges {
            assert!(
                by_id[&edge.parent].rank < by_id[&edge.child].rank
                    || by_id[&edge.parent].x < by_id[&edge.child].x,
                "parents must sit left of their children"
            );
        }
        assert!(graph.width > 0.0 && graph.height > 0.0);
        assert_eq!(graph.edges.len(), 4);
        assert!(graph.edges.iter().all(|edge| edge.points.len() >= 2));
    }

    #[test]
    fn layout_nodes_never_overlap() {
        let ids = [1, 2, 3, 4, 5, 6];
        let graph = layout(&ids, &[(2, 1), (3, 1), (4, 2), (5, 2), (6, 3)]);
        for (index, left) in graph.nodes.iter().enumerate() {
            for right in graph.nodes.iter().skip(index + 1) {
                let apart = left.x + left.width <= right.x
                    || right.x + right.width <= left.x
                    || left.y + left.height <= right.y
                    || right.y + right.height <= left.y;
                assert!(apart, "nodes {} and {} overlap", left.id, right.id);
            }
        }
    }

    #[test]
    fn edges_start_and_end_on_node_borders() {
        let ids = [1, 2, 3];
        let graph = layout(&ids, &[(2, 1), (3, 2)]);
        let by_id: HashMap<i64, &GraphNode> =
            graph.nodes.iter().map(|node| (node.id, node)).collect();
        let epsilon = 0.5;
        for edge in &graph.edges {
            let parent = by_id[&edge.parent];
            let child = by_id[&edge.child];
            let start = edge.points.first().copied().unwrap();
            let end = edge.points.last().copied().unwrap();
            assert!(
                (start.0 - (parent.x + parent.width)).abs() < epsilon
                    || (start.1 - parent.y).abs() < epsilon
                    || (start.1 - (parent.y + parent.height)).abs() < epsilon,
                "edge leaves the parent border: {start:?}"
            );
            assert!(
                (end.0 - child.x).abs() < epsilon
                    || (end.1 - child.y).abs() < epsilon
                    || (end.1 - (child.y + child.height)).abs() < epsilon,
                "edge stops on the child border: {end:?}"
            );
        }
    }

    #[test]
    fn layout_survives_a_cycle() {
        let graph = layout(&[1, 2], &[(1, 2), (2, 1)]);
        assert_eq!(graph.nodes.len(), 2);
        assert!(graph
            .nodes
            .iter()
            .all(|node| node.x.is_finite() && node.y.is_finite()));
    }
}
