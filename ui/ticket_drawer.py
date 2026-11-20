"""Right drawer: spec editing & links, live agent console, result & changed files."""

from __future__ import annotations

from datetime import datetime

from nicegui import ui

from core.database import db
from core.models import ROLE_META, STATUS_META, TicketDTO
from core.orchestrator import orchestrator

from . import theme
from .state import AppState

LOG_STYLES = {
    "info": "color:#8B93A7",
    "thinking": "color:#A5B4FC",
    "step": "color:#FBBF24;font-weight:600;margin-top:6px",
    "tool": "color:#7DD3FC",
    "success": "color:#34D399;font-weight:550",
    "error": "color:#F87171;font-weight:550",
    "warn": "color:#FCD34D",
}


def _fmt(dt: datetime | None) -> str:
    if dt is None:
        return "—"
    try:
        return dt.astimezone().strftime("%d/%m %H:%M")
    except (ValueError, OSError):
        return dt.strftime("%d/%m %H:%M")


def close(state: AppState) -> None:
    state.selected_id = None
    state.drawer_live = lambda: None
    state.log_push = lambda _entry: None
    drawer = state.refs.get("drawer")
    if drawer is not None:
        drawer.hide()


def show(state: AppState, ticket_id: int | None) -> None:
    """Rebuild the whole drawer for the selected ticket."""
    drawer = state.refs.get("drawer")
    host = state.refs.get("drawer_host")
    if drawer is None or host is None:
        return
    state.drawer_live = lambda: None
    host.clear()
    if ticket_id is None:
        drawer.hide()
        state.drawer_live = lambda: None
        state.log_push = lambda _entry: None
        return
    ticket = state.ticket(ticket_id)
    if ticket is None:
        drawer.hide()
        return
    drawer.props("width=640")
    drawer.show()
    state.refs["drawer_ticket"] = ticket_id
    with host:
        _build(state, ticket)


def _build(state: AppState, ticket: TicketDTO) -> None:
    refreshables: list = []

    async def run_this_ticket() -> None:
        await state.run_ticket(ticket.id)

    # ---------------------------------------------------------------- #
    # Head
    # ---------------------------------------------------------------- #
    @ui.refreshable
    def head() -> None:
        current = state.ticket(ticket.id) or ticket
        with ui.element("div").classes("drawer-head"):
            with ui.row().classes("items-center w-full").style("gap:8px;flex-wrap:nowrap"):
                ui.label(current.code).style(
                    f"font-family:SF Mono,ui-monospace,monospace;font-size:11.5px;color:{theme.FAINT};"
                    f"background:{theme.SURFACE};border:1px solid {theme.BORDER};border-radius:5px;padding:2px 6px"
                )
                chip = theme.status_chip(current.status)
                theme.fill_status_chip(chip, current.status)
                with ui.row().classes("items-center gap-1").style("margin-left:auto"):
                    if current.status in ("ready", "backlog", "spec"):
                        theme.icon_button("play_arrow", tooltip="Exécuter ce ticket", color=theme.ACCENT_SOFT).on(
                            "click", run_this_ticket
                        )
                    theme.icon_button("delete_outline", tooltip="Supprimer", color=theme.FAINT).on(
                        "click", lambda _e: _confirm_delete(state, ticket.id)
                    )
                    theme.icon_button("close", tooltip="Fermer", color=theme.MUTED).on(
                        "click", lambda _e: close(state)
                    )
            ui.label(current.title).style(
                "font-size:15.5px;font-weight:620;line-height:1.3;margin-top:8px;letter-spacing:-.01em"
            )
            with ui.row().classes("items-center gap-2").style("margin-top:7px;flex-wrap:wrap"):
                theme.role_chip(current.agent_role)
                ui.label(f"créé {_fmt(current.created_at)}").style(f"font-size:10.5px;color:{theme.FAINT}")
                if current.parents:
                    theme.pill(f"{len(current.parents)} dépendance(s)", color=theme.MUTED, icon="account_tree")
                if current.children:
                    theme.pill(f"{len(current.children)} en aval", color=theme.MUTED, icon="call_split")
                if current.status == "running":
                    with ui.row().classes("items-center gap-1").style(f"gap:5px;color:{theme.WARNING}"):
                        ui.element("span").classes("activity")
                        ui.label("agent actif").style(f"font-size:10.5px;color:{theme.WARNING}")

    head()
    refreshables.append(head)

    # ---------------------------------------------------------------- #
    # Tabs
    # ---------------------------------------------------------------- #
    with ui.tabs().classes("drawer-tabs w-full").style(f"background:{theme.BG}") as tabs:
        spec_tab = ui.tab("Spécification & Liens", icon="edit_note")
        console_tab = ui.tab("Console Agent", icon="terminal")
        result_tab = ui.tab("Résultat", icon="task_alt")

    with ui.tab_panels(tabs, value=spec_tab).classes("w-full").style(
        f"background:{theme.BG};flex:1;min-height:0"
    ):
        with ui.tab_panel(spec_tab).style("padding:0"):
            _spec_panel(state, ticket)
        with ui.tab_panel(console_tab).style("padding:0"):
            _console_panel(state, ticket)
        with ui.tab_panel(result_tab).style("padding:0"):
            @ui.refreshable
            def result() -> None:
                _result_panel(state, ticket.id)

            result()
            refreshables.append(result)

    def live() -> None:
        for render in refreshables:
            targets = getattr(render, "targets", [])
            if not targets or any(getattr(target.container, "is_deleted", False) for target in targets):
                continue
            try:
                render.refresh()
            except Exception:  # noqa: BLE001, S110 - element deleted by a re-render
                pass

    state.drawer_live = live


# --------------------------------------------------------------------------- #
# Spec tab
# --------------------------------------------------------------------------- #


def _spec_panel(state: AppState, ticket: TicketDTO) -> None:
    current = ticket
    with ui.column().classes("drawer-body").style("width:100%;gap:10px"):
        theme.section_label("Titre")
        title_input = (
            ui.input(value=current.title)
            .props("outlined dense dark")
            .classes("field-dark w-full")
        )

        theme.section_label("Intention brute")
        intent = (
            ui.textarea(value=current.intent)
            .props("outlined dense dark autogrow placeholder=Décrivez l'objectif…")
            .classes("field-dark w-full")
        )

        theme.section_label("Spécification (Markdown)")
        spec = (
            ui.textarea(
                value=current.spec,
                placeholder="Aucune spécification — générez-la avec l'agent ou rédigez-la ici…",
            )
            .props("outlined dark")
            .classes("field-dark spec-area w-full")
            .style("height:300px")
        )
        with ui.row().classes("items-center gap-2").style("margin-top:-4px;width:100%;flex-wrap:nowrap"):
            gen_btn = theme.button("Générer la Spec (Agent)", icon="auto_awesome").classes("btn-ghost")
            gen_btn.tooltip("L'agent Spec explore le workspace et rédige une spec structurée")
            ui.element("div").style("flex:1 1 auto")
            save_btn = theme.button("Enregistrer", icon="save").classes("btn-ghost")

            async def generate() -> None:
                gen_btn.props("loading")
                try:
                    result = await orchestrator.generate_spec(ticket.id)
                    await state.reload(refresh=False)
                    state.refresh_views()
                    if result is not None and result.success:
                        theme.notify("Spécification générée", type="positive")
                        show(state, ticket.id)
                    else:
                        theme.notify(
                            f"Génération échouée : {result.error if result else 'inconnue'}",
                            type="negative",
                        )
                finally:
                    gen_btn.props(remove="loading")

        gen_btn.on("click", generate)

        theme.separator()
        theme.section_label("Dépendances (doit attendre la fin de…)")
        options = {
            other.id: f"{other.code} · {other.title[:48]}"
            for other in state.tickets
            if other.id != ticket.id
        }
        deps = (
            ui.select(
                options,
                value=[parent.id for parent in current.parents],
                multiple=True,
                clearable=True,
                label="Tickets bloquants",
            )
            .props("outlined dense dark use-chips")
            .classes("field-dark w-full")
        )
        if current.blocked:
            with ui.row().classes("items-center gap-2"):
                ui.icon("lock").style("font-size:13px;color:#F87171")
                ui.label(
                    "Bloqué par : " + ", ".join(p.code for p in current.parents if p.status != "done")
                ).style("font-size:11px;color:#F87171")
        dep_hint = ui.label("La validation refuse tout cycle de dépendances.").style(
            f"font-size:10.8px;color:{theme.FAINT}"
        )
        _ = dep_hint

        theme.separator()
        theme.section_label("Agent cible")
        role = (
            ui.select(
                {key: meta["label"] for key, meta in ROLE_META.items()},
                value=current.agent_role,
                label="Rôle",
            )
            .props("outlined dense dark")
            .classes("field-dark w-full")
        )

        async def persist() -> bool:
            ok_deps, message = await db.set_dependencies(ticket.id, deps.value or [])
            if not ok_deps:
                theme.notify(message, type="negative")
                return False
            await state.save_ticket(
                ticket.id,
                title=(title_input.value or current.title).strip(),
                intent=intent.value or "",
                spec=spec.value or "",
                agent_role=role.value or current.agent_role,
            )
            return True

        async def save() -> None:
            save_btn.props("loading")
            try:
                if await persist():
                    theme.notify("Ticket enregistré", type="positive")
                    show(state, ticket.id)
            finally:
                save_btn.props(remove="loading")

        save_btn.on("click", save)

        with ui.row().classes("gap-2").style("width:100%;margin-top:2px"):
            validate_btn = theme.button("Valider & Passer à Prêt", icon="task_alt").classes("btn-primary")
            validate_btn.style("flex:1")

            async def validate() -> None:
                if not (spec.value or "").strip():
                    theme.notify("Ajoutez ou générez une spécification avant de valider", type="warning")
                    return
                validate_btn.props("loading")
                try:
                    if not await persist():
                        return
                    await db.set_status(ticket.id, "ready")
                    await db.add_log(ticket.id, "success", "Spec validée — ticket prêt pour le flot.")
                    await state.reload(refresh=False)
                    state.refresh_views()
                    theme.notify(f"{ticket.code} est prêt", type="positive")
                    show(state, ticket.id)
                finally:
                    validate_btn.props(remove="loading")

            validate_btn.on("click", validate)


# --------------------------------------------------------------------------- #
# Console tab
# --------------------------------------------------------------------------- #


def _console_panel(state: AppState, ticket: TicketDTO) -> None:
    with ui.column().style("padding:16px 20px 20px;width:100%;gap:8px;height:100%;min-height:0"):
        with ui.row().classes("items-center w-full").style("gap:8px"):
            theme.section_label("Console Agent (live)")
            ui.element("div").style("flex:1")
            clear_btn = theme.icon_button("delete_sweep", tooltip="Effacer la console", color=theme.FAINT)
            ui.label("auto-scroll").style(f"font-size:10px;color:{theme.FAINT}")

        log = ui.log(max_lines=1200).classes("console w-full").style("flex:1;min-height:300px")
        state.last_log_id[ticket.id] = 0
        log.clear()

        def push(entry) -> None:
            style = LOG_STYLES.get(entry.level, LOG_STYLES["info"])
            prefix = {
                "error": "✕ ",
                "success": "✓ ",
                "warn": "! ",
                "tool": "  ",
                "step": "",
            }.get(entry.level, "· ")
            log.push(prefix + entry.message, style=style)

        state.log_push = push

        async def load() -> None:
            entries = await db.logs(ticket.id, after_id=0, limit=600)
            if entries:
                state.last_log_id[ticket.id] = entries[-1].id
            for entry in entries:
                push(entry)

        ui.timer(0.1, load, once=True)

        async def clear() -> None:
            await db.clear_logs(ticket.id)
            state.last_log_id[ticket.id] = 0
            log.clear()
            theme.notify("Console effacée", type="info")

        clear_btn.on("click", clear)


# --------------------------------------------------------------------------- #
# Result tab
# --------------------------------------------------------------------------- #


def _result_panel(state: AppState, ticket_id: int) -> None:
    ticket = state.ticket(ticket_id)
    with ui.column().classes("drawer-body").style("width:100%;gap:14px"):
        if ticket is None:
            ui.label("Ticket introuvable").style(f"color:{theme.MUTED}")
            return
        started = _fmt(ticket.started_at) if ticket.started_at else "—"
        finished = _fmt(ticket.finished_at) if ticket.finished_at else "—"
        with ui.row().classes("gap-2").style("flex-wrap:nowrap;width:100%"):
            for value, label in (
                (STATUS_META.get(ticket.status, {}).get("label", ticket.status), "statut"),
                (str(len(ticket.changed_files)), "fichiers"),
                (started, "début"),
                (finished, "fin"),
            ):
                theme.stat_chip(value, label).style("flex:1 1 0;min-width:0")

        if ticket.summary.strip():
            theme.section_label("Résumé de l'agent")
            with ui.element("div").style(
                f"background:{theme.SURFACE};border:1px solid {theme.BORDER};border-radius:9px;"
                "padding:12px 14px;width:100%"
            ):
                ui.markdown(ticket.summary).style(
                    "font-size:12.4px;color:#C4CBD8;line-height:1.55;max-width:100%;overflow-wrap:anywhere"
                )
        else:
            with ui.element("div").classes("col-empty").style("margin-top:4px"):
                ui.label("Aucun résultat pour l'instant — lancez le ticket pour voir le travail de l'agent.")

        theme.section_label(f"Fichiers modifiés ({len(ticket.changed_files)})")
        if ticket.changed_files:
            for path in ticket.changed_files:
                with ui.element("div").classes("result-file"):
                    ui.icon("description").style(f"font-size:13px;color:{theme.ACCENT_SOFT}")
                    ui.label(path).style("overflow-wrap:anywhere")
        else:
            ui.label("Aucun fichier modifié.").style(f"font-size:11.5px;color:{theme.FAINT}")

        if ticket.status == "review":
            with ui.row().classes("gap-2").style("width:100%"):
                accept = theme.button("Valider le travail", icon="verified").classes("btn-primary")
                accept.style("flex:1")

                async def accept_work() -> None:
                    await db.set_status(ticket_id, "done")
                    await db.add_log(ticket_id, "success", "Travail validé par l'humain → Terminé.")
                    await state.reload(refresh=False)
                    state.refresh_views()
                    theme.notify("Ticket terminé", type="positive")
                    show(state, ticket_id)

                accept.on("click", accept_work)

                async def reject() -> None:
                    await db.set_status(ticket_id, "ready")
                    await db.add_log(ticket_id, "warn", "Revue refusée — ticket renvoyé en Prêt.")
                    await state.reload(refresh=False)
                    state.refresh_views()
                    show(state, ticket_id)

                theme.button("Renvoyer en Prêt", icon="undo", on_click=reject).classes("btn-ghost")

        theme.separator()



def _confirm_delete(state: AppState, ticket_id: int) -> None:
    ticket = state.ticket(ticket_id)
    with ui.dialog() as dialog, ui.card().style("width:420px;padding:20px"):
        ui.label("Supprimer le ticket ?").style("font-size:14px;font-weight:620")
        ui.label(
            f"{ticket.code if ticket else ''} et ses dépendances seront définitivement supprimés."
        ).style(f"font-size:12px;color:{theme.MUTED};margin-top:4px")
        with ui.row().classes("justify-end gap-2").style("margin-top:16px;width:100%"):
            theme.button("Annuler", on_click=dialog.close).classes("btn-ghost")

            async def do_delete() -> None:
                dialog.close()
                await state.delete_ticket(ticket_id)

            theme.button("Supprimer", on_click=do_delete).classes("btn-danger")
    dialog.open()
