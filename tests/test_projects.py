"""Multi-project board + one git worktree per ticket."""

from __future__ import annotations

import asyncio
import shutil
import subprocess
from pathlib import Path

import pytest
import pytest_asyncio

from config import config_manager
from core import worktrees
from core.database import Database
from core.orchestrator import Orchestrator

requires_git = pytest.mark.skipif(shutil.which("git") is None, reason="git is required")


@pytest.fixture()
def database(tmp_path: Path) -> Database:
    return Database(tmp_path / "cascade.db")


def _repo(path: Path, filename: str = "README.md") -> Path:
    path.mkdir()
    (path / filename).write_text("# demo\n", encoding="utf-8")
    return path


@pytest_asyncio.fixture()
async def projects(database: Database, tmp_path: Path) -> tuple:
    await database.init(seed=False)
    alpha = await database.create_project(name="Alpha", path=_repo(tmp_path / "alpha"), init_git=True)
    beta = await database.create_project(name="Beta", path=_repo(tmp_path / "beta"), init_git=True)
    return alpha, beta


@requires_git
@pytest.mark.asyncio
async def test_projects_isolate_tickets_and_codes(database: Database, projects: tuple) -> None:
    alpha, beta = projects
    first = await database.create_ticket(title="Ticket A", status="ready", project_id=alpha.id)
    second = await database.create_ticket(title="Ticket B", status="ready", project_id=beta.id)
    third = await database.create_ticket(title="Ticket C", status="backlog", project_id=alpha.id)

    assert (first.code, second.code, third.code) == ("ALPHA-1", "BETA-1", "ALPHA-2")
    assert [ticket.id for ticket in await database.list_tickets(alpha.id)] == [first.id, third.id]
    assert [ticket.id for ticket in await database.list_tickets(beta.id)] == [second.id]

    ok, _ = await database.set_dependencies(third.id, [first.id])
    assert ok
    ok, message = await database.set_dependencies(third.id, [second.id])
    assert ok is False and "même projet" in message

    stats = await database.stats(alpha.id)
    assert stats["ready"] == 1 and stats["backlog"] == 1 and stats["total"] == 2
    assert (await database.stats(beta.id))["total"] == 1
    await database.dispose()


@requires_git
@pytest.mark.asyncio
async def test_each_ticket_gets_its_own_worktree(database: Database, projects: tuple) -> None:
    alpha, _beta = projects
    ticket = await database.create_ticket(title="Isolation", status="ready", project_id=alpha.id)

    info = await worktrees.ensure_worktree(alpha, ticket.code)
    assert info.created is True
    assert info.path.is_dir()
    assert (info.path / ".git").is_file(), "a worktree checkout has a .git file, not a directory"
    assert info.branch == "cascade/alpha-1"
    assert str(info.path).startswith(str(worktrees.worktree_base(alpha).resolve()))

    reused = await worktrees.ensure_worktree(alpha, ticket.code)
    assert reused.created is False and reused.path == info.path
    assert [worktree.path for worktree in await worktrees.list_worktrees(alpha)] == [info.path]

    other = await database.create_ticket(title="Autre", status="ready", project_id=alpha.id)
    other_info = await worktrees.ensure_worktree(alpha, other.code)
    assert other_info.path != info.path
    await database.dispose()


@requires_git
@pytest.mark.asyncio
async def test_legacy_single_workspace_database_is_adopted(
    database: Database, tmp_path: Path
) -> None:
    """A pre-multi-project DB gets its tickets attached to the old workspace."""
    import sqlite3

    repo = _repo(tmp_path / "legacy")
    connection = sqlite3.connect(database.path)
    connection.executescript(
        """
        CREATE TABLE tickets (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            code VARCHAR(16) NOT NULL UNIQUE,
            title VARCHAR(240) NOT NULL,
            intent TEXT NOT NULL,
            spec TEXT NOT NULL,
            status VARCHAR(16) NOT NULL,
            agent_role VARCHAR(16) NOT NULL,
            summary TEXT NOT NULL,
            changed_files JSON NOT NULL,
            position FLOAT NOT NULL,
            created_at DATETIME NOT NULL,
            updated_at DATETIME NOT NULL,
            started_at DATETIME,
            finished_at DATETIME
        );
        INSERT INTO tickets (
            code, title, intent, spec, status, agent_role, summary,
            changed_files, position, created_at, updated_at
        ) VALUES (
            'CASC-7', 'Ancien ticket', '', '', 'ready', 'coder', '[]', '[]', 0,
            '2026-01-01 00:00:00', '2026-01-01 00:00:00'
        );
        """
    )
    connection.commit()
    connection.close()
    config_manager.update(workspace_path=str(repo), active_project_id=None)

    await database.init(seed=False)
    projects = await database.list_projects()
    assert len(projects) == 1
    assert projects[0].path == str(repo.resolve())
    legacy = await database.get_ticket(1)
    assert legacy is not None
    assert legacy.code == "CASC-7"
    assert legacy.project_id == projects[0].id
    assert [ticket.code for ticket in await database.list_tickets(projects[0].id)] == ["CASC-7"]
    assert (await database.list_tickets(projects[0].id))[0].worktree_path == ""
    await database.dispose()


@requires_git
@pytest.mark.asyncio
async def test_child_worktree_starts_from_parent_branch(
    database: Database, projects: tuple
) -> None:
    alpha, _beta = projects
    config_manager.update(dry_run=True, auto_validate=True, max_parallel=2)
    parent = await database.create_ticket(title="Parent", status="ready", project_id=alpha.id)
    child = await database.create_ticket(title="Enfant", status="ready", project_id=alpha.id)
    await database.set_dependencies(child.id, [parent.id])

    flow = Orchestrator(database)
    assert (await flow.start_flow(alpha.id))[0] is True
    for _ in range(200):
        if not flow.running:
            break
        await asyncio.sleep(0.05)

    parent_after = await database.get_ticket(parent.id)
    child_after = await database.get_ticket(child.id)
    assert parent_after is not None and child_after is not None
    assert parent_after.worktree_branch == "cascade/alpha-1"
    assert child_after.worktree_branch == "cascade/alpha-2"
    child_logs = "\n".join(entry.message for entry in await database.logs(child.id))
    assert "depuis cascade/alpha-1" in child_logs

    # Work committed on the parent branch must be visible in a child worktree.
    parent_path = Path(parent_after.worktree_path)
    (parent_path / "parent-work.txt").write_text("parent work\n", encoding="utf-8")
    await asyncio.to_thread(
        subprocess.run, ["git", "-C", str(parent_path), "add", "-A"], check=True
    )
    await asyncio.to_thread(
        subprocess.run,
        [
            "git",
            "-C",
            str(parent_path),
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "-m",
            "parent work",
        ],
        check=True,
        capture_output=True,
    )
    stacked = await worktrees.ensure_worktree(alpha, "ALPHA-99", base="cascade/alpha-1")
    assert (stacked.path / "parent-work.txt").read_text(encoding="utf-8") == "parent work\n"
    await database.dispose()


@requires_git
@pytest.mark.asyncio
async def test_flow_runs_each_ticket_in_a_separate_worktree(
    database: Database, projects: tuple
) -> None:
    alpha, _beta = projects
    config_manager.update(dry_run=True, auto_validate=True, max_parallel=4)
    first = await database.create_ticket(title="Tâche un", status="ready", project_id=alpha.id)
    second = await database.create_ticket(title="Tâche deux", status="ready", project_id=alpha.id)

    flow = Orchestrator(database)
    ok, _ = await flow.start_flow(alpha.id)
    assert ok
    for _ in range(200):
        if not flow.running:
            break
        await asyncio.sleep(0.05)
    assert flow.running is False

    done = [await database.get_ticket(first.id), await database.get_ticket(second.id)]
    assert all(ticket is not None and ticket.status == "done" for ticket in done)
    paths = {ticket.worktree_path for ticket in done if ticket is not None}
    branches = {ticket.worktree_branch for ticket in done if ticket is not None}
    debug_logs = "\n".join(
        f"{entry.level}: {entry.message}" for entry in await database.logs(first.id)
    )
    assert len(paths) == 2, "each ticket must own a distinct worktree\n" + debug_logs
    assert branches == {"cascade/alpha-1", "cascade/alpha-2"}
    assert all(Path(path).is_dir() for path in paths)

    logs = "\n".join(entry.message for entry in await database.logs(first.id))
    assert "Worktree cascade/alpha-1" in logs
    await database.dispose()
