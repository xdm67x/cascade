"""Top bar: brand, project picker, Kanban/DAG switch, flow controls and dialogs."""

from __future__ import annotations

import asyncio
from pathlib import Path

from nicegui import ui

from config import DEFAULT_MODELS, PROVIDER_LABELS, config_manager, get_config
from core.models import ROLE_META, STATUSES
from core.orchestrator import orchestrator
from i18n import LANGUAGES, status_label, t

from . import theme
from .state import AppState


def build(state: AppState) -> None:
    with ui.element("div").classes("cascade-header"):
        with ui.element("div").classes("brand"):
            with ui.element("div").classes("brand-mark"):
                ui.icon("water").style("font-size:17px")
            with ui.column().style("gap:0"):
                ui.label("Cascade").classes("brand-name")
                ui.label("agentic flow").classes("brand-tag")

        # Active project + manage button.
        project_select = (
            theme.select_field(
                {project.id: project.label for project in state.projects},
                value=state.active_project_id,
                label=t("header.project"),
            )
            .classes("workspace-field")
            .props("options-dense")
            .style("width:240px")
        )
        project_select.tooltip(t("header.project_tooltip"))
        with ui.row().classes("items-center").style("gap:4px;flex:0 0 auto"):
            project_flag = ui.icon("folder").style(f"font-size:15px;color:{theme.FAINT}")
        add_project_btn = theme.icon_button(
            "create_new_folder", tooltip=t("header.manage_projects")
        )
        state.refs.update(project_select=project_select, project_flag=project_flag)

        async def on_project_change(event) -> None:
            value = getattr(event, "value", None)
            if value not in (None, ""):
                await state.switch_project(int(value))

        project_select.on_value_change(on_project_change)

        ui.element("div").style("width:1px;height:26px;background:#222631")

        with ui.element("div").classes("segmented"):
            kanban_btn = ui.element("button").classes("seg").style("background:transparent")
            with kanban_btn:
                ui.label(t("header.kanban"))
            dag_btn = ui.element("button").classes("seg")
            with dag_btn:
                ui.label(t("header.dag"))
        state.refs.update(kanban_btn=kanban_btn, dag_btn=dag_btn)
        kanban_btn.on("click", lambda: state.set_view("kanban"))
        dag_btn.on("click", lambda: state.set_view("dag"))

        ui.element("div").style("flex:1 1 auto")

        # Flow status pill and controls.
        flow_pill = ui.element("div").classes("flow-pill")
        with flow_pill:
            dot = ui.element("span").classes("pulse-dot")
            flow_text = ui.label(t("header.idle"))
        state.refs.update(flow_pill=flow_pill, flow_dot=dot, flow_text=flow_text)

        run_btn = theme.button(t("header.run_flow"), icon="play_arrow").classes("btn-primary").style(
            "height:34px"
        )
        stop_btn = theme.button(t("header.stop"), icon="stop").classes("btn-danger").style(
            "height:34px"
        )
        config_btn = theme.button(icon="settings").props("flat dense round").style(
            f"color:{theme.MUTED};border:1px solid {theme.BORDER};border-radius:8px"
        )
        config_btn.tooltip(t("header.config_tooltip"))
        new_btn = theme.button(t("header.new_ticket"), icon="add").classes("btn-ghost").style(
            "height:34px"
        )
        state.refs.update(run_btn=run_btn, stop_btn=stop_btn)

        open_new_ticket = _new_ticket_dialog(state)
        open_new_project = _new_project_dialog(state)
        state.open_new_ticket = open_new_ticket
        state.open_new_project = open_new_project

        async def do_run() -> None:
            run_btn.props("loading")
            try:
                await state.start_flow()
            finally:
                run_btn.props(remove="loading")
                sync(state)

        run_btn.on("click", do_run)

        async def do_stop() -> None:
            await state.stop_flow()

        stop_btn.on("click", do_stop)
        config_btn.on("click", lambda: _settings_dialog(state))
        new_btn.on("click", lambda: open_new_ticket())
        add_project_btn.on("click", lambda: open_new_project())

    state.header_sync = lambda: sync(state)
    sync(state)


def sync(state: AppState) -> None:
    """Update header widgets from the shared state (never rebuilds the DOM)."""
    flow = state.flow
    pill = state.refs.get("flow_pill")
    text = state.refs.get("flow_text")
    dot = state.refs.get("flow_dot")
    run_btn = state.refs.get("run_btn")
    stop_btn = state.refs.get("stop_btn")
    if pill is None or text is None:
        return

    pill.classes(replace="flow-pill running" if flow.running or flow.stopping else "flow-pill")
    message = flow.message or (t("header.flow_running") if flow.running else t("header.idle"))
    if flow.active:
        message = t("header.active_agents", count=len(flow.active), message=message)
    text.set_text(message)
    if dot is not None:
        dot.style("display:" + ("block" if flow.running else "none"))
    if run_btn is not None:
        run_btn.style("display:" + ("none" if flow.running else "inline-flex"))
    if stop_btn is not None:
        stop_btn.style("display:" + ("inline-flex" if flow.running else "none"))

    kanban_btn = state.refs.get("kanban_btn")
    dag_btn = state.refs.get("dag_btn")
    if kanban_btn is not None and dag_btn is not None:
        kanban_btn.classes(replace="seg active" if state.view == "kanban" else "seg")
        dag_btn.classes(replace="seg active" if state.view == "dag" else "seg")

    select = state.refs.get("project_select")
    if select is not None:
        options = {project.id: project.label for project in state.projects}
        if state.refs.get("project_options") != options:
            select.set_options(options, value=state.active_project_id)
            state.refs["project_options"] = options
        elif state.active_project_id != getattr(select, "value", None):
            select.value = state.active_project_id

    flag = state.refs.get("project_flag")
    if flag is not None:
        project = state.project
        exists = bool(project) and Path(project.path).expanduser().is_dir()
        flag.props(f'name={"folder" if exists else "folder_off"}')
        flag.style(f"font-size:15px;color:{theme.FAINT if exists else theme.DANGER}")
        flag.tooltip(
            t(
                "header.project_info",
                path=project.path,
                branch=project.default_branch or "—",
                count=project.ticket_count,
            )
            if project
            else t("header.no_project_hint")
        )


# --------------------------------------------------------------------------- #
# Dialogs
# --------------------------------------------------------------------------- #


def _dialog_header(dialog: ui.dialog, title: str, subtitle: str) -> None:
    with ui.row().classes("items-center justify-between").style(
        f"padding:18px 20px 14px;border-bottom:1px solid {theme.BORDER};width:100%"
    ):
        with ui.column().style("gap:2px"):
            ui.label(title).style("font-size:15px;font-weight:650")
            ui.label(subtitle).style(f"font-size:12px;color:{theme.MUTED};max-width:460px")
        theme.icon_button("close", color=theme.MUTED).on("click", dialog.close)


def _dialog_footer(dialog: ui.dialog, submit_label: str, icon: str = "check"):
    with ui.row().classes("justify-end gap-2").style(
        f"padding:14px 20px;border-top:1px solid {theme.BORDER};width:100%"
    ):
        theme.button(t("common.cancel"), on_click=dialog.close).classes("btn-ghost")
        return theme.button(submit_label, icon=icon).classes("btn-primary")


def _new_project_dialog(state: AppState):
    with ui.dialog() as dialog, ui.card().style("width:560px;padding:0;overflow:hidden"):
        with ui.column().style("gap:0;width:100%"):
            _dialog_header(dialog, t("project.title"), t("project.subtitle"))
            with ui.column().style("padding:18px 20px;gap:14px;width:100%"):
                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    name = theme.text_input(t("project.name"), placeholder=t("project.name_ph"))
                    name.style("flex:1")
                    key = theme.text_input(
                        t("project.key"),
                        placeholder=t("project.key_ph"),
                        mono=True,
                        width="150px",
                    )
                    key.props("maxlength=12")
                path = theme.text_input(
                    t("project.path"), str(Path.home() / "dev"), mono=True
                )
                worktree_root = theme.text_input(
                    t("project.worktree_root"),
                    placeholder=t("project.worktree_ph"),
                    mono=True,
                )
                init_git = ui.switch(t("project.init_git"), value=True).props(
                    "dense color=indigo"
                )
                ui.label(t("project.hint")).style(
                    f"font-size:11px;color:{theme.FAINT};margin-top:-4px"
                )
            create_btn = _dialog_footer(dialog, t("project.submit"), "create_new_folder")

        async def create() -> None:
            if not (name.value or "").strip() or not (path.value or "").strip():
                theme.notify(t("project.required"), type="warning")
                return
            create_btn.props("loading")
            try:
                project = await state.create_project(
                    (name.value or "").strip(),
                    (path.value or "").strip(),
                    key=(key.value or "").strip() or None,
                    init_git=bool(init_git.value),
                    worktree_root=(worktree_root.value or "").strip(),
                )
                if project is None:
                    return
                name.value = ""
                key.value = ""
                path.value = str(Path.home() / "dev")
                worktree_root.value = ""
                init_git.value = True
                dialog.close()
                sync(state)
            finally:
                create_btn.props(remove="loading")

        create_btn.on("click", create)
        name.on("keydown.enter", create)

    def open_dialog() -> None:
        dialog.open()

    return open_dialog


def _new_ticket_dialog(state: AppState):
    with ui.dialog() as dialog, ui.card().style("width:560px;padding:0;overflow:hidden"):
        with ui.column().style("gap:0;width:100%"):
            _dialog_header(dialog, t("ticket.title"), t("ticket.subtitle"))
            with ui.column().style("padding:18px 20px;gap:14px;width:100%"):
                title = theme.text_input(
                    t("ticket.title_label"),
                    placeholder=t("ticket.title_ph"),
                )
                intent = theme.text_area(
                    t("ticket.intent_label"),
                    placeholder=t("ticket.intent_ph"),
                    autogrow=True,
                )
                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    role = theme.select_field(
                        {key: meta["label"] for key, meta in ROLE_META.items()},
                        value="coder",
                        label=t("ticket.role_label"),
                    )
                    role.style("flex:1")
                    status = theme.select_field(
                        {key: status_label(key) for key in STATUSES},
                        value="backlog",
                        label=t("ticket.column_label"),
                    )
                    status.style("flex:1")
                with ui.row().classes("items-center gap-3"):
                    auto_spec = ui.switch(t("ticket.auto_spec"), value=False).props(
                        "dense color=indigo"
                    )
                    mode = get_config()
                    ui.label("Dry-Run" if mode.effective_dry_run else mode.model).style(
                        f"font-size:11px;color:{theme.FAINT};margin-left:auto"
                    )
            create_btn = _dialog_footer(dialog, t("ticket.create"), "add")

        async def create() -> None:
            if not (title.value or "").strip():
                theme.notify(t("ticket.title_required"), type="warning")
                return
            create_btn.props("loading")
            try:
                ticket = await state.create_ticket(
                    (title.value or "").strip(),
                    (intent.value or "").strip(),
                    role.value or "coder",
                    status.value or "backlog",
                )
                if ticket is None:
                    return
                wants_spec = bool(auto_spec.value)
                title.value = ""
                intent.value = ""
                auto_spec.value = False
                dialog.close()
                state.select(ticket.id)
                if wants_spec:
                    asyncio.create_task(orchestrator.generate_spec(ticket.id))
            finally:
                create_btn.props(remove="loading")

        create_btn.on("click", create)
        title.on("keydown.enter", create)

    def open_with(target_status: str = "backlog") -> None:
        status.value = target_status
        dialog.open()

    return open_with


def _settings_dialog(state: AppState) -> None:
    cfg = get_config()
    with ui.dialog() as dialog, ui.card().style("width:600px;padding:0;overflow:hidden"):  # noqa: SIM117
        with ui.column().style("gap:0;width:100%"):
            _dialog_header(dialog, t("settings.title"), t("settings.subtitle"))

            with ui.column().style(
                "padding:18px 20px;gap:12px;width:100%;max-height:62vh;overflow-y:auto"
            ):
                theme.section_label(t("settings.language"))
                language = theme.select_field(
                    LANGUAGES, value=cfg.language, label=t("settings.language")
                )
                ui.label(t("settings.language_hint")).style(
                    f"font-size:11px;color:{theme.FAINT};margin-top:-6px"
                )

                theme.separator()
                theme.section_label(t("settings.model"))

                def on_provider_change(event) -> None:
                    default = DEFAULT_MODELS.get(event.value or "", "")
                    current = (model.value or "").strip()
                    if not current or current in DEFAULT_MODELS.values():
                        model.value = default

                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    provider = theme.select_field(
                        PROVIDER_LABELS,
                        value=cfg.provider,
                        label=t("settings.provider"),
                        on_change=on_provider_change,
                    )
                    provider.style("width:190px")
                    model = theme.text_input(
                        t("settings.model_label"), cfg.model, mono=True
                    )
                    model.style("flex:1")

                api_key = theme.text_input(
                    t("settings.api_key"), cfg.api_key, mono=True, password=True
                )
                api_base = theme.text_input(
                    t("settings.api_base"), cfg.api_base, mono=True
                )
                ui.label(t("settings.api_hint")).style(
                    f"font-size:11px;color:{theme.FAINT};margin-top:-4px"
                )

                theme.separator()
                theme.section_label(t("settings.execution"))
                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    parallel = theme.number_field(
                        t("settings.parallel"), cfg.max_parallel, minimum=1, maximum=10
                    )
                    parallel.style("flex:1")
                    steps = theme.number_field(
                        t("settings.steps"), cfg.max_steps, minimum=1, maximum=60
                    )
                    steps.style("flex:1")
                    temperature = theme.number_field(
                        t("settings.temperature"), cfg.temperature, minimum=0, maximum=2, step=0.1
                    )
                    temperature.style("flex:1")
                with ui.column().style("gap:6px"):
                    dry = ui.switch(t("settings.dry_run"), value=cfg.dry_run).props(
                        "dense color=indigo"
                    )
                    auto = ui.switch(t("settings.auto_validate"), value=cfg.auto_validate).props(
                        "dense color=indigo"
                    )

                theme.separator()
                theme.section_label(t("settings.projects"))
                ui.label(t("settings.projects_hint")).style(
                    f"font-size:11.5px;color:{theme.FAINT}"
                )

            with ui.row().classes("justify-between items-center").style(
                f"padding:14px 20px;border-top:1px solid {theme.BORDER};width:100%"
            ):
                ui.label(t("settings.stored")).style(f"font-size:11px;color:{theme.FAINT}")
                with ui.row().classes("gap-2"):
                    theme.button(t("common.cancel"), on_click=dialog.close).classes("btn-ghost")
                    save_btn = theme.button(t("common.save"), icon="save").classes("btn-primary")

                async def save() -> None:
                    new_language = language.value or cfg.language
                    config_manager.update(
                        language=new_language,
                        provider=provider.value or "openrouter",
                        model=(model.value or "").strip()
                        or DEFAULT_MODELS[provider.value or "openrouter"],
                        api_key=(api_key.value or "").strip(),
                        api_base=(api_base.value or "").strip(),
                        temperature=float(temperature.value or 0.2),
                        max_parallel=int(parallel.value or 3),
                        max_steps=int(steps.value or 14),
                        dry_run=bool(dry.value),
                        auto_validate=bool(auto.value),
                    )
                    dialog.close()
                    if new_language != cfg.language:
                        ui.navigate.reload()  # re-render the whole page in the new language
                    else:
                        theme.notify(t("settings.saved"), type="positive")
                        state.header_sync()

                save_btn.on("click", save)
    dialog.open()
