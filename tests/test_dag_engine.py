"""Tests for the pure DAG helpers (no database, no UI)."""

from __future__ import annotations

from dataclasses import dataclass

import pytest

from core import dag_engine


@dataclass
class FakeTicket:
    id: int
    code: str
    title: str
    status: str = "ready"


def tickets(*statuses: str) -> list[FakeTicket]:
    return [FakeTicket(id=index + 1, code=f"CASC-{index + 1}", title=f"Ticket {index + 1}", status=status) for index, status in enumerate(statuses)]


def test_detect_cycle_returns_cycle_path() -> None:
    edges = [(2, 1), (3, 2), (1, 3)]
    cycle = dag_engine.detect_cycle([1, 2, 3], edges)
    assert cycle is not None
    assert cycle[0] == cycle[-1]
    assert set(cycle) == {1, 2, 3}


def test_detect_cycle_none_for_dag() -> None:
    assert dag_engine.detect_cycle([1, 2, 3], [(2, 1), (3, 2)]) is None


def test_topological_order_parents_first() -> None:
    assert dag_engine.topological_order([3, 2, 1], [(3, 2), (2, 1)]) == [1, 2, 3]


def test_topological_order_raises_on_cycle() -> None:
    with pytest.raises(dag_engine.CycleError):
        dag_engine.topological_order([1, 2], [(1, 2), (2, 1)])


def test_ready_ticket_ids_require_done_parents() -> None:
    data = tickets("ready", "ready", "ready")
    assert dag_engine.ready_ticket_ids(data, [(2, 1), (3, 2)]) == [1]
    data[0].status = "done"
    assert dag_engine.ready_ticket_ids(data, [(2, 1), (3, 2)]) == [2]


def test_execution_waves() -> None:
    data = tickets("done", "done", "ready", "ready")
    assert dag_engine.execution_waves(data, [(2, 1), (3, 2), (3, 1)]) == [[1, 4], [2], [3]]


def test_critical_path() -> None:
    data = tickets("done", "done", "ready", "ready")
    assert dag_engine.critical_path(data, [(2, 1), (3, 2), (3, 1)]) == [1, 2, 3]


def test_blocked_ticket_ids() -> None:
    data = tickets("done", "ready", "ready")
    assert dag_engine.blocked_ticket_ids(data, [(2, 1), (3, 2)]) == {3: [2]}


def test_mermaid_marks_bottleneck_and_sanitises_labels() -> None:
    data = tickets("done", "ready", "ready")
    data[0].title = 'Cache "Redis" [v2] & co'
    diagram = dag_engine.mermaid_diagram(data, [(2, 1), (3, 1)])
    assert diagram.startswith("flowchart LR")
    assert "classDef done" in diagram
    assert "t1 --> t2" in diagram
    assert "&quot;Redis&quot;" in diagram
    assert "bottleneck" in diagram
