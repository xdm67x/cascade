"""Async SQLite persistence (SQLAlchemy 2.x + aiosqlite).

The UI never touches ORM objects: every method returns detached Pydantic DTOs so
background tasks can read/write without a NiceGUI client context.

Multi-project model: every ticket belongs to a :class:`~core.models.Project`
(a git repository) and is executed in its own git worktree. Read helpers accept
an optional ``project_id`` to scope the board to the active project.
"""

from __future__ import annotations

import asyncio
import re
from collections.abc import AsyncIterator, Iterable, Sequence
from contextlib import asynccontextmanager
from pathlib import Path

from sqlalchemy import delete, event, func, select
from sqlalchemy.ext.asyncio import (
    AsyncEngine,
    AsyncSession,
    async_sessionmaker,
    create_async_engine,
)

from config import APP_HOME, DB_PATH, config_manager, get_config
from i18n import status_label, t

from . import dag_engine, worktrees
from .models import (
    STATUSES,
    Dependency,
    EdgeDTO,
    LogDTO,
    Project,
    ProjectCreate,
    ProjectDTO,
    ProjectPatch,
    RunLog,
    Ticket,
    TicketCreate,
    TicketDTO,
    TicketPatch,
    TicketRef,
    utcnow,
)

DEFAULT_PROJECT_KEY = "CASC"


def _ticket_dto(
    ticket: Ticket,
    refs: dict[int, TicketRef],
    parents: dict[int, set[int]],
    children: dict[int, set[int]],
) -> TicketDTO:
    dto = TicketDTO.model_validate(ticket)
    dto.parents = [refs[pid] for pid in sorted(parents.get(ticket.id, ())) if pid in refs]
    dto.children = [refs[cid] for cid in sorted(children.get(ticket.id, ())) if cid in refs]
    return dto


def _project_dto(project: Project, ticket_count: int = 0) -> ProjectDTO:
    dto = ProjectDTO.model_validate(project)
    dto.ticket_count = ticket_count
    return dto


def _slug_key(value: str) -> str:
    key = re.sub(r"[^A-Z0-9]+", "", (value or "").upper())[:6]
    return key or "PROJ"


class Database:
    def __init__(self, path: Path | str = DB_PATH) -> None:
        self.path = Path(path)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._engine: AsyncEngine | None = None
        self._sessionmaker: async_sessionmaker[AsyncSession] | None = None
        self._init_lock = asyncio.Lock()
        self._ready = False

    # ------------------------------------------------------------------ #
    # Engine / schema
    # ------------------------------------------------------------------ #

    @property
    def engine(self) -> AsyncEngine:
        if self._engine is None:
            raise RuntimeError("Database.init() must be awaited before use")
        return self._engine

    def _build(self) -> None:
        self._engine = create_async_engine(
            f"sqlite+aiosqlite:///{self.path}",
            echo=False,
            connect_args={"timeout": 30},
        )

        @event.listens_for(self._engine.sync_engine, "connect")
        def _pragmas(dbapi_connection, _record):  # type: ignore[no-untyped-def]
            cursor = dbapi_connection.cursor()
            cursor.execute("PRAGMA foreign_keys=ON")
            cursor.execute("PRAGMA journal_mode=WAL")
            cursor.execute("PRAGMA synchronous=NORMAL")
            cursor.close()

        self._sessionmaker = async_sessionmaker(self._engine, expire_on_commit=False)

    async def init(self, *, seed: bool = True) -> None:
        async with self._init_lock:
            if self._ready:
                return
            self._build()
            from .models import Base

            async with self.engine.begin() as connection:
                await connection.run_sync(Base.metadata.create_all)
            await self._migrate_columns()
            self._ready = True
            await self.reset_stale_running()
            await self._adopt_orphan_tickets()
            if seed:
                await self._seed_if_empty()

    async def _migrate_columns(self) -> None:
        """Add the multi-project columns to databases created before the feature."""
        async with self.engine.begin() as connection:
            rows = (await connection.exec_driver_sql("PRAGMA table_info(tickets)")).fetchall()
            columns = {str(row[1]) for row in rows}  # type: ignore[index]
            if not columns:
                return
            additions = {
                "project_id": "INTEGER",
                "worktree_path": "TEXT DEFAULT ''",
                "worktree_branch": "TEXT DEFAULT ''",
            }
            for name, ddl in additions.items():
                if name not in columns:
                    await connection.exec_driver_sql(f"ALTER TABLE tickets ADD COLUMN {name} {ddl}")

    async def dispose(self) -> None:
        if self._engine is not None:
            await self._engine.dispose()
            self._engine = None
            self._ready = False

    @asynccontextmanager
    async def session(self) -> AsyncIterator[AsyncSession]:
        if self._sessionmaker is None:
            await self.init(seed=False)
        assert self._sessionmaker is not None
        async with self._sessionmaker() as session:
            yield session

    # ------------------------------------------------------------------ #
    # Projects
    # ------------------------------------------------------------------ #

    async def list_projects(self) -> list[ProjectDTO]:
        async with self.session() as session:
            projects = (
                await session.execute(select(Project).order_by(Project.name))
            ).scalars().all()
            counts = dict(
                (
                    await session.execute(
                        select(Ticket.project_id, func.count(Ticket.id)).group_by(Ticket.project_id)
                    )
                ).all()
            )
        return [_project_dto(project, int(counts.get(project.id, 0))) for project in projects]

    async def get_project(self, project_id: int | None) -> ProjectDTO | None:
        if project_id is None:
            return None
        async with self.session() as session:
            project = await session.get(Project, project_id)
            if project is None:
                return None
            count = (
                await session.execute(
                    select(func.count(Ticket.id)).where(Ticket.project_id == project.id)
                )
            ).scalar_one()
        return _project_dto(project, int(count))

    async def get_project_by_path(self, path: str | Path) -> ProjectDTO | None:
        try:
            target = Path(path).expanduser().resolve()
        except OSError:
            return None
        for project in await self.list_projects():
            try:
                if Path(project.path).expanduser().resolve() == target:
                    return project
            except OSError:
                continue
        return None

    async def _next_project_key(self, session: AsyncSession, preferred: str | None, name: str) -> str:
        base = _slug_key(preferred or name)
        existing = set((await session.execute(select(Project.key))).scalars())
        candidate, suffix = base, 2
        while candidate in existing:
            candidate = f"{base[:5]}{suffix}"
            suffix += 1
        return candidate

    async def create_project(
        self,
        data: ProjectCreate | None = None,
        *,
        name: str | None = None,
        path: str | Path | None = None,
        key: str | None = None,
        init_git: bool = True,
        worktree_root: str = "",
        description: str = "",
    ) -> ProjectDTO:
        if data is None:
            data = ProjectCreate(
                name=name or t("error.default_project"),
                path=str(path or ""),
                key=key,
                init_git=init_git,
                worktree_root=worktree_root,
                description=description,
            )
        root = Path(data.path).expanduser()
        if not root.exists():
            if not data.init_git:
                raise ValueError(t("error.folder_missing", path=root))
            try:
                root.mkdir(parents=True, exist_ok=True)
            except OSError as exc:
                raise ValueError(t("error.mkdir", path=root, error=exc)) from exc
        if not root.is_dir():
            raise ValueError(t("error.not_a_folder", path=root))
        root = root.resolve()

        if data.init_git and not await worktrees.is_repository(root):
            ok, message = await worktrees.init_repository(root)
            if not ok:
                raise ValueError(message)

        is_repo = await worktrees.is_repository(root)
        default_branch = await worktrees.default_branch(root) if is_repo else ""
        async with self.session() as session:
            duplicate = (
                await session.execute(select(Project).where(Project.path == str(root)))
            ).scalars().first()
            if duplicate is not None:
                raise ValueError(t("error.project_duplicate"))
            project = Project(
                key=await self._next_project_key(session, data.key, data.name),
                name=data.name.strip(),
                path=str(root),
                default_branch=default_branch,
                worktree_root=(
                    str(Path(data.worktree_root).expanduser()) if data.worktree_root else ""
                ),
                description=data.description,
            )
            session.add(project)
            await session.commit()
            await session.refresh(project)
            project_id = project.id
        result = await self.get_project(project_id)
        assert result is not None
        await self.set_active_project(result.id)
        return result

    async def update_project(
        self, project_id: int, patch: ProjectPatch | None = None, **changes: object
    ) -> ProjectDTO | None:
        values = (patch.model_dump(exclude_unset=True) if patch else {}) | changes
        async with self.session() as session:
            project = await session.get(Project, project_id)
            if project is None:
                return None
            for key, value in values.items():
                if value is not None and hasattr(project, key):
                    setattr(project, key, value)
            project.updated_at = utcnow()
            await session.commit()
        return await self.get_project(project_id)

    async def delete_project(self, project_id: int, *, remove_worktrees: bool = True) -> bool:
        project = await self.get_project(project_id)
        if project is None:
            return False
        tickets = await self.list_tickets(project_id)
        ids = [ticket.id for ticket in tickets]
        async with self.session() as session:
            if ids:
                await session.execute(delete(RunLog).where(RunLog.ticket_id.in_(ids)))
                await session.execute(
                    delete(Dependency).where(
                        Dependency.ticket_id.in_(ids) | Dependency.depends_on_id.in_(ids)
                    )
                )
                await session.execute(delete(Ticket).where(Ticket.id.in_(ids)))
            await session.execute(delete(Project).where(Project.id == project_id))
            await session.commit()
        if remove_worktrees:
            for ticket in tickets:
                if ticket.worktree_path:
                    await worktrees.remove_worktree(project, ticket.worktree_path)
        if get_config().active_project_id == project_id:
            remaining = await self.list_projects()
            config_manager.update(active_project_id=remaining[0].id if remaining else None)
        return True

    async def active_project(self) -> ProjectDTO | None:
        projects = await self.list_projects()
        if not projects:
            return None
        configured = get_config().active_project_id
        return next((project for project in projects if project.id == configured), projects[0])

    async def set_active_project(self, project_id: int | None) -> ProjectDTO | None:
        if project_id is None:
            config_manager.update(active_project_id=None)
            return None
        project = await self.get_project(project_id)
        if project is None:
            return None
        config_manager.update(active_project_id=project.id)
        return project

    # ------------------------------------------------------------------ #
    # Graph helpers
    # ------------------------------------------------------------------ #

    @staticmethod
    def _edge_statement(project_id: int | None):
        statement = select(Dependency.ticket_id, Dependency.depends_on_id)
        if project_id is not None:
            statement = statement.join(Ticket, Ticket.id == Dependency.ticket_id).where(
                Ticket.project_id == project_id
            )
        return statement

    async def edges(self, project_id: int | None = None) -> list[EdgeDTO]:
        async with self.session() as session:
            rows = (await session.execute(self._edge_statement(project_id))).all()
        return [EdgeDTO(ticket_id=row[0], depends_on_id=row[1]) for row in rows]

    async def _refs(
        self, session: AsyncSession, project_id: int | None = None
    ) -> dict[int, TicketRef]:
        statement = select(Ticket.id, Ticket.code, Ticket.title, Ticket.status)
        if project_id is not None:
            statement = statement.where(Ticket.project_id == project_id)
        rows = (await session.execute(statement)).all()
        return {
            row[0]: TicketRef(id=row[0], code=row[1], title=row[2], status=row[3])
            for row in rows
        }

    @staticmethod
    def _edge_pairs(edges: Iterable[EdgeDTO]) -> list[tuple[int, int]]:
        return [(edge.ticket_id, edge.depends_on_id) for edge in edges]

    async def _ticket_dtos(
        self, session: AsyncSession, tickets: Sequence[Ticket], project_id: int | None
    ) -> list[TicketDTO]:
        refs = await self._refs(session, project_id)
        rows = (await session.execute(self._edge_statement(project_id))).all()
        edges = [(row[0], row[1]) for row in rows]
        parents = dag_engine.build_parents(edges)
        children = dag_engine.build_children(edges)
        return [_ticket_dto(ticket, refs, parents, children) for ticket in tickets]

    # ------------------------------------------------------------------ #
    # Tickets
    # ------------------------------------------------------------------ #

    async def list_tickets(self, project_id: int | None = None) -> list[TicketDTO]:
        statement = select(Ticket)
        if project_id is not None:
            statement = statement.where(Ticket.project_id == project_id)
        async with self.session() as session:
            tickets = (
                await session.execute(statement.order_by(Ticket.position, Ticket.id))
            ).scalars().all()
            return await self._ticket_dtos(session, tickets, project_id)

    async def get_ticket(self, ticket_id: int) -> TicketDTO | None:
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return None
            dtos = await self._ticket_dtos(session, [ticket], ticket.project_id)
            return dtos[0]

    async def _next_code(self, session: AsyncSession, project: Project) -> str:
        existing = set((await session.execute(select(Ticket.code))).scalars())
        used = (
            await session.execute(
                select(func.count(Ticket.id)).where(Ticket.project_id == project.id)
            )
        ).scalar_one()
        index = int(used) + 1
        while f"{project.key}-{index}" in existing:
            index += 1
        return f"{project.key}-{index}"

    async def create_ticket(
        self,
        data: TicketCreate | None = None,
        *,
        title: str | None = None,
        intent: str = "",
        agent_role: str = "coder",
        status: str = "backlog",
        spec: str = "",
        project_id: int | None = None,
    ) -> TicketDTO:
        if data is None:
            data = TicketCreate(
                title=title or t("error.ticket_created"),
                intent=intent,
                agent_role=agent_role,  # type: ignore[arg-type]
                status=status,  # type: ignore[arg-type]
                project_id=project_id,
            )
        resolved_project_id = project_id or data.project_id or get_config().active_project_id
        if resolved_project_id is None:
            raise ValueError(t("error.no_active_project"))
        async with self.session() as session:
            project = await session.get(Project, resolved_project_id)
            if project is None:
                raise ValueError(t("error.project_missing"))
            count = (
                await session.execute(
                    select(func.count(Ticket.id)).where(
                        Ticket.status == data.status, Ticket.project_id == project.id
                    )
                )
            ).scalar_one()
            ticket = Ticket(
                project_id=project.id,
                code=await self._next_code(session, project),
                title=data.title.strip(),
                intent=data.intent,
                spec=spec,
                status=data.status,
                agent_role=data.agent_role,
                position=float(count) * 1000.0,
            )
            session.add(ticket)
            await session.commit()
            await session.refresh(ticket)
            ticket_id = ticket.id
        await self.add_log(
            ticket_id, "info", t("log.ticket_created", status=status_label(data.status))
        )
        result = await self.get_ticket(ticket_id)
        assert result is not None
        return result

    async def update_ticket(
        self, ticket_id: int, patch: TicketPatch | None = None, **changes: object
    ) -> TicketDTO | None:
        values = (patch.model_dump(exclude_unset=True) if patch else {}) | changes
        if not values:
            return await self.get_ticket(ticket_id)
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return None
            for key, value in values.items():
                if hasattr(ticket, key) and value is not None:
                    setattr(ticket, key, value)
            ticket.updated_at = utcnow()
            await session.commit()
        return await self.get_ticket(ticket_id)

    async def set_status(self, ticket_id: int, status: str) -> TicketDTO | None:
        if status not in STATUSES:
            raise ValueError(t("error.unknown_status", status=status))
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return None
            if ticket.status == status:
                return await self.get_ticket(ticket_id)
            ticket.status = status
            ticket.updated_at = utcnow()
            if status == "running" and ticket.started_at is None:
                ticket.started_at = utcnow()
            if status == "done":
                ticket.finished_at = utcnow()
            await session.commit()
        return await self.get_ticket(ticket_id)

    async def delete_ticket(self, ticket_id: int) -> None:
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return
            await session.execute(delete(Dependency).where(Dependency.ticket_id == ticket_id))
            await session.execute(delete(Dependency).where(Dependency.depends_on_id == ticket_id))
            await session.execute(delete(RunLog).where(RunLog.ticket_id == ticket_id))
            await session.delete(ticket)
            await session.commit()

    async def reset_stale_running(self) -> int:
        """A crash must not leave tickets stuck in ``running``."""
        async with self.session() as session:
            tickets = (
                await session.execute(select(Ticket).where(Ticket.status == "running"))
            ).scalars().all()
            for ticket in tickets:
                ticket.status = "ready"
                ticket.updated_at = utcnow()
                session.add(
                    RunLog(
                        ticket_id=ticket.id,
                        level="warn",
                        message=t("log.stale_running"),
                        run_id="",
                    )
                )
            if tickets:
                await session.commit()
            return len(tickets)

    # ------------------------------------------------------------------ #
    # Dependencies
    # ------------------------------------------------------------------ #

    async def set_dependencies(self, ticket_id: int, parent_ids: Sequence[int]) -> tuple[bool, str]:
        """Replace the parents of ``ticket_id``; refuses cycles and cross-project links."""
        wanted = {int(pid) for pid in parent_ids if int(pid) != ticket_id}
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return False, t("error.ticket_missing")
            project_id = ticket.project_id
            if wanted:
                parents = (
                    await session.execute(
                        select(Ticket.id, Ticket.project_id).where(Ticket.id.in_(wanted))
                    )
                ).all()
                missing = wanted - {int(row[0]) for row in parents}
                if missing:
                    return False, t(
                        "error.dep_missing",
                        ids=", ".join(str(item) for item in sorted(missing)),
                    )
                if any(row[1] != project_id for row in parents):
                    return False, t("error.dep_cross_project")
        edges = self._edge_pairs(await self.edges())
        current = {parent for child, parent in edges if child == ticket_id}
        if current == wanted:
            return True, t("error.deps_unchanged")
        candidates = [(child, parent) for child, parent in edges if child != ticket_id]
        candidates.extend((ticket_id, parent) for parent in wanted)
        async with self.session() as session:
            statement = select(Ticket.id)
            if project_id is not None:
                statement = statement.where(Ticket.project_id == project_id)
            ids = list((await session.execute(statement)).scalars().all())
            cycle = dag_engine.detect_cycle(ids, candidates)
            if cycle:
                return False, t(
                    "error.cycle", path=" → ".join(str(node) for node in cycle)
                )
            await session.execute(delete(Dependency).where(Dependency.ticket_id == ticket_id))
            session.add_all(
                Dependency(ticket_id=ticket_id, depends_on_id=pid) for pid in sorted(wanted)
            )
            ticket = await session.get(Ticket, ticket_id)
            if ticket is not None:
                ticket.updated_at = utcnow()
            await session.commit()
        if wanted:
            await self.add_log(
                ticket_id,
                "info",
                t("log.deps_updated", ids=", ".join(str(pid) for pid in sorted(wanted))),
            )
        else:
            await self.add_log(ticket_id, "info", t("log.deps_cleared"))
        return True, t("log.deps_saved")

    # ------------------------------------------------------------------ #
    # Logs
    # ------------------------------------------------------------------ #

    async def add_log(self, ticket_id: int, level: str, message: str, run_id: str = "") -> None:
        async with self.session() as session:
            session.add(RunLog(ticket_id=ticket_id, level=level, message=message, run_id=run_id))
            await session.commit()

    async def logs(self, ticket_id: int, *, after_id: int = 0, limit: int = 2000) -> list[LogDTO]:
        async with self.session() as session:
            rows = (
                await session.execute(
                    select(RunLog)
                    .where(RunLog.ticket_id == ticket_id, RunLog.id > after_id)
                    .order_by(RunLog.id)
                    .limit(limit)
                )
            ).scalars().all()
        return [LogDTO.model_validate(row) for row in rows]

    async def clear_logs(self, ticket_id: int) -> None:
        async with self.session() as session:
            await session.execute(delete(RunLog).where(RunLog.ticket_id == ticket_id))
            await session.commit()

    # ------------------------------------------------------------------ #
    # Polling / stats
    # ------------------------------------------------------------------ #

    async def signature(self, project_id: int | None = None) -> str:
        """Cheap fingerprint used by the UI timer to detect changes."""
        ticket_statement = select(
            func.count(Ticket.id),
            func.max(Ticket.updated_at),
            func.coalesce(func.sum(func.length(Ticket.spec)), 0),
        )
        log_statement = select(func.coalesce(func.max(RunLog.id), 0), func.count(RunLog.id))
        dep_statement = select(func.count(Dependency.ticket_id))
        if project_id is not None:
            ticket_statement = ticket_statement.where(Ticket.project_id == project_id)
            log_statement = log_statement.join(Ticket, Ticket.id == RunLog.ticket_id).where(
                Ticket.project_id == project_id
            )
            dep_statement = dep_statement.join(Ticket, Ticket.id == Dependency.ticket_id).where(
                Ticket.project_id == project_id
            )
        async with self.session() as session:
            ticket_row = (await session.execute(ticket_statement)).one()
            log_row = (await session.execute(log_statement)).one()
            dep_row = (await session.execute(dep_statement)).one()
            project_row = (
                await session.execute(select(func.count(Project.id), func.max(Project.updated_at)))
            ).one()
        return "|".join(str(part) for part in (*ticket_row, *log_row, *dep_row, *project_row))

    async def stats(self, project_id: int | None = None) -> dict[str, int]:
        statement = select(Ticket.status, func.count(Ticket.id))
        if project_id is not None:
            statement = statement.where(Ticket.project_id == project_id)
        async with self.session() as session:
            rows = (await session.execute(statement.group_by(Ticket.status))).all()
        counts = {status: 0 for status in STATUSES}
        counts.update({row[0]: row[1] for row in rows})
        counts["total"] = sum(counts.values())
        return counts

    # ------------------------------------------------------------------ #
    # Legacy adoption & demo bootstrap
    # ------------------------------------------------------------------ #

    async def _adopt_orphan_tickets(self) -> None:
        """Attach tickets created before multi-project existed to a project."""
        async with self.session() as session:
            orphans = (
                await session.execute(
                    select(func.count(Ticket.id)).where(Ticket.project_id.is_(None))
                )
            ).scalar_one()
        if not orphans:
            return
        projects = await self.list_projects()
        project = projects[0] if projects else None
        if project is None:
            workspace = Path(get_config().workspace_path).expanduser()
            if not workspace.is_dir():
                workspace = APP_HOME / "workspace"
                workspace.mkdir(parents=True, exist_ok=True)
            try:
                project = await self.create_project(
                    name=workspace.name or t("error.imported_project"),
                    path=workspace,
                    init_git=False,
                )
            except ValueError:
                return
        async with self.session() as session:
            tickets = (
                await session.execute(select(Ticket).where(Ticket.project_id.is_(None)))
            ).scalars().all()
            for ticket in tickets:
                ticket.project_id = project.id
            await session.commit()
        await self.set_active_project(project.id)

    async def _seed_if_empty(self) -> None:
        async with self.session() as session:
            count = (await session.execute(select(func.count(Ticket.id)))).scalar_one()
        if count:
            return
        projects = await self.list_projects()
        project = projects[0] if projects else None
        if project is None:
            demo = APP_HOME / "demo-project"
            demo.mkdir(parents=True, exist_ok=True)
            readme = demo / "README.md"
            if not readme.exists():
                readme.write_text(t("demo.readme"), encoding="utf-8")
            try:
                project = await self.create_project(
                    name=t("error.demo_project"), path=demo, key="DEMO", init_git=True
                )
            except ValueError:
                return
            await self.set_active_project(project.id)

        cache = await self.create_ticket(
            project_id=project.id,
            title=t("demo.cache_title"),
            intent=t("demo.cache_intent"),
            agent_role="coder",
            status="ready",
        )
        tests = await self.create_ticket(
            project_id=project.id,
            title=t("demo.tests_title"),
            intent=t("demo.tests_intent"),
            agent_role="coder",
            status="ready",
        )
        docs = await self.create_ticket(
            project_id=project.id,
            title=t("demo.docs_title"),
            intent=t("demo.docs_intent"),
            agent_role="architect",
            status="backlog",
        )
        metrics = await self.create_ticket(
            project_id=project.id,
            title=t("demo.metrics_title"),
            intent=t("demo.metrics_intent"),
            agent_role="architect",
            status="ready",
        )
        await self.set_dependencies(tests.id, [cache.id])
        await self.set_dependencies(docs.id, [cache.id, tests.id])
        await self.add_log(cache.id, "info", t("log.demo_ready"))
        await self.add_log(metrics.id, "info", t("log.demo_ready"))


db = Database()

APP_HOME.mkdir(parents=True, exist_ok=True)
