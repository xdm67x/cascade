"""Top bar: brand, workspace picker, Kanban/DAG switch, flow controls, config modal."""

from __future__ import annotations

import asyncio
from pathlib import Path

from nicegui import ui

from config import (
    DEFAULT_MODELS,
    PROVIDER_LABELS,
    AppConfig,
    config_manager,
    get_config,
)
from core.models import ROLE_META, STATUS_META
from core.orchestrator import orchestrator

from . import theme
from .state import AppState


def build(state: AppState) -> None:
    cfg = get_config()
    with ui.element("div").classes("cascade-header"):
        # Brand ---------------------------------------------------------
        with ui.element("div").classes("brand"):
            with ui.element("div").classes("brand-mark"):
                ui.icon("water").style("font-size:17px")
            with ui.column().style("gap:0"):
                ui.label("Cascade").classes("brand-name")
                ui.label("agentic flow").classes("brand-tag")

        # Workspace -----------------------------------------------------
        workspace = (
            ui.input(value=cfg.workspace_path)
            .classes("workspace-field")
            .props("dense outlined dark")
            .style("width:290px")
        )
        workspace.tooltip("Dossier racine sur lequel travaillent les agents")
        apply_btn = (
            theme.button(icon="check")
            .props("flat dense round size=sm")
            .style(f"color:{theme.MUTED}")
        )
        apply_btn.tooltip("Valider ce workspace")
        ws_flag = ui.icon("folder_open").style(f"font-size:15px;color:{theme.FAINT}")
        state.refs.update(workspace_input=workspace, workspace_flag=ws_flag)

        ui.element("div").style("width:1px;height:26px;background:#222631")

        # View switch ---------------------------------------------------
        with ui.element("div").classes("segmented"):
            kanban_btn = ui.element("button").classes("seg").style("background:transparent")
            with kanban_btn:
                ui.label("Kanban")
            dag_btn = ui.element("button").classes("seg")
            with dag_btn:
                ui.label("Graphe DAG")
        state.refs.update(kanban_btn=kanban_btn, dag_btn=dag_btn)

        kanban_btn.on("click", lambda: state.set_view("kanban"))
        dag_btn.on("click", lambda: state.set_view("dag"))

        # Spacer --------------------------------------------------------
        ui.element("div").style("flex:1 1 auto")

        # Flow status + actions ----------------------------------------
        flow_pill = ui.element("div").classes("flow-pill")
        with flow_pill:
            dot = ui.element("span").classes("pulse-dot")
            flow_text = ui.label("Inactif")
        state.refs.update(flow_pill=flow_pill, flow_dot=dot, flow_text=flow_text)

        run_btn = theme.button("Lancer le flot", icon="play_arrow").classes("btn-primary").style("height:34px")
        stop_btn = theme.button("Arrêter", icon="stop").classes("btn-danger").style("height:34px")
        config_btn = theme.button(icon="settings").props("flat dense round").style(
            f"color:{theme.MUTED};border:1px solid {theme.BORDER};border-radius:8px"
        )
        config_btn.tooltip("Configuration LLM & agents")
        new_btn = theme.button("Nouveau ticket", icon="add").classes("btn-ghost").style("height:34px")

        state.refs.update(run_btn=run_btn, stop_btn=stop_btn)

        # New ticket dialog --------------------------------------------
        open_new_ticket = _new_ticket_dialog(state)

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
        config_btn.on("click", lambda: _config_dialog(state, workspace))
        new_btn.on("click", lambda: open_new_ticket())
        state.open_new_ticket = open_new_ticket

        async def apply_workspace() -> None:
            raw = (workspace.value or "").strip()
            path = Path(raw).expanduser() if raw else None
            if path is None or not path.is_dir():
                theme.notify(f"Dossier introuvable : {raw}", type="negative")
                _flag(state, valid=False)
                return
            config_manager.update(workspace_path=str(path))
            workspace.value = str(path)
            _flag(state, valid=True)
            theme.notify(f"Workspace : {path}", type="positive")

        apply_btn.on("click", apply_workspace)
        workspace.on("keydown.enter", apply_workspace)
        workspace.on("blur", lambda: _validate_only(state, workspace))

    _flag(state, valid=Path(cfg.workspace_path).expanduser().is_dir())
    state.header_sync = lambda: sync(state)
    sync(state)


def _validate_only(state: AppState, workspace: ui.input) -> None:
    raw = (workspace.value or "").strip()
    _flag(state, valid=bool(raw) and Path(raw).expanduser().is_dir(), raw=raw)


def _flag(state: AppState, *, valid: bool, raw: str = "") -> None:
    icon = state.refs.get("workspace_flag")
    if icon is None:
        return
    icon.props(f'name={"error_outline" if not valid else "folder"}')
    icon.style(
        "font-size:15px;display:" + ("none" if valid else "block") + ";color:" + (theme.DANGER if not valid else theme.FAINT)
    )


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
    classes = "flow-pill running" if flow.running else "flow-pill"
    if flow.stopping:
        classes = "flow-pill running"
    pill.classes(replace=classes)
    message = flow.message or ("Flot en cours…" if flow.running else "Inactif")
    if flow.active:
        message = f"{len(flow.active)} agent(s) actif(s) · {message}"
    text.set_text(message)
    if dot is not None:
        dot.style("display:" + ("block" if flow.running else "none"))
    if run_btn is not None:
        run_btn.style("display:" + ("none" if flow.running else "inline-flex"))
    if stop_btn is not None:
        stop_btn.style("display:" + ("inline-flex" if flow.running else "none"))

    # View switch highlight
    kanban_btn = state.refs.get("kanban_btn")
    dag_btn = state.refs.get("dag_btn")
    if kanban_btn is not None and dag_btn is not None:
        kanban_btn.classes(replace="seg active" if state.view == "kanban" else "seg")
        dag_btn.classes(replace="seg active" if state.view == "dag" else "seg")


# --------------------------------------------------------------------------- #
# New ticket
# --------------------------------------------------------------------------- #


def _new_ticket_dialog(state: AppState):
    with ui.dialog() as dialog, ui.card().style("width:560px;padding:0;overflow:hidden"):
        with ui.column().style("gap:0;width:100%"):
            with ui.row().classes("items-center justify-between").style(
                f"padding:18px 20px 14px;border-bottom:1px solid {theme.BORDER};width:100%"
            ):
                with ui.column().style("gap:2px"):
                    ui.label("Nouveau ticket").style("font-size:15px;font-weight:650")
                    ui.label("Décrivez l'intention brute — l'agent Spec la transformera en plan.").style(
                        f"font-size:12px;color:{theme.MUTED}"
                    )
                theme.icon_button("close", color=theme.MUTED).on(
                    "click", lambda: dialog.close()
                )
            with ui.column().style("padding:18px 20px;gap:14px;width:100%"):
                title = (
                    ui.input(placeholder="Ex. Ajouter un cache Redis aux endpoints de lecture")
                    .props("outlined dense dark label=Titre")
                    .classes("field-dark w-full")
                )
                intent = (
                    ui.textarea(placeholder="Contexte, contraintes, résultat attendu…")
                    .props("outlined dense dark label=Intention brute autogrow")
                    .classes("field-dark w-full")
                )
                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    role = (
                        ui.select(
                            {key: f"{meta['label']}" for key, meta in ROLE_META.items()},
                            value="coder",
                            label="Agent assigné",
                        )
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("flex:1")
                    )
                    status = (
                        ui.select(
                            {key: meta["label"] for key, meta in STATUS_META.items()},
                            value="backlog",
                            label="Colonne",
                        )
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("flex:1")
                    )
                with ui.row().classes("items-center gap-3"):
                    auto_spec = ui.switch("Générer la spec immédiatement", value=False).props("dense color=indigo")
                    dry = ui.label("Dry-Run" if get_config().effective_dry_run else get_config().model).style(
                        f"font-size:11px;color:{theme.FAINT};margin-left:auto"
                    )
                    _ = dry

            with ui.row().classes("justify-end gap-2").style(
                f"padding:14px 20px;border-top:1px solid {theme.BORDER};width:100%"
            ):
                theme.button("Annuler", on_click=dialog.close).classes("btn-ghost")
                create_btn = theme.button("Créer le ticket", icon="add").classes("btn-primary")

        async def create() -> None:
            if not (title.value or "").strip():
                theme.notify("Un titre est requis", type="warning")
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

    def open_with(target_status: str = "backlog"):
        status.value = target_status
        dialog.open()

    return open_with


# --------------------------------------------------------------------------- #
# Config
# --------------------------------------------------------------------------- #


def _config_dialog(state: AppState, workspace_input: ui.input) -> None:
    cfg = get_config()
    with ui.dialog() as dialog, ui.card().style("width:600px;padding:0;overflow:hidden"):  # noqa: SIM117
        with ui.column().style("gap:0;width:100%"):
            with ui.row().classes("items-center justify-between").style(
                f"padding:18px 20px 14px;border-bottom:1px solid {theme.BORDER};width:100%"
            ):
                with ui.column().style("gap:2px"):
                    ui.label("Configuration").style("font-size:15px;font-weight:650")
                    ui.label("Provider LLM, modèle et politique d'exécution.").style(
                        f"font-size:12px;color:{theme.MUTED}"
                    )
                theme.icon_button("close", color=theme.MUTED).on("click", dialog.close)

            with ui.column().style("padding:18px 20px;gap:12px;width:100%;max-height:62vh;overflow-y:auto"):
                theme.section_label("Modèle")
                def on_provider_change(event) -> None:
                    previous = DEFAULT_MODELS.get(event.value or "", "")
                    if not (model.value or "").strip() or (model.value or "").strip() in DEFAULT_MODELS.values():
                        model.value = previous

                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    provider = (
                        ui.select(
                            PROVIDER_LABELS,
                            value=cfg.provider,
                            label="Provider",
                            on_change=on_provider_change,
                        )
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("width:190px")
                    )
                    model = (
                        ui.input(value=cfg.model, label="Modèle")
                        .props("outlined dense dark")
                        .classes("field-dark mono")
                        .style("flex:1")
                    )

                api_key = (
                    ui.input(
                        value=cfg.api_key,
                        label="Clé API",
                        password=True,
                        password_toggle_button=True,
                    )
                    .props("outlined dense dark")
                    .classes("field-dark mono w-full")
                )
                api_base = (
                    ui.input(
                        value=cfg.api_base,
                        label="API base (optionnel — Ollama, proxy, vLLM…)",
                    )
                    .props("outlined dense dark")
                    .classes("field-dark mono w-full")
                )
                ui.label(
                    "Laissez vide pour Ollama local. Sans clé, Cascade reste en Dry-Run simulé."
                ).style(f"font-size:11px;color:{theme.FAINT};margin-top:-4px")

                theme.separator()
                theme.section_label("Exécution")
                with ui.row().classes("w-full gap-3 flex-nowrap"):
                    parallel = (
                        ui.number(value=cfg.max_parallel, label="Agents parallèles", min=1, max=10)
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("flex:1")
                    )
                    steps = (
                        ui.number(value=cfg.max_steps, label="Étapes max / agent", min=1, max=60)
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("flex:1")
                    )
                    temperature = (
                        ui.number(value=cfg.temperature, label="Température", min=0, max=2, step=0.1)
                        .props("outlined dense dark")
                        .classes("field-dark")
                        .style("flex:1")
                    )
                with ui.column().style("gap:6px"):
                    dry = ui.switch("Mode Dry-Run (simulation réaliste, aucun appel LLM)", value=cfg.dry_run).props(
                        "dense color=indigo"
                    )
                    auto = ui.switch("Auto-validation (les tickets passent directement en Terminé)", value=cfg.auto_validate).props(
                        "dense color=indigo"
                    )

                theme.separator()
                theme.section_label("Workspace")
                workspace = (
                    ui.input(value=cfg.workspace_path)
                    .props("outlined dense dark")
                    .classes("field-dark mono w-full")
                )

            with ui.row().classes("justify-between items-center").style(
                f"padding:14px 20px;border-top:1px solid {theme.BORDER};width:100%"
            ):
                hint = ui.label("Stocké dans ~/.cascade/config.json").style(
                    f"font-size:11px;color:{theme.FAINT}"
                )
                _ = hint
                with ui.row().classes("gap-2"):
                    theme.button("Annuler", on_click=dialog.close).classes("btn-ghost")
                    save_btn = theme.button("Enregistrer", icon="save").classes("btn-primary")

                async def save() -> None:
                    path = Path((workspace.value or "").strip()).expanduser()
                    if not path.is_dir():
                        theme.notify("Le workspace doit être un dossier existant", type="negative")
                        return
                    new_cfg = AppConfig(
                        workspace_path=str(path),
                        provider=provider.value or "openrouter",
                        model=(model.value or "").strip() or DEFAULT_MODELS[provider.value or "openrouter"],
                        api_key=(api_key.value or "").strip(),
                        api_base=(api_base.value or "").strip(),
                        temperature=float(temperature.value or 0.2),
                        max_parallel=int(parallel.value or 3),
                        max_steps=int(steps.value or 14),
                        dry_run=bool(dry.value),
                        auto_validate=bool(auto.value),
                    )
                    config_manager.save(new_cfg)
                    workspace_input.value = new_cfg.workspace_path
                    _flag(state, valid=True)
                    theme.notify("Configuration enregistrée", type="positive")
                    dialog.close()
                    state.header_sync()

                save_btn.on("click", save)
    dialog.open()
