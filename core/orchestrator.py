"""Cascade flow orchestrator: DAG scheduling, parallel agent runs, live logs.

State transitions are persisted in SQLite; the UI polls ``db.signature()`` and
``orchestrator.state`` — no NiceGUI client object is ever touched from here.
"""

from __future__ import annotations

import asyncio
import time
import uuid
from contextlib import suppress
from pathlib import Path
from typing import Any

from agents.base_agent import AgentResult, BaseAgent
from agents.dev_agent import build_agent
from agents.spec_agent import SpecAgent
from agents.tools import AgentContext
from config import AppConfig, get_config
from i18n import status_label, t

from . import dag_engine, worktrees
from .database import Database, db
from .models import FlowState, ProjectDTO, TicketDTO


def _cycle_path(cycle: list[int] | None) -> str:
    return " → ".join(str(node) for node in (cycle or []))


class Orchestrator:
    def __init__(self, database: Database = db) -> None:
        self.db = database
        self._state = FlowState()
        self._flow_task: asyncio.Task | None = None
        self._tasks: dict[int, asyncio.Task] = {}
        self._active: set[int] = set()
        self._stop_event = asyncio.Event()
        self._run_id = ""
        self._started_at = 0.0
        self._lock = asyncio.Lock()

    # ------------------------------------------------------------------ #
    # State
    # ------------------------------------------------------------------ #

    @property
    def state(self) -> FlowState:
        self._state.running = self._flow_task is not None and not self._flow_task.done()
        self._state.active = sorted(self._active)
        return self._state

    @property
    def running(self) -> bool:
        return self.state.running

    def _set_message(self, message: str) -> None:
        self._state.message = message

    # ------------------------------------------------------------------ #
    # Flow control
    # ------------------------------------------------------------------ #

    async def start_flow(self, project_id: int | None = None) -> tuple[bool, str]:
        async with self._lock:
            if self._flow_task is not None and not self._flow_task.done():
                return False, t("flow.already_running")
            project = (
                await self.db.get_project(project_id)
                if project_id is not None
                else await self.db.active_project()
            )
            if project is None:
                return False, t("flow.no_project")
            tickets = await self.db.list_tickets(project.id)
            if not tickets:
                return False, t("flow.no_tickets")
            edges = [(edge.ticket_id, edge.depends_on_id) for edge in await self.db.edges(project.id)]
            cycle = dag_engine.detect_cycle([ticket.id for ticket in tickets], edges)
            if cycle:
                message = t("flow.cycle", path=_cycle_path(cycle))
                self._state = FlowState(running=False, message=message)
                return False, message
            if not Path(project.path).expanduser().is_dir():
                message = t("flow.project_missing", path=project.path)
                self._state = FlowState(running=False, message=message)
                return False, message

            self._stop_event.clear()
            self._run_id = str(uuid.uuid4())
            self._started_at = time.monotonic()
            self._state = FlowState(running=True, message=t("flow.running_for", key=project.key))
            self._flow_task = asyncio.create_task(self._flow_loop(project.id), name="cascade-flow")
            return True, t("flow.launched")

    async def stop_flow(self) -> tuple[bool, str]:
        if self._flow_task is None or self._flow_task.done():
            return False, t("flow.none")
        self._state.stopping = True
        self._set_message(t("flow.stopping"))
        self._stop_event.set()
        for task in list(self._tasks.values()):
            task.cancel()
        with suppress(asyncio.TimeoutError):
            await asyncio.wait_for(asyncio.shield(self._flow_task), timeout=10)
        self._flow_task = None
        self._tasks.clear()
        self._active.clear()
        self._state = FlowState(running=False, message=t("flow.stopped"))
        return True, t("flow.stopped")

    async def run_ticket(self, ticket_id: int, *, force: bool = False) -> tuple[bool, str]:
        ticket = await self.db.get_ticket(ticket_id)
        if ticket is None:
            return False, t("flow.ticket_missing")
        if ticket_id in self._tasks:
            return False, t("flow.ticket_busy")
        if not force and ticket.status not in ("ready", "spec", "backlog"):
            return False, t("flow.ticket_status", status=status_label(ticket.status))
        project = await self.db.get_project(ticket.project_id)
        if project is None:
            return False, t("flow.ticket_no_project")
        if not Path(project.path).expanduser().is_dir():
            return False, t("flow.project_missing", path=project.path)
        self._run_id = self._run_id or str(uuid.uuid4())
        self._launch(ticket_id)
        return True, t("flow.ticket_launched", code=ticket.code)

    def _launch(self, ticket_id: int) -> None:
        task = asyncio.create_task(
            self._execute_ticket(ticket_id, self._run_id), name=f"cascade-ticket-{ticket_id}"
        )
        self._tasks[ticket_id] = task

        def _forget(done: asyncio.Task, tid: int = ticket_id) -> None:
            if self._tasks.get(tid) is done:
                self._tasks.pop(tid, None)

        task.add_done_callback(_forget)

    # ------------------------------------------------------------------ #
    # Flow loop
    # ------------------------------------------------------------------ #

    async def _flow_loop(self, project_id: int) -> None:
        config = get_config()
        launched = 0
        try:
            while not self._stop_event.is_set():
                tickets = await self.db.list_tickets(project_id)
                edges = [
                    (edge.ticket_id, edge.depends_on_id)
                    for edge in await self.db.edges(project_id)
                ]
                free_slots = max(0, config.max_parallel - len(self._tasks))
                for ticket_id in dag_engine.ready_ticket_ids(tickets, edges):
                    if free_slots <= 0 or self._stop_event.is_set():
                        break
                    if ticket_id in self._tasks:
                        continue
                    self._launch(ticket_id)
                    launched += 1
                    free_slots -= 1

                if not self._tasks:
                    break
                done, _ = await asyncio.wait(
                    list(self._tasks.values()), return_when=asyncio.FIRST_COMPLETED
                )
                for task in done:
                    for ticket_id, candidate in list(self._tasks.items()):
                        if candidate is task:
                            self._tasks.pop(ticket_id, None)

            if self._stop_event.is_set():
                self._set_message(t("flow.stopped"))
            else:
                tickets = await self.db.list_tickets(project_id)
                remaining = sum(1 for ticket in tickets if ticket.status == "ready")
                review = sum(1 for ticket in tickets if ticket.status == "review")
                if remaining:
                    self._set_message(t("flow.finished_blocked", count=remaining))
                elif review:
                    self._set_message(t("flow.finished_review", count=review))
                else:
                    elapsed = time.monotonic() - self._started_at
                    self._set_message(
                        t("flow.finished_time", seconds=elapsed, count=launched)
                    )
        except asyncio.CancelledError:
            self._set_message(t("flow.interrupted"))
            raise
        except Exception as exc:  # noqa: BLE001
            self._set_message(t("flow.error", type=type(exc).__name__, message=exc))
        finally:
            for task in list(self._tasks.values()):
                if not task.done():
                    task.cancel()
            self._tasks.clear()
            self._active.clear()
            self._state.stopping = False

    # ------------------------------------------------------------------ #
    # Ticket execution
    # ------------------------------------------------------------------ #

    def _emitter(self, ticket_id: int, run_id: str):
        async def emit(level: str, message: str) -> None:
            await self.db.add_log(ticket_id, level, message, run_id=run_id)

        return emit

    async def _build_context(
        self, ticket: TicketDTO, config: AppConfig, workspace: Path
    ) -> AgentContext:
        parents: list[dict[str, Any]] = []
        for ref in ticket.parents:
            parent = await self.db.get_ticket(ref.id)
            if parent is None:
                continue
            parents.append(
                {
                    "code": parent.code,
                    "title": parent.title,
                    "summary": parent.summary,
                    "changed_files": parent.changed_files,
                    "status": parent.status,
                }
            )
        return AgentContext(
            ticket_id=ticket.id,
            ticket_code=ticket.code,
            title=ticket.title,
            intent=ticket.intent,
            spec=ticket.spec,
            workspace=workspace,
            agent_role=ticket.agent_role,
            parents=parents,
            changed_files=ticket.changed_files,
        )

    async def _ticket_workspace(self, ticket: TicketDTO) -> tuple[Path, str, str]:
        """Return ``(path, log message, log level)`` for the ticket checkout.

        Falls back to the repository root (with a warning) when the project is
        not a usable git repository, so it remains usable until initialised.
        """
        project: ProjectDTO | None = await self.db.get_project(ticket.project_id)
        if project is None:
            raise ValueError(t("flow.ticket_no_project"))
        root = Path(project.path).expanduser()
        base_branch = ""
        for ref in ticket.parents:
            parent = await self.db.get_ticket(ref.id)
            if parent is not None and parent.worktree_branch:
                base_branch = parent.worktree_branch
                break
        try:
            info = await worktrees.ensure_worktree(project, ticket.code, base=base_branch or None)
        except worktrees.WorktreeError as exc:
            return root, t("flow.worktree_unavailable", error=exc, path=root), "warn"

        await self.db.update_ticket(
            ticket.id, worktree_path=str(info.path), worktree_branch=info.branch
        )
        if info.created and base_branch:
            message = t(
                "log.worktree_created",
                branch=info.branch,
                base=base_branch,
                path=info.path,
            )
        elif info.created:
            message = t("log.worktree_created_new", branch=info.branch, path=info.path)
        else:
            message = t("log.worktree_reused", branch=info.branch, path=info.path)
        return info.path, message, "info"

    async def _execute_ticket(self, ticket_id: int, run_id: str) -> AgentResult | None:
        config = get_config()
        ticket = await self.db.get_ticket(ticket_id)
        if ticket is None or ticket.status == "running":
            # Already picked up (double click or parallel launch): run once.
            return None

        emit = self._emitter(ticket_id, run_id)
        self._active.add(ticket_id)
        await self.db.set_status(ticket_id, "running")
        await emit("step", t("log.run_header", code=ticket.code, title=ticket.title))
        if config.effective_dry_run:
            await emit("info", t("log.dry_run"))
        try:
            try:
                workspace, note, level = await self._ticket_workspace(ticket)
            except ValueError as exc:
                await self.db.set_status(ticket_id, "review")
                await emit("error", str(exc))
                return AgentResult(success=False, error=str(exc))
            await emit(level, note)
            if not config.effective_dry_run and not config.has_credentials:
                await emit("error", t("log.no_credentials"))

            context = await self._build_context(ticket, config, workspace)
            for parent in context.parents:
                files = ", ".join(parent.get("changed_files") or []) or t("log.no_files")
                await emit(
                    "info",
                    t("log.parent_context", code=parent["code"], files=files),
                )
            agent: BaseAgent = build_agent(ticket.agent_role, config, emit, run_id=run_id)
            result = await agent.run(context)
            changed = sorted(set(result.changed_files))
            if result.success:
                await self.db.update_ticket(
                    ticket_id, summary=result.summary, changed_files=changed
                )
                target = "done" if config.auto_validate else "review"
                await self.db.set_status(ticket_id, target)
                message = t("log.ticket_done", code=ticket.code, status=status_label(target))
                if changed:
                    message += t("log.files_changed", count=len(changed))
                await emit("success", message)
            else:
                await self.db.update_ticket(
                    ticket_id,
                    summary=result.summary or t("log.agent_failed"),
                    changed_files=changed,
                )
                await self.db.set_status(ticket_id, "review")
                await emit(
                    "error",
                    t(
                        "log.ticket_failed",
                        code=ticket.code,
                        error=(result.error or "").strip(),
                    ).strip(),
                )
            return result
        except asyncio.CancelledError:
            await self.db.set_status(ticket_id, "ready")
            await emit("warn", t("log.ticket_cancelled", code=ticket.code))
            raise
        except Exception as exc:  # noqa: BLE001
            await self.db.set_status(ticket_id, "review")
            await emit("error", t("log.exception", type=type(exc).__name__, message=exc))
            return AgentResult(success=False, error=str(exc))
        finally:
            self._active.discard(ticket_id)

    # ------------------------------------------------------------------ #
    # Spec generation
    # ------------------------------------------------------------------ #

    async def generate_spec(self, ticket_id: int) -> AgentResult | None:
        ticket = await self.db.get_ticket(ticket_id)
        if ticket is None:
            return None
        if ticket_id in self._active:
            return AgentResult(success=False, error=t("flow.spec_busy"))

        config = get_config()
        run_id = str(uuid.uuid4())
        emit = self._emitter(ticket_id, run_id)
        self._active.add(ticket_id)
        if ticket.status == "backlog":
            await self.db.set_status(ticket_id, "spec")
        await emit("step", t("log.spec_start", code=ticket.code))
        try:
            project = await self.db.get_project(ticket.project_id)
            workspace = (
                Path(project.path).expanduser() if project is not None else config.workspace()
            )
            if not workspace.is_dir():
                message = t("flow.project_missing", path=workspace)
                await emit("error", message)
                return AgentResult(success=False, error=message)
            context = await self._build_context(ticket, config, workspace)
            result = await SpecAgent(config, emit, run_id=run_id).run(context)
            if result.success and result.summary.strip():
                await self.db.update_ticket(ticket_id, spec=result.summary)
                await emit(
                    "success", t("log.spec_saved", count=len(result.summary))
                )
            else:
                await emit(
                    "error",
                    t("log.spec_failed", error=result.error or t("log.spec_empty")),
                )
            return result
        except asyncio.CancelledError:
            await emit("warn", t("log.spec_cancelled"))
            raise
        finally:
            self._active.discard(ticket_id)


orchestrator = Orchestrator()
