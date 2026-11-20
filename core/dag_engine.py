"""Pure graph helpers for the Cascade dependency DAG.

No database or UI imports here: every function takes plain ticket objects /
edges so it can be unit tested and reused by both the orchestrator and the UI.
Convention: an edge ``ticket -> depends_on`` means *ticket is blocked by
depends_on*, i.e. the parent must reach ``done`` first.
"""

from __future__ import annotations

from collections import defaultdict, deque
from collections.abc import Iterable, Sequence
from typing import Protocol

from i18n import t

from .models import STATUS_META


class TicketLike(Protocol):
    id: int
    code: str
    title: str
    status: str


class CycleError(ValueError):
    """Raised when the dependency graph contains a cycle."""

    def __init__(self, cycle: list[int]) -> None:
        self.cycle = cycle
        super().__init__("Dependency cycle: " + " → ".join(str(node) for node in cycle))


def build_parents(edges: Iterable[tuple[int, int]]) -> dict[int, set[int]]:
    """Map each ticket id to the set of tickets it depends on."""
    parents: dict[int, set[int]] = defaultdict(set)
    for ticket_id, depends_on_id in edges:
        parents[ticket_id].add(depends_on_id)
    return dict(parents)


def build_children(edges: Iterable[tuple[int, int]]) -> dict[int, set[int]]:
    children: dict[int, set[int]] = defaultdict(set)
    for ticket_id, depends_on_id in edges:
        children[depends_on_id].add(ticket_id)
    return dict(children)


def detect_cycle(ids: Sequence[int], edges: Iterable[tuple[int, int]]) -> list[int] | None:
    """Return one cycle as a list of ids (first repeated at the end) or None."""
    parents = build_parents(edges)
    state: dict[int, int] = {}  # 0 = visiting, 1 = done
    stack: list[int] = []

    def visit(node: int) -> list[int] | None:
        state[node] = 0
        stack.append(node)
        for parent in sorted(parents.get(node, ())):
            if parent not in ids:
                continue
            if state.get(parent) == 0:
                start = stack.index(parent)
                return stack[start:] + [parent]
            if state.get(parent) is None:
                found = visit(parent)
                if found:
                    return found
        state[node] = 1
        stack.pop()
        return None

    for node in ids:
        if state.get(node) is None:
            cycle = visit(node)
            if cycle:
                return cycle
    return None


def topological_order(ids: Sequence[int], edges: Iterable[tuple[int, int]]) -> list[int]:
    """Kahn's algorithm, parents first. Raises :class:`CycleError`."""
    edge_list = list(edges)
    parents = build_parents(edge_list)
    indegree = {node: 0 for node in ids}
    children = build_children(edge_list)
    for ticket_id in ids:
        for parent in parents.get(ticket_id, ()):
            if parent in indegree:
                indegree[ticket_id] += 1
    queue = deque(sorted(node for node, degree in indegree.items() if degree == 0))
    order: list[int] = []
    while queue:
        node = queue.popleft()
        order.append(node)
        for child in sorted(children.get(node, ())):
            if child not in indegree:
                continue
            indegree[child] -= 1
            if indegree[child] == 0:
                queue.append(child)
    if len(order) != len(indegree):
        cycle = detect_cycle(ids, edges)
        raise CycleError(cycle or [])
    return order


def execution_waves(tickets: Sequence[TicketLike], edges: Iterable[tuple[int, int]]) -> list[list[int]]:
    """Group ids by dependency depth: wave 0 can start immediately."""
    ids = [ticket.id for ticket in tickets]
    parents = build_parents(edges)
    depth: dict[int, int] = {}

    order = topological_order(ids, edges)
    for node in order:
        parent_depths = [depth[p] for p in parents.get(node, ()) if p in depth]
        depth[node] = (max(parent_depths) + 1) if parent_depths else 0
    waves: dict[int, list[int]] = defaultdict(list)
    for node, level in depth.items():
        waves[level].append(node)
    return [sorted(waves[level]) for level in sorted(waves)]


def ready_ticket_ids(tickets: Sequence[TicketLike], edges: Iterable[tuple[int, int]]) -> list[int]:
    """Tickets in ``ready`` whose every parent is ``done``."""
    parents = build_parents(edges)
    by_id = {ticket.id: ticket for ticket in tickets}
    ready: list[int] = []
    for ticket in tickets:
        if ticket.status != "ready":
            continue
        if all(by_id.get(parent) is not None and by_id[parent].status == "done" for parent in parents.get(ticket.id, ())):
            ready.append(ticket.id)
    return ready


def blocked_ticket_ids(tickets: Sequence[TicketLike], edges: Iterable[tuple[int, int]]) -> dict[int, list[int]]:
    """Map ticket id -> ids of parents still preventing execution."""
    parents = build_parents(edges)
    by_id = {ticket.id: ticket for ticket in tickets}
    blocked: dict[int, list[int]] = {}
    for ticket, parent_ids in parents.items():
        if ticket not in by_id:
            continue
        pending = [p for p in sorted(parent_ids) if p in by_id and by_id[p].status != "done"]
        if pending:
            blocked[ticket] = pending
    return blocked


def critical_path(tickets: Sequence[TicketLike], edges: Iterable[tuple[int, int]]) -> list[int]:
    """Longest chain of dependencies (unweighted) — the flow's backbone."""
    ids = [ticket.id for ticket in tickets]
    parents = build_parents(edges)
    order = topological_order(ids, edges)
    length: dict[int, int] = {}
    previous: dict[int, int | None] = {}
    for node in order:
        best, best_parent = 0, None
        for parent in parents.get(node, ()):
            if parent in length and length[parent] > best:
                best, best_parent = length[parent], parent
        length[node] = best + 1
        previous[node] = best_parent
    if not length:
        return []
    end = max(length, key=lambda node: length[node])
    path: list[int] = []
    cursor: int | None = end
    while cursor is not None:
        path.append(cursor)
        cursor = previous.get(cursor)
    return list(reversed(path))


# --------------------------------------------------------------------------- #
# Mermaid rendering
# --------------------------------------------------------------------------- #


def _escape(text: str) -> str:
    return (
        text.replace("&", "&amp;")
        .replace('"', "&quot;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("[", "&#91;")
        .replace("]", "&#93;")
        .replace("{", "&#123;")
        .replace("}", "&#125;")
        .replace("\n", " ")
    )


def _short(text: str, limit: int = 34) -> str:
    text = " ".join(text.split())
    return text if len(text) <= limit else text[: limit - 1].rstrip() + "…"


def mermaid_diagram(
    tickets: Sequence[TicketLike],
    edges: Iterable[tuple[int, int]],
    *,
    direction: str = "LR",
) -> str:
    """Build a Mermaid flowchart for the ticket DAG."""
    edge_list = list(edges)
    ids = [ticket.id for ticket in tickets]
    cycle = detect_cycle(ids, edge_list)
    cycle_nodes = set(cycle or [])
    children = build_children(edge_list)
    parents = build_parents(edge_list)

    lines: list[str] = [f"flowchart {direction}"]
    for status, meta in STATUS_META.items():
        lines.append(
            f"  classDef {status} fill:{meta['dot']}22,stroke:{meta['dot']},stroke-width:1.5px,color:#E6E8EE"
        )
    lines.append("  classDef bottleneck stroke:#6366F1,stroke-width:3px")
    lines.append("  classDef cycle stroke:#EF4444,stroke-width:3px,color:#FCA5A5")
    lines.append("  classDef blocked opacity:0.55,stroke-dasharray:4 3")

    if not tickets:
        label = _escape(t("dag.empty_node"))
        lines.append(f'  empty["{label}"]:::backlog')
        return "\n".join(lines)

    for ticket in tickets:
        node = f"t{ticket.id}"
        label = _escape(f"{ticket.code} · {_short(ticket.title)}")
        lines.append(f'  {node}["{label}"]:::{ticket.status}')

    for child, parent in sorted(edge_list):
        lines.append(f"  t{parent} --> t{child}")

    for ticket in tickets:
        node = f"t{ticket.id}"
        classes: list[str] = []
        if ticket.id in cycle_nodes:
            classes.append("cycle")
        if len(children.get(ticket.id, ())) >= 2:
            classes.append("bottleneck")
        pending_parents = [p for p in parents.get(ticket.id, ()) if p in ids]
        if ticket.status in ("backlog", "spec", "ready") and any(
            next((t.status for t in tickets if t.id == p), "done") != "done" for p in pending_parents
        ):
            classes.append("blocked")
        if classes:
            lines.append(f"  class {node} " + ",".join(classes))
    return "\n".join(lines)
