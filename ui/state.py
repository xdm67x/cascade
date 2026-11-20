"""Client-side presentation state shared by the header, board, DAG and drawer.

The UI never mutates database objects directly: every action goes through this
state, which writes to SQLite and then refreshes the affected @ui.refreshable
blocks. Background agent tasks only touch the database, so no NiceGUI client
context is ever used from a worker task.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any

from config import config_manager, get_config
from core.database import db
from core.models import (
    FlowState,
    LogDTO,
    ProjectDTO,
    TicketCreate,
    TicketDTO,
    TicketPatch,
)
from core.orchestrator import orchestrator
from i18n import status_label, t

from . import theme


def _noop(*_args: Any, **_kwargs: Any) -> None:
    return None


@dataclass
class AppState:
    projects: list[ProjectDTO] = field(default_factory=list)
    active_project_id: int | None = None
    tickets: list[TicketDTO] = field(default_factory=list)
    edges: list[tuple[int, int]] = field(default_factory=list)
    signature: str = ""
    stats: dict[str, int] = field(default_factory=dict)
    view: str = "kanban"
    selected_id: int | None = None
    flow: FlowState = field(default_factory=FlowState)
    last_log_id: dict[int, int] = field(default_factory=dict)
    busy: bool = False
    refs: dict[str, Any] = field(default_factory=dict)

    # Hooks wired by main.py / ui modules
    board_refresh: Callable[..., Any] = _noop
    dag_refresh: Callable[..., Any] = _noop
    header_sync: Callable[..., Any] = _noop
    drawer_select: Callable[[int | None], None] = _noop
    drawer_live: Callable[[], None] = _noop
    log_push: Callable[[LogDTO], None] = _noop
    open_new_ticket: Callable[[str], None] = _noop
    open_new_project: Callable[[], None] = _noop

    # ------------------------------------------------------------------ #
    # Lookups
    # ------------------------------------------------------------------ #

    @property
    def project(self) -> ProjectDTO | None:
        return next(
            (project for project in self.projects if project.id == self.active_project_id), None
        )

    def ticket(self, ticket_id: int | None) -> TicketDTO | None:
        if ticket_id is None:
            return None
        return next((ticket for ticket in self.tickets if ticket.id == ticket_id), None)

    @property
    def selected(self) -> TicketDTO | None:
        return self.ticket(self.selected_id)

    def by_status(self, status: str) -> list[TicketDTO]:
        return [ticket for ticket in self.tickets if ticket.status == status]

    # ------------------------------------------------------------------ #
    # Data loading
    # ------------------------------------------------------------------ #

    async def _load_board(self) -> None:
        project_id = self.active_project_id
        if project_id is None:
            self.tickets = []
            self.edges = []
            self.stats = {}
            self.signature = ""
            return
        self.tickets = await db.list_tickets(project_id)
        self.edges = [(edge.ticket_id, edge.depends_on_id) for edge in await db.edges(project_id)]
        self.stats = await db.stats(project_id)
        self.signature = await db.signature(project_id)

    async def _sync_projects(self) -> bool:
        """Reload the project list and resolve the active project."""
        projects = await db.list_projects()
        changed = [project.model_dump() for project in projects] != [
            project.model_dump() for project in self.projects
        ]
        self.projects = projects
        ids = {project.id for project in projects}
        if self.active_project_id not in ids:
            configured = get_config().active_project_id
            self.active_project_id = (
                configured if configured in ids else (projects[0].id if projects else None)
            )
            changed = True
            if self.active_project_id is not None:
                config_manager.update(active_project_id=self.active_project_id)
                self.signature = ""
        return changed

    async def reload(self, *, refresh: bool = True) -> bool:
        """Refresh the cached snapshot. Returns True when something changed."""
        projects_changed = await self._sync_projects()
        signature = await db.signature(self.active_project_id)
        changed = projects_changed or signature != self.signature
        if changed:
            await self._load_board()
        # Copy: the orchestrator mutates its FlowState in place, so keeping the
        # reference would hide running→idle transitions from the polling diff.
        self.flow = FlowState(**orchestrator.state.model_dump())
        if refresh and changed:
            self.refresh_views()
        return changed

    def refresh_views(self) -> None:
        if self.view == "kanban":
            self.board_refresh()
        else:
            self.dag_refresh()
        self.header_sync()
        self.drawer_live()

    # ------------------------------------------------------------------ #
    # Navigation
    # ------------------------------------------------------------------ #

    def set_view(self, view: str) -> None:
        if view == self.view:
            return
        self.view = view
        self.header_sync()
        self.refresh_views()

    def select(self, ticket_id: int | None, *, open_drawer: bool = True) -> None:
        self.selected_id = ticket_id
        if ticket_id is not None:
            self.last_log_id.pop(ticket_id, None)
        self.drawer_select(ticket_id if open_drawer else None)

    # ------------------------------------------------------------------ #
    # Projects
    # ------------------------------------------------------------------ #

    async def switch_project(self, project_id: int) -> None:
        if project_id == self.active_project_id:
            return
        project = await db.set_active_project(project_id)
        if project is None:
            theme.notify(t("project.not_found"), type="negative")
            return
        self.active_project_id = project.id
        self.selected_id = None
        self.signature = ""
        self.drawer_select(None)
        await self._load_board()
        self.refresh_views()
        theme.notify(t("project.active", name=project.name), type="info")

    async def create_project(
        self,
        name: str,
        path: str,
        *,
        key: str | None = None,
        init_git: bool = True,
        worktree_root: str = "",
    ) -> ProjectDTO | None:
        name = name.strip()
        path = path.strip()
        if not name or not path:
            theme.notify(t("project.required"), type="warning")
            return None
        try:
            project = await db.create_project(
                name=name,
                path=path,
                key=(key or "").strip() or None,
                init_git=init_git,
                worktree_root=worktree_root,
            )
        except ValueError as exc:
            theme.notify(str(exc), type="negative")
            return None
        self.projects = await db.list_projects()
        if project.id != self.active_project_id:
            await self.switch_project(project.id)
        else:
            await self._load_board()
            self.refresh_views()
        theme.notify(t("project.created", name=project.name), type="positive")
        return project

    # ------------------------------------------------------------------ #
    # Mutations
    # ------------------------------------------------------------------ #

    async def create_ticket(
        self, title: str, intent: str = "", role: str = "coder", status: str = "backlog"
    ) -> TicketDTO | None:
        title = title.strip()
        if not title:
            theme.notify(t("state.title_required"), type="warning")
            return None
        if self.active_project_id is None:
            theme.notify(t("state.project_required"), type="warning")
            return None
        ticket = await db.create_ticket(
            TicketCreate(
                title=title,
                intent=intent.strip(),
                agent_role=role,  # type: ignore[arg-type]
                status=status,  # type: ignore[arg-type]
                project_id=self.active_project_id,
            )
        )
        await self.reload(refresh=False)
        self.refresh_views()
        theme.notify(t("state.ticket_created", code=ticket.code), type="positive")
        return ticket

    async def move_ticket(self, ticket_id: int, status: str) -> None:
        ticket = self.ticket(ticket_id)
        if ticket is None or ticket.status == status:
            return
        if ticket.status == "running":
            theme.notify(t("state.ticket_locked"), type="warning")
            return
        if status == "running":
            theme.notify(t("state.running_managed"), type="warning")
            return
        await db.set_status(ticket_id, status)
        await db.add_log(
            ticket_id,
            "info",
            t(
                "state.status_changed",
                old=status_label(ticket.status),
                new=status_label(status),
            ),
        )
        await self.reload(refresh=False)
        self.refresh_views()
        if ticket_id == self.selected_id:
            self.drawer_select(ticket_id)

    async def save_ticket(self, ticket_id: int, **changes: Any) -> bool:
        patch = TicketPatch(**changes)
        updated = await db.update_ticket(ticket_id, patch)
        if updated is None:
            theme.notify(t("state.ticket_missing"), type="negative")
            return False
        await self.reload(refresh=False)
        self.refresh_views()
        return True

    async def delete_ticket(self, ticket_id: int) -> None:
        ticket = self.ticket(ticket_id)
        await db.delete_ticket(ticket_id)
        if self.selected_id == ticket_id:
            self.selected_id = None
            self.drawer_select(None)
        await self.reload(refresh=False)
        self.refresh_views()
        theme.notify(
            t("state.ticket_deleted", code=ticket.code if ticket else t("state.ticket")),
            type="info",
        )

    # ------------------------------------------------------------------ #
    # Flow control
    # ------------------------------------------------------------------ #

    async def start_flow(self) -> None:
        if self.busy:
            return
        if self.active_project_id is None:
            theme.notify(t("state.project_needed_flow"), type="warning")
            return
        self.busy = True
        try:
            ok, message = await orchestrator.start_flow(self.active_project_id)
            theme.notify(message, type="positive" if ok else "warning")
        finally:
            self.busy = False
            await self.reload(refresh=False)
            self.header_sync()
            self.drawer_live()

    async def stop_flow(self) -> None:
        ok, message = await orchestrator.stop_flow()
        theme.notify(message, type="info" if ok else "warning")
        await self.reload(refresh=False)
        self.refresh_views()

    async def run_ticket(self, ticket_id: int) -> None:
        ok, message = await orchestrator.run_ticket(ticket_id, force=True)
        theme.notify(message, type="positive" if ok else "warning")
        await self.reload(refresh=False)
        self.refresh_views()

    # ------------------------------------------------------------------ #
    # Polling
    # ------------------------------------------------------------------ #

    async def tick(self) -> None:
        """Called by a single ui.timer: pull DB changes and refresh views."""
        signature = await db.signature(self.active_project_id)
        if signature != self.signature:
            await self._load_board()
            self.refresh_views()
        previous_flow = self.flow.model_dump()
        # Copy: the orchestrator mutates its FlowState in place, so keep an
        # immutable snapshot to detect real changes.
        self.flow = FlowState(**orchestrator.state.model_dump())
        if previous_flow != self.flow.model_dump():
            self.header_sync()
            self.drawer_live()
        await self.sync_logs()

    async def sync_logs(self) -> None:
        """Push new agent log lines into the open console."""
        ticket_id = self.selected_id
        if ticket_id is None or self.refs.get("console_loading") == ticket_id:
            return
        after = self.last_log_id.get(ticket_id, 0)
        entries = await db.logs(ticket_id, after_id=after, limit=400)
        for entry in entries:
            self.last_log_id[ticket_id] = entry.id
            self.log_push(entry)
