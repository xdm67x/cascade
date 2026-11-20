"""Cascade flow orchestrator: DAG scheduling, parallel agent runs, live notifications.

All state transitions are persisted in SQLite; the UI polls ``db.signature()`` and
``orchestrator.state`` — no NiceGUI client object is ever touched from here.
"""

from __future__ import annotations

import asyncio
import time
import uuid
from contextlib import suppress
from typing import Any

from agents.base_agent import AgentResult, BaseAgent
from agents.dev_agent import build_agent
from agents.spec_agent import SpecAgent
from agents.tools import AgentContext
from config import AppConfig, get_config

from . import dag_engine
from .database import Database, db
from .models import FlowState, TicketDTO


class Orchestrator:
    def __init__(self, database: Database = db) -> None:
        self.db = database
        self._state = FlowState()
        self._flow_task: asyncio.Task | None = None
        self._tasks: dict[int, asyncio.Task] = {}
        self._active: set[int] = set()
        self._stop_event = asyncio.Event()
        self._run_id: str = ""
        self._started_at: float = 0.0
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

    async def start_flow(self) -> tuple[bool, str]:
        async with self._lock:
            if self._flow_task is not None and not self._flow_task.done():
                return False, "Le flot est déjà en cours"
            tickets = await self.db.list_tickets()
            if not tickets:
                return False, "Aucun ticket à exécuter"
            edges = [(edge.ticket_id, edge.depends_on_id) for edge in await self.db.edges()]
            cycle = dag_engine.detect_cycle([ticket.id for ticket in tickets], edges)
            if cycle:
                message = "Cycle détecté : " + " → ".join(str(node) for node in cycle)
                self._state = FlowState(running=False, message=message)
                return False, message
            workspace = get_config().workspace()
            if not workspace.exists():
                message = f"Workspace introuvable : {workspace}"
                self._state = FlowState(running=False, message=message)
                return False, message
            self._stop_event.clear()
            self._run_id = str(uuid.uuid4())
            self._started_at = time.monotonic()
            self._state = FlowState(running=True, message="Flot en cours…")
            self._flow_task = asyncio.create_task(self._flow_loop(), name="cascade-flow")
            return True, "Flot Cascade lancé"

    async def stop_flow(self) -> tuple[bool, str]:
        if self._flow_task is None or self._flow_task.done():
            return False, "Aucun flot en cours"
        self._state.stopping = True
        self._set_message("Arrêt demandé…")
        self._stop_event.set()
        for task in list(self._tasks.values()):
            task.cancel()
        with suppress(asyncio.TimeoutError):
            await asyncio.wait_for(asyncio.shield(self._flow_task), timeout=10)
        self._flow_task = None
        self._tasks.clear()
        self._active.clear()
        self._state = FlowState(running=False, message="Flot arrêté")
        return True, "Flot arrêté"

    async def run_ticket(self, ticket_id: int, *, force: bool = False) -> tuple[bool, str]:
        ticket = await self.db.get_ticket(ticket_id)
        if ticket is None:
            return False, "Ticket introuvable"
        if ticket_id in self._tasks:
            return False, "Ce ticket est déjà en cours"
        if not force and ticket.status not in ("ready", "spec", "backlog"):
            return False, f"Le ticket est au statut « {ticket.status} »"
        if not get_config().workspace().exists():
            return False, "Workspace introuvable — configurez un dossier valide"
        self._run_id = self._run_id or str(uuid.uuid4())
        task = asyncio.create_task(self._execute_ticket(ticket_id, self._run_id), name=f"cascade-ticket-{ticket_id}")
        self._tasks[ticket_id] = task

        def _forget(_task: asyncio.Task, tid: int = ticket_id) -> None:
            if self._tasks.get(tid) is _task:
                self._tasks.pop(tid, None)

        task.add_done_callback(_forget)
        return True, f"{ticket.code} lancé"

    # ------------------------------------------------------------------ #
    # Flow loop
    # ------------------------------------------------------------------ #

    async def _flow_loop(self) -> None:
        config = get_config()
        launched = 0
        try:
            while not self._stop_event.is_set():
                tickets = await self.db.list_tickets()
                edges = [(edge.ticket_id, edge.depends_on_id) for edge in await self.db.edges()]
                ready_ids = dag_engine.ready_ticket_ids(tickets, edges)
                free_slots = max(0, config.max_parallel - len(self._tasks))
                for ticket_id in ready_ids:
                    if free_slots <= 0 or self._stop_event.is_set():
                        break
                    if ticket_id in self._tasks:
                        continue
                    task = asyncio.create_task(
                        self._execute_ticket(ticket_id, self._run_id), name=f"cascade-ticket-{ticket_id}"
                    )
                    self._tasks[ticket_id] = task
                    launched += 1
                    free_slots -= 1

                if not self._tasks:
                    break

                done, _ = await asyncio.wait(list(self._tasks.values()), return_when=asyncio.FIRST_COMPLETED)
                for task in done:
                    for ticket_id, candidate in list(self._tasks.items()):
                        if candidate is task:
                            self._tasks.pop(ticket_id, None)

            if self._stop_event.is_set():
                self._set_message("Flot arrêté")
            else:
                tickets = await self.db.list_tickets()
                remaining = [ticket for ticket in tickets if ticket.status == "ready"]
                review = [ticket for ticket in tickets if ticket.status == "review"]
                if remaining:
                    self._set_message(
                        f"Flot terminé — {len(remaining)} ticket(s) bloqué(s) par des dépendances non terminées"
                    )
                elif review:
                    self._set_message(
                        f"Flot en pause — {len(review)} ticket(s) en revue à valider avant de continuer"
                    )
                else:
                    elapsed = time.monotonic() - self._started_at
                    self._set_message(f"Flot terminé en {elapsed:.1f}s · {launched} ticket(s) exécuté(s)")
        except asyncio.CancelledError:
            self._set_message("Flot interrompu")
            raise
        except Exception as exc:  # noqa: BLE001
            self._set_message(f"Erreur du flot : {type(exc).__name__} — {exc}")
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

    async def _build_context(self, ticket: TicketDTO, config: AppConfig) -> AgentContext:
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
            workspace=config.workspace(),
            agent_role=ticket.agent_role,
            parents=parents,
            changed_files=ticket.changed_files,
        )

    async def _execute_ticket(self, ticket_id: int, run_id: str) -> AgentResult | None:
        config = get_config()
        ticket = await self.db.get_ticket(ticket_id)
        if ticket is None:
            return None
        if ticket.status == "running":
            # Already picked up (e.g. double click): do not launch twice.
            return None
        emit = self._emitter(ticket_id, run_id)
        self._active.add(ticket_id)
        await self.db.set_status(ticket_id, "running")
        await emit("step", f"━━ {ticket.code} · {ticket.title} ━━")
        if config.effective_dry_run:
            await emit("info", "Mode Dry-Run (aucun appel LLM, aucune écriture réelle).")
        try:
            if not config.effective_dry_run and not config.has_credentials:
                await emit("error", "Aucune clé API configurée — bascule en Dry-Run.")
            context = await self._build_context(ticket, config)
            for parent in context.parents:
                await emit(
                    "info",
                    f"Contexte parent : {parent['code']} · fichiers {', '.join(parent.get('changed_files') or []) or 'n/a'}",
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
                await emit(
                    "success",
                    f"{ticket.code} terminé → {dag_engine_status(target)}"
                    + (f" · {len(changed)} fichier(s) modifié(s)" if changed else ""),
                )
            else:
                await self.db.update_ticket(
                    ticket_id, summary=result.summary or "Échec de l'agent.", changed_files=changed
                )
                await self.db.set_status(ticket_id, "review")
                await emit("error", f"{ticket.code} en échec → Revue. {result.error or ''}".strip())
            return result
        except asyncio.CancelledError:
            await self.db.set_status(ticket_id, "ready")
            await emit("warn", f"{ticket.code} interrompu — remis en Prêt.")
            raise
        except Exception as exc:  # noqa: BLE001
            await self.db.set_status(ticket_id, "review")
            await emit("error", f"Exception : {type(exc).__name__} — {exc}")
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
            return AgentResult(success=False, error="Une exécution est déjà en cours sur ce ticket")
        config = get_config()
        run_id = str(uuid.uuid4())
        emit = self._emitter(ticket_id, run_id)
        self._active.add(ticket_id)
        previous_status = ticket.status
        if previous_status == "backlog":
            await self.db.set_status(ticket_id, "spec")
        await emit("step", f"━━ Spécification de {ticket.code} par l'agent Spec ━━")
        try:
            context = await self._build_context(ticket, config)
            agent = SpecAgent(config, emit, run_id=run_id)
            result = await agent.run(context)
            if result.success and result.summary.strip():
                await self.db.update_ticket(ticket_id, spec=result.summary)
                await emit("success", f"Spec enregistrée ({len(result.summary)} caractères) — à valider.")
            else:
                await emit("error", f"Échec de la génération : {result.error or 'contenu vide'}")
            return result
        except asyncio.CancelledError:
            await emit("warn", "Génération de spec interrompue.")
            raise
        finally:
            self._active.discard(ticket_id)


def dag_engine_status(status: str) -> str:
    from .models import STATUS_META

    return STATUS_META.get(status, {}).get("label", status)


orchestrator = Orchestrator()
