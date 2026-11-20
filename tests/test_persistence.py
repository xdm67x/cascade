"""Persistence + orchestrator integration tests (real aiosqlite, dry-run agents)."""

from __future__ import annotations

import asyncio
from pathlib import Path

import pytest
import pytest_asyncio

from config import config_manager
from core.database import Database
from core.models import ProjectDTO
from core.orchestrator import Orchestrator


@pytest.fixture()
def database(tmp_path: Path) -> Database:
    return Database(tmp_path / "test.db")


@pytest_asyncio.fixture()
async def project(database: Database, tmp_path: Path) -> ProjectDTO:
    await database.init(seed=False)
    repo = tmp_path / "repo"
    repo.mkdir()
    (repo / "pyproject.toml").write_text("[project]\nname='demo'\n", encoding="utf-8")
    return await database.create_project(name="Casc", path=repo, init_git=True)


@pytest.mark.asyncio
async def test_crud_and_dependency_cycle_refusal(database: Database, project: ProjectDTO) -> None:
    first = await database.create_ticket(
        title="Cache Redis", agent_role="coder", status="ready", project_id=project.id
    )
    second = await database.create_ticket(
        title="Tests du cache", agent_role="coder", status="ready", project_id=project.id
    )
    third = await database.create_ticket(
        title="Docs", agent_role="architect", status="ready", project_id=project.id
    )

    ok, _ = await database.set_dependencies(second.id, [first.id])
    assert ok
    ok, _ = await database.set_dependencies(third.id, [second.id])
    assert ok

    ok, message = await database.set_dependencies(first.id, [third.id])
    assert not ok
    assert "Cycle" in message
    assert first.code == "CASC-1"

    ticket = await database.get_ticket(third.id)
    assert ticket is not None
    assert [parent.code for parent in ticket.parents] == ["CASC-2"]
    assert ticket.blocked is True

    await database.set_status(first.id, "done")
    await database.set_status(second.id, "done")
    refreshed = await database.get_ticket(third.id)
    assert refreshed is not None and refreshed.blocked is False

    await database.add_log(third.id, "info", "hello")
    logs = await database.logs(third.id)
    assert [entry.message for entry in logs][-1] == "hello"

    await database.delete_ticket(second.id)
    assert await database.get_ticket(second.id) is None
    remaining = await database.get_ticket(third.id)
    assert remaining is not None and remaining.parents == []
    await database.dispose()


@pytest.mark.asyncio
async def test_dry_run_flow_executes_cascade_in_order(
    database: Database, project: ProjectDTO
) -> None:
    config_manager.update(dry_run=True, auto_validate=True, max_parallel=3)

    parent = await database.create_ticket(
        title="Mettre en place un cache Redis", status="ready", project_id=project.id
    )
    child = await database.create_ticket(
        title="Tests d'intégration du cache", status="ready", project_id=project.id
    )
    await database.set_dependencies(child.id, [parent.id])

    flow = Orchestrator(database)
    ok, _ = await flow.start_flow(project.id)
    assert ok
    for _ in range(200):
        if not flow.running:
            break
        await asyncio.sleep(0.05)
    assert flow.running is False

    parent_after = await database.get_ticket(parent.id)
    child_after = await database.get_ticket(child.id)
    assert parent_after is not None and parent_after.status == "done"
    assert child_after is not None and child_after.status == "done"
    assert child_after.changed_files, "dry-run should report the files it would touch"
    assert child_after.parents[0].status == "done"

    child_logs = await database.logs(child.id)
    messages = "\n".join(entry.message for entry in child_logs)
    assert "CASC-1" in messages, "child agent must receive parent context"
    assert any(entry.level in ("success", "tool") for entry in child_logs)
    await database.dispose()


@pytest.mark.asyncio
async def test_flow_refuses_cycle(database: Database, project: ProjectDTO) -> None:
    config_manager.update(dry_run=True)
    first = await database.create_ticket(title="A", status="ready", project_id=project.id)
    second = await database.create_ticket(title="B", status="ready", project_id=project.id)
    from core.models import Dependency

    async with database.session() as session:
        session.add_all(
            [
                Dependency(ticket_id=first.id, depends_on_id=second.id),
                Dependency(ticket_id=second.id, depends_on_id=first.id),
            ]
        )
        await session.commit()
    flow = Orchestrator(database)
    ok, message = await flow.start_flow(project.id)
    assert ok is False
    assert "Cycle" in message
    await database.dispose()


@pytest.mark.asyncio
async def test_generate_spec_and_validate(database: Database, project: ProjectDTO) -> None:
    config_manager.update(dry_run=True)
    ticket = await database.create_ticket(
        title="Observabilité Prometheus", status="backlog", project_id=project.id
    )
    flow = Orchestrator(database)
    result = await flow.generate_spec(ticket.id)
    assert result is not None and result.success
    saved = await database.get_ticket(ticket.id)
    assert saved is not None
    assert saved.spec.startswith("# Observabilité Prometheus")
    assert "Critères d'acceptation" in saved.spec
    assert saved.status == "spec"
    await database.dispose()
