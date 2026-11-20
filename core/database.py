"""Async SQLite persistence layer (SQLAlchemy 2.x + aiosqlite).

The UI never touches ORM objects: every method returns detached Pydantic DTOs so
background tasks can read/write without any NiceGUI client context.
"""

from __future__ import annotations

import asyncio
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

from config import APP_HOME, DB_PATH

from . import dag_engine
from .models import (
    Dependency,
    EdgeDTO,
    LogDTO,
    RunLog,
    Ticket,
    TicketCreate,
    TicketDTO,
    TicketPatch,
    TicketRef,
    utcnow,
)


def _ticket_dto(ticket: Ticket, refs: dict[int, TicketRef], parents: dict[int, set[int]], children: dict[int, set[int]]) -> TicketDTO:
    dto = TicketDTO.model_validate(ticket)
    dto.parents = [refs[p] for p in sorted(parents.get(ticket.id, ())) if p in refs]
    dto.children = [refs[c] for c in sorted(children.get(ticket.id, ())) if c in refs]
    return dto


def _log_dto(log: RunLog) -> LogDTO:
    return LogDTO.model_validate(log)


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
            self._ready = True
            await self.reset_stale_running()
            if seed:
                await self._seed_if_empty()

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
    # Graph helpers
    # ------------------------------------------------------------------ #

    async def edges(self) -> list[EdgeDTO]:
        async with self.session() as session:
            rows = (
                await session.execute(select(Dependency.ticket_id, Dependency.depends_on_id))
            ).all()
        return [EdgeDTO(ticket_id=row[0], depends_on_id=row[1]) for row in rows]

    async def _refs(self, session: AsyncSession) -> dict[int, TicketRef]:
        rows = (await session.execute(select(Ticket.id, Ticket.code, Ticket.title, Ticket.status))).all()
        return {row[0]: TicketRef(id=row[0], code=row[1], title=row[2], status=row[3]) for row in rows}

    @staticmethod
    def _edge_pairs(edges: Iterable[EdgeDTO]) -> list[tuple[int, int]]:
        return [(edge.ticket_id, edge.depends_on_id) for edge in edges]

    # ------------------------------------------------------------------ #
    # Tickets
    # ------------------------------------------------------------------ #

    async def list_tickets(self) -> list[TicketDTO]:
        async with self.session() as session:
            tickets = (
                await session.execute(select(Ticket).order_by(Ticket.position, Ticket.id))
            ).scalars().all()
            refs = await self._refs(session)
            line = self._edge_pairs(await self.edges())
        parents = dag_engine.build_parents(line)
        children = dag_engine.build_children(line)
        return [_ticket_dto(ticket, refs, parents, children) for ticket in tickets]

    async def get_ticket(self, ticket_id: int) -> TicketDTO | None:
        async with self.session() as session:
            ticket = await session.get(Ticket, ticket_id)
            if ticket is None:
                return None
            refs = await self._refs(session)
            line = self._edge_pairs(await self.edges())
        return _ticket_dto(ticket, refs, dag_engine.build_parents(line), dag_engine.build_children(line))

    async def _next_code(self, session: AsyncSession) -> str:
        max_id = (await session.execute(select(func.coalesce(func.max(Ticket.id), 0)))).scalar_one()
        return f"CASC-{int(max_id) + 1}"

    async def create_ticket(
        self,
        data: TicketCreate | None = None,
        *,
        title: str | None = None,
        intent: str = "",
        agent_role: str = "coder",
        status: str = "backlog",
        spec: str = "",
    ) -> TicketDTO:
        payload = data or TicketCreate(title=title or "Nouveau ticket", intent=intent, agent_role=agent_role, status=status)  # type: ignore[arg-type]
        async with self.session() as session:
            count = (
                await session.execute(select(func.count(Ticket.id)).where(Ticket.status == payload.status))
            ).scalar_one()
            ticket = Ticket(
                code=await self._next_code(session),
                title=payload.title.strip(),
                intent=payload.intent,
                spec=spec,
                status=payload.status,
                agent_role=payload.agent_role,
                position=float(count) * 1000.0,
            )
            session.add(ticket)
            await session.commit()
            await session.refresh(ticket)
            ticket_id = ticket.id
        await self.add_log(ticket_id, "info", f"Ticket créé dans « {payload.status} »")
        result = await self.get_ticket(ticket_id)
        assert result is not None
        return result

    async def update_ticket(self, ticket_id: int, patch: TicketPatch | None = None, **changes: object) -> TicketDTO | None:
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
        if status not in {"backlog", "spec", "ready", "running", "review", "done"}:
            raise ValueError(f"Statut inconnu : {status}")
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
                        message="Exécution interrompue détectée au démarrage — ticket remis en Prêt.",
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
        """Replace the parents of ``ticket_id``. Refuses cycles and self-links."""
        wanted = {int(pid) for pid in parent_ids if int(pid) != ticket_id}
        edges = self._edge_pairs(await self.edges())
        current = {parent for ticket, parent in edges if ticket == ticket_id}
        if current == wanted:
            return True, "Dépendances inchangées"
        candidates = [(ticket, parent) for ticket, parent in edges if ticket != ticket_id]
        candidates.extend((ticket_id, parent) for parent in wanted)
        async with self.session() as session:
            ids = list((await session.execute(select(Ticket.id))).scalars().all())
            cycle = dag_engine.detect_cycle(ids, candidates)
            if cycle:
                return False, "Cycle détecté : " + " → ".join(str(node) for node in cycle)
            await session.execute(delete(Dependency).where(Dependency.ticket_id == ticket_id))
            session.add_all(Dependency(ticket_id=ticket_id, depends_on_id=pid) for pid in sorted(wanted))
            ticket = await session.get(Ticket, ticket_id)
            if ticket is not None:
                ticket.updated_at = utcnow()
            await session.commit()
        await self.add_log(
            ticket_id,
            "info",
            "Dépendances mises à jour"
            + (f" → {', '.join(str(p) for p in sorted(wanted))}" if wanted else " (aucune)"),
        )
        return True, "Dépendances enregistrées"

    async def set_edges(self, edges: Sequence[tuple[int, int]]) -> tuple[bool, str]:
        """Replace the whole dependency graph (used by tests / import)."""
        ids = [ticket.id for ticket in await self.list_tickets()]
        cycle = dag_engine.detect_cycle(ids, edges)
        if cycle:
            return False, "Cycle détecté"
        async with self.session() as session:
            await session.execute(delete(Dependency))
            session.add_all(Dependency(ticket_id=child, depends_on_id=parent) for child, parent in edges)
            await session.commit()
        return True, "Graphe enregistré"

    # ------------------------------------------------------------------ #
    # Logs
    # ------------------------------------------------------------------ #

    async def add_log(self, ticket_id: int, level: str, message: str, run_id: str = "") -> None:
        async with self.session() as session:
            session.add(RunLog(ticket_id=ticket_id, level=level, message=message, run_id=run_id))
            await session.commit()

    async def add_logs(self, ticket_id: int, entries: Iterable[tuple[str, str]], run_id: str = "") -> None:
        async with self.session() as session:
            session.add_all(
                RunLog(ticket_id=ticket_id, level=level, message=message, run_id=run_id)
                for level, message in entries
            )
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
        return [_log_dto(row) for row in rows]

    async def clear_logs(self, ticket_id: int) -> None:
        async with self.session() as session:
            await session.execute(delete(RunLog).where(RunLog.ticket_id == ticket_id))
            await session.commit()

    # ------------------------------------------------------------------ #
    # Polling / stats
    # ------------------------------------------------------------------ #

    async def signature(self) -> str:
        """Cheap fingerprint used by the UI timer to detect changes."""
        async with self.session() as session:
            ticket_row = (
                await session.execute(
                    select(
                        func.count(Ticket.id),
                        func.max(Ticket.updated_at),
                        func.coalesce(func.sum(func.length(Ticket.spec)), 0),
                    )
                )
            ).one()
            log_row = (
                await session.execute(select(func.coalesce(func.max(RunLog.id), 0), func.count(RunLog.id)))
            ).one()
            dep_row = (await session.execute(select(func.count(Dependency.ticket_id)))).one()
        return "|".join(str(part) for part in (*ticket_row, *log_row, *dep_row))

    async def stats(self) -> dict[str, int]:
        async with self.session() as session:
            rows = (
                await session.execute(select(Ticket.status, func.count(Ticket.id)).group_by(Ticket.status))
            ).all()
        counts = {status: 0 for status in ("backlog", "spec", "ready", "running", "review", "done")}
        counts.update({row[0]: row[1] for row in rows})
        counts["total"] = sum(counts.values())
        return counts

    # ------------------------------------------------------------------ #
    # Demo bootstrap
    # ------------------------------------------------------------------ #

    async def _seed_if_empty(self) -> None:
        async with self.session() as session:
            count = (await session.execute(select(func.count(Ticket.id)))).scalar_one()
        if count:
            return
        cache = await self.create_ticket(
            title="Mettre en place un cache Redis pour les requêtes chaudes",
            intent="Ajouter un cache Redis avec TTL configurable pour réduire la latence des endpoints de lecture.",
            agent_role="coder",
            status="ready",
        )
        tests = await self.create_ticket(
            title="Tests d'intégration du cache et invalidation",
            intent="Couvrir le cache par des tests d'intégration : hit/miss, TTL expiré, invalidation à l'écriture.",
            agent_role="coder",
            status="ready",
        )
        docs = await self.create_ticket(
            title="Documenter l'API du cache et les métriques",
            intent="Documenter les options du cache, la stratégie d'invalidation et les métriques exposées.",
            agent_role="architect",
            status="backlog",
        )
        metrics = await self.create_ticket(
            title="Exposer les métriques Prometheus du service",
            intent="Ajouter un endpoint /metrics avec les compteurs de cache et la latence p95.",
            agent_role="architect",
            status="ready",
        )
        await self.set_dependencies(tests.id, [cache.id])
        await self.set_dependencies(docs.id, [cache.id, tests.id])
        await self.add_log(cache.id, "info", "Ticket de démonstration prêt : lancez le flot Cascade.")
        await self.add_log(metrics.id, "info", "Ticket de démonstration prêt : lancez le flot Cascade.")


db = Database()

APP_HOME.mkdir(parents=True, exist_ok=True)
