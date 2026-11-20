"""Cascade — local agentic development environment with a Kanban GUI.

Run with::

    uv run main.py                      # native desktop window (NiceGUI + pywebview)
    uv run main.py --web --port 8080    # browser mode (debug / headless)

Data lives in ``~/.cascade`` (config.json, cascade.db). Override with CASCADE_HOME.
"""

from __future__ import annotations

import argparse
import multiprocessing
import os
import sys
from pathlib import Path

from nicegui import app, ui

from config import APP_HOME, get_config
from core.database import db
from ui import dag_view, desktop, header, kanban_board, theme, ticket_drawer
from ui.dag_view import ZOOM_SCRIPT
from ui.state import AppState

ROOT = Path(__file__).parent
FAVICON = ROOT / "assets" / "favicon.svg"


def _parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Cascade — agentic Kanban IDE")
    parser.add_argument("--web", action="store_true", help="open in the browser instead of the native window")
    parser.add_argument("--port", type=int, default=8080, help="server port (web mode)")
    parser.add_argument("--host", default="127.0.0.1", help="listen address (web mode)")
    parser.add_argument("--no-seed", action="store_true", help="do not create the demo tickets")
    parser.add_argument("--reload", action="store_true", help="hot reload the code (development)")
    return parser.parse_args(argv)


_ARGS = _parse_args([])


@ui.page("/")
async def index() -> None:
    await db.init(seed=not _ARGS.no_seed)
    ui.dark_mode().enable()
    theme.install()
    # Injected during the initial page build: scripts added later via the
    # websocket are inserted with innerHTML and would never execute.
    ui.add_body_html(ZOOM_SCRIPT)

    state = AppState()
    await state.reload(refresh=False)

    with ui.column().classes("cascade-root").style(
        f"width:100vw;height:100vh;gap:0;background:{theme.BG};overflow:hidden"
    ):
        header.build(state)

        @ui.refreshable
        def views() -> None:
            if state.view == "kanban":
                kanban_board.render(state)
            else:
                dag_view.render(state)

        state.board_refresh = views.refresh
        state.dag_refresh = views.refresh

        with ui.element("div").style(
            "flex:1 1 auto;min-height:0;display:flex;flex-direction:column;overflow:hidden"
        ):
            views()

    drawer = (
        ui.right_drawer(value=False, fixed=True, bordered=True)
        .classes("cascade-drawer")
        .props("width=640 breakpoint=0")
    )
    with drawer:
        host = ui.column().style("width:100%;height:100%;gap:0;overflow-y:auto;flex-wrap:nowrap")
    state.refs.update(drawer=drawer, drawer_host=host)
    state.drawer_select = lambda ticket_id: ticket_drawer.show(state, ticket_id)

    async def on_move(event) -> None:
        args = event.args if isinstance(event.args, dict) else {}
        try:
            ticket_id = int(args.get("ticket_id", 0))
        except (TypeError, ValueError):
            return
        target = str(args.get("status", ""))
        if ticket_id:
            await state.move_ticket(ticket_id, target)

    ui.on("cascade_move", on_move)

    ticking = {"busy": False}

    async def tick() -> None:
        if ticking["busy"]:
            return
        ticking["busy"] = True
        try:
            await state.tick()
        except Exception as exc:  # noqa: BLE001 - a broken poll must never kill the UI
            print(f"[cascade] tick error: {type(exc).__name__}: {exc}", file=sys.stderr)
        finally:
            ticking["busy"] = False

    ui.timer(0.6, tick)


@app.on_startup
async def _prepare() -> None:
    """Prepare storage before the first client connects."""
    APP_HOME.mkdir(parents=True, exist_ok=True)
    await db.init(seed=not _ARGS.no_seed)
    project = await db.active_project()
    if project is not None:
        await db.set_active_project(project.id)


def main() -> None:
    global _ARGS
    _ARGS = _parse_args()
    native = not _ARGS.web and os.environ.get("CASCADE_HEADLESS") != "1"
    cfg = get_config()
    mode = "Dry-Run" if cfg.effective_dry_run else cfg.model
    print(f"Cascade · mode={mode} · config={APP_HOME / 'config.json'} · db={APP_HOME / 'cascade.db'}")
    if not native:
        print(f"Web interface: http://{_ARGS.host}:{_ARGS.port}")
    else:
        # The native window lives in its own process: hand it the Dock icon
        # (the .app bundle already ships one, this covers `uv run main.py`).
        app.native.start_args.update(desktop.window_start_args())
    ui.run(
        native=native,
        window_size=(1440, 900),
        title=desktop.APP_NAME,
        dark=True,
        favicon=FAVICON,
        host=_ARGS.host,
        port=_ARGS.port,
        reload=_ARGS.reload,
        show=False,
        show_welcome_message=False,
    )


if __name__ in {"__main__", "__mp_main__"}:
    # Required by the frozen macOS build: the native window is a spawned
    # multiprocessing child, which re-executes this executable.
    multiprocessing.freeze_support()
    main()
