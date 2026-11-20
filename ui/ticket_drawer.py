"""Right drawer: spec editing & links, live agent console, result & changed files."""

from __future__ import annotations

from datetime import datetime

from nicegui import ui

from core.database import db
from core.models import ROLE_META, TicketDTO
from core.orchestrator import orchestrator
from i18n import status_label, t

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

LOG_PREFIXES = {"error": "✕ ", "success": "✓ ", "warn": "! ", "tool": "  ", "step": ""}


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

    @ui.refreshable
    def head() -> None:
        current = state.ticket(ticket.id) or ticket
        with ui.element("div").classes("drawer-head"):
            with ui.row().classes("items-center w-full").style("gap:8px;flex-wrap:nowrap"):
                ui.label(current.code).style(
                    f"font-family:SF Mono,ui-monospace,monospace;font-size:11.5px;color:{theme.FAINT};"
                    f"background:{theme.SURFACE};border:1px solid {theme.BORDER};border-radius:5px;padding:2px 6px"
                )
                theme.fill_status_chip(theme.status_chip(current.status), current.status)
                with ui.row().classes("items-center gap-1").style("margin-left:auto"):
                    if current.status in ("ready", "backlog", "spec"):
                        theme.icon_button(
                            "play_arrow",
                            tooltip=t("drawer.run_ticket"),
                            color=theme.ACCENT_SOFT,
                        ).on("click", lambda: state.run_ticket(ticket.id))
                    theme.icon_button(
                        "delete_outline", tooltip=t("drawer.delete_tooltip"), color=theme.FAINT
                    ).on("click", lambda: _confirm_delete(state, ticket.id))
                    theme.icon_button(
                        "close", tooltip=t("drawer.close_tooltip"), color=theme.MUTED
                    ).on("click", lambda: close(state))
            ui.label(current.title).style(
                "font-size:15.5px;font-weight:620;line-height:1.3;margin-top:8px;letter-spacing:-.01em"
            )
            with ui.row().classes("items-center gap-2").style(
                "margin-top:7px;flex-wrap:wrap"
            ):
                theme.role_chip(current.agent_role)
                ui.label(t("drawer.created", date=_fmt(current.created_at))).style(
                    f"font-size:10.5px;color:{theme.FAINT}"
                )
                if current.parents:
                    theme.pill(
                        t("drawer.dependencies", count=len(current.parents)),
                        color=theme.MUTED,
                        icon="account_tree",
                    )
                if current.children:
                    theme.pill(
                        t("drawer.downstream", count=len(current.children)),
                        color=theme.MUTED,
                        icon="call_split",
                    )
                if current.status == "running":
                    with ui.row().classes("items-center gap-1").style(
                        f"gap:5px;color:{theme.WARNING}"
                    ):
                        ui.element("span").classes("activity")
                        ui.label(t("drawer.agent_active")).style(
                            f"font-size:10.5px;color:{theme.WARNING}"
                        )

    head()
    refreshables.append(head)

    with ui.tabs().classes("drawer-tabs w-full").style(f"background:{theme.BG}") as tabs:
        spec_tab = ui.tab(t("drawer.tab_spec"), icon="edit_note")
        console_tab = ui.tab(t("drawer.tab_console"), icon="terminal")
        result_tab = ui.tab(t("drawer.tab_result"), icon="task_alt")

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
            if not targets or any(
                getattr(target.container, "is_deleted", False) for target in targets
            ):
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
    with ui.column().classes("drawer-body").style("width:100%;gap:10px"):
        theme.section_label(t("drawer.title"))
        title_input = theme.text_input(value=ticket.title)

        theme.section_label(t("drawer.intent"))
        intent = theme.text_area(
            value=ticket.intent, placeholder=t("drawer.intent_ph"), autogrow=True
        )

        theme.section_label(t("drawer.spec"))
        spec = theme.text_area(value=ticket.spec, placeholder=t("drawer.spec_ph"), height="300px")
        spec.classes("spec-area")
        spec.props("outlined")

        with ui.row().classes("items-center gap-2").style(
            "margin-top:-4px;width:100%;flex-wrap:nowrap"
        ):
            gen_btn = theme.button(t("drawer.generate"), icon="auto_awesome").classes("btn-ghost")
            gen_btn.tooltip(t("drawer.generate_tooltip"))
            ui.element("div").style("flex:1 1 auto")
            save_btn = theme.button(t("common.save"), icon="save").classes("btn-ghost")

            async def generate() -> None:
                gen_btn.props("loading")
                try:
                    result = await orchestrator.generate_spec(ticket.id)
                    await state.reload(refresh=False)
                    state.refresh_views()
                    if result is not None and result.success:
                        theme.notify(t("drawer.spec_generated"), type="positive")
                        show(state, ticket.id)
                    else:
                        theme.notify(
                            t(
                                "drawer.spec_failed",
                                error=result.error if result else t("common.unknown"),
                            ),
                            type="negative",
                        )
                finally:
                    gen_btn.props(remove="loading")

        gen_btn.on("click", generate)

        theme.separator()
        theme.section_label(t("drawer.deps_label"))
        deps = theme.select_field(
            {
                other.id: f"{other.code} · {other.title[:48]}"
                for other in state.tickets
                if other.id != ticket.id
            },
            value=[parent.id for parent in ticket.parents],
            label=t("drawer.deps_label"),
            multiple=True,
            clearable=True,
        )
        if ticket.blocked:
            with ui.row().classes("items-center gap-2"):
                ui.icon("lock").style("font-size:13px;color:#F87171")
                ui.label(
                    t(
                        "drawer.blocked_by",
                        codes=", ".join(
                            parent.code for parent in ticket.parents if parent.status != "done"
                        ),
                    )
                ).style("font-size:11px;color:#F87171")
        ui.label(t("drawer.dep_hint")).style(f"font-size:10.8px;color:{theme.FAINT}")

        theme.separator()
        theme.section_label(t("drawer.agent"))
        role = theme.select_field(
            {key: meta["label"] for key, meta in ROLE_META.items()},
            value=ticket.agent_role,
            label=t("drawer.role"),
        )

        async def persist() -> bool:
            ok_deps, message = await db.set_dependencies(ticket.id, deps.value or [])
            if not ok_deps:
                theme.notify(message, type="negative")
                return False
            await state.save_ticket(
                ticket.id,
                title=(title_input.value or ticket.title).strip(),
                intent=intent.value or "",
                spec=spec.value or "",
                agent_role=role.value or ticket.agent_role,
            )
            return True

        async def save() -> None:
            save_btn.props("loading")
            try:
                if await persist():
                    theme.notify(t("drawer.ticket_saved"), type="positive")
                    show(state, ticket.id)
            finally:
                save_btn.props(remove="loading")

        save_btn.on("click", save)

        with ui.row().classes("gap-2").style("width:100%;margin-top:2px"):
            validate_btn = theme.button(t("drawer.validate"), icon="task_alt").classes("btn-primary")
            validate_btn.style("flex:1")

            async def validate() -> None:
                if not (spec.value or "").strip():
                    theme.notify(t("drawer.spec_required"), type="warning")
                    return
                validate_btn.props("loading")
                try:
                    if not await persist():
                        return
                    await db.set_status(ticket.id, "ready")
                    await db.add_log(ticket.id, "success", t("drawer.log_spec_validated"))
                    await state.reload(refresh=False)
                    state.refresh_views()
                    theme.notify(t("drawer.ticket_ready", code=ticket.code), type="positive")
                    show(state, ticket.id)
                finally:
                    validate_btn.props(remove="loading")

            validate_btn.on("click", validate)


# --------------------------------------------------------------------------- #
# Console tab
# --------------------------------------------------------------------------- #


def _console_panel(state: AppState, ticket: TicketDTO) -> None:
    with ui.column().style(
        "padding:16px 20px 20px;width:100%;gap:8px;height:100%;min-height:0"
    ):
        with ui.row().classes("items-center w-full").style("gap:8px"):
            theme.section_label(t("drawer.console_title"))
            ui.element("div").style("flex:1")
            clear_btn = theme.icon_button(
                "delete_sweep", tooltip=t("drawer.clear_console"), color=theme.FAINT
            )
            ui.label(t("drawer.autoscroll")).style(f"font-size:10px;color:{theme.FAINT}")

        log = ui.log(max_lines=1200).classes("console w-full").style(
            "flex:1;min-height:300px"
        )
        state.last_log_id[ticket.id] = 0
        state.refs["console_loading"] = ticket.id
        log.clear()

        def push(entry) -> None:
            style = LOG_STYLES.get(entry.level, LOG_STYLES["info"])
            log.push(LOG_PREFIXES.get(entry.level, "· ") + entry.message, style=style)

        state.log_push = push

        async def load() -> None:
            try:
                entries = await db.logs(ticket.id, after_id=0, limit=600)
                if entries:
                    state.last_log_id[ticket.id] = entries[-1].id
                for entry in entries:
                    push(entry)
            finally:
                # The poller may start pushing new lines again.
                if state.refs.get("console_loading") == ticket.id:
                    state.refs.pop("console_loading", None)

        ui.timer(0.1, load, once=True)

        async def clear() -> None:
            await db.clear_logs(ticket.id)
            state.last_log_id[ticket.id] = 0
            log.clear()
            theme.notify(t("drawer.console_cleared"), type="info")

        clear_btn.on("click", clear)


# --------------------------------------------------------------------------- #
# Result tab
# --------------------------------------------------------------------------- #


def _result_panel(state: AppState, ticket_id: int) -> None:
    ticket = state.ticket(ticket_id)
    with ui.column().classes("drawer-body").style("width:100%;gap:14px"):
        if ticket is None:
            ui.label(t("drawer.not_found")).style(f"color:{theme.MUTED}")
            return

        with ui.row().classes("gap-2").style("flex-wrap:nowrap;width:100%"):
            for value, label in (
                (status_label(ticket.status), t("drawer.stat_status")),
                (str(len(ticket.changed_files)), t("drawer.stat_files")),
                (_fmt(ticket.started_at), t("drawer.stat_start")),
                (_fmt(ticket.finished_at), t("drawer.stat_end")),
            ):
                theme.stat_chip(value, label).style("flex:1 1 0;min-width:0")

        if ticket.worktree_branch or ticket.worktree_path:
            theme.section_label(t("drawer.worktree"))
            with ui.row().classes("items-center gap-2").style("width:100%;flex-wrap:wrap"):
                if ticket.worktree_branch:
                    theme.pill(
                        ticket.worktree_branch,
                        color=theme.ACCENT_SOFT,
                        icon="account_tree",
                        mono=True,
                    )
                project = state.project
                if project is not None and project.id == ticket.project_id:
                    theme.pill(project.key, color=theme.MUTED, icon="folder")
            if ticket.worktree_path:
                ui.label(ticket.worktree_path).classes("mono").style(
                    f"font-size:11px;color:{theme.FAINT};overflow-wrap:anywhere"
                )

        if ticket.summary.strip():
            theme.section_label(t("drawer.summary"))
            with ui.element("div").style(
                f"background:{theme.SURFACE};border:1px solid {theme.BORDER};border-radius:9px;"
                "padding:12px 14px;width:100%"
            ):
                ui.markdown(ticket.summary).style(
                    "font-size:12.4px;color:#C4CBD8;line-height:1.55;max-width:100%;overflow-wrap:anywhere"
                )
        else:
            with ui.element("div").classes("col-empty").style("margin-top:4px"):
                ui.label(t("drawer.no_result"))

        theme.section_label(t("drawer.changed_files", count=len(ticket.changed_files)))
        if ticket.changed_files:
            for path in ticket.changed_files:
                with ui.element("div").classes("result-file"):
                    ui.icon("description").style(f"font-size:13px;color:{theme.ACCENT_SOFT}")
                    ui.label(path).style("overflow-wrap:anywhere")
        else:
            ui.label(t("drawer.no_files")).style(f"font-size:11.5px;color:{theme.FAINT}")

        if ticket.status == "review":
            with ui.row().classes("gap-2").style("width:100%"):
                accept = theme.button(t("drawer.validate_work"), icon="verified").classes(
                    "btn-primary"
                )
                accept.style("flex:1")

                async def accept_work() -> None:
                    await db.set_status(ticket_id, "done")
                    await db.add_log(ticket_id, "success", t("drawer.work_approved"))
                    await state.reload(refresh=False)
                    state.refresh_views()
                    theme.notify(t("drawer.ticket_done"), type="positive")
                    show(state, ticket_id)

                accept.on("click", accept_work)

                async def reject() -> None:
                    await db.set_status(ticket_id, "ready")
                    await db.add_log(ticket_id, "warn", t("drawer.work_rejected"))
                    await state.reload(refresh=False)
                    state.refresh_views()
                    show(state, ticket_id)

                theme.button(
                    t("drawer.reject"), icon="undo", on_click=reject
                ).classes("btn-ghost")

        theme.separator()


def _confirm_delete(state: AppState, ticket_id: int) -> None:
    ticket = state.ticket(ticket_id)
    with ui.dialog() as dialog, ui.card().style("width:420px;padding:20px"):
        ui.label(t("drawer.delete_title")).style("font-size:14px;font-weight:620")
        ui.label(t("drawer.delete_body", code=ticket.code if ticket else "")).style(
            f"font-size:12px;color:{theme.MUTED};margin-top:4px"
        )
        with ui.row().classes("justify-end gap-2").style("margin-top:16px;width:100%"):
            theme.button(t("common.cancel"), on_click=dialog.close).classes("btn-ghost")

            async def do_delete() -> None:
                dialog.close()
                await state.delete_ticket(ticket_id)

            theme.button(t("common.delete"), on_click=do_delete).classes("btn-danger")
    dialog.open()
