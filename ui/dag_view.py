"""DAG view: Mermaid graph of the dependency flow, with pan & zoom, waves and bottlenecks."""

from __future__ import annotations

from nicegui import ui

from core import dag_engine
from core.models import STATUS_META, TicketDTO

from . import theme
from .state import AppState

MERMAID_CONFIG = {
    "theme": "base",
    "themeVariables": {
        "fontFamily": "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
        "fontSize": "13px",
        "background": "#13161C",
        "primaryColor": "#171B23",
        "primaryTextColor": "#E6E8EE",
        "primaryBorderColor": "#2C3240",
        "lineColor": "#3A4155",
        "secondaryColor": "#1D2230",
        "tertiaryColor": "#13161C",
        "edgeLabelBackground": "#0B0D11",
        "clusterBkg": "#0E1117",
        "clusterBorder": "#222631",
    },
    "flowchart": {"curve": "basis", "nodeSpacing": 42, "rankSpacing": 60, "padding": 12},
}

ZOOM_SCRIPT = """
<script>
(() => {
  if (window.__cascadeZoom) return;
  window.__cascadeZoom = true;
  const states = new WeakMap();

  const stageOf = (vp) => vp.querySelector('.mermaid-host > div');
  const stateOf = (vp) => {
    let st = states.get(vp);
    if (!st) { st = {s: 1, x: 0, y: 0, moved: false}; states.set(vp, st); }
    return st;
  };
  const labelOf = (vp) => {
    const wrap = vp.closest('.dag-wrap');
    return wrap ? wrap.querySelector('.zoom-value') : null;
  };

  function apply(vp) {
    const stage = stageOf(vp);
    if (!stage) return;
    const st = stateOf(vp);
    stage.style.transform = `translate(${st.x}px, ${st.y}px) scale(${st.s})`;
    const label = labelOf(vp);
    if (label) label.textContent = Math.round(st.s * 100) + '%';
  }

  function fit(vp) {
    const stage = stageOf(vp);
    const svg = stage && stage.querySelector('svg');
    if (!stage || !svg) return;
    const st = stateOf(vp);
    stage.style.transform = 'none';
    const vr = vp.getBoundingClientRect();
    const r = svg.getBoundingClientRect();
    if (!r.width || !r.height) return;
    const pad = 32;
    st.s = Math.min(1.4, Math.max(0.3, Math.min((vr.width - pad) / r.width, (vr.height - pad) / r.height)));
    st.x = (vr.width - r.width * st.s) / 2 - (r.left - vr.left) * st.s;
    st.y = (vr.height - r.height * st.s) / 2 - (r.top - vr.top) * st.s;
    apply(vp);
  }

  function zoomAt(vp, factor, clientX, clientY) {
    const st = stateOf(vp);
    const vr = vp.getBoundingClientRect();
    const px = (clientX === undefined ? vr.left + vr.width / 2 : clientX) - vr.left;
    const py = (clientY === undefined ? vr.top + vr.height / 2 : clientY) - vr.top;
    const next = Math.min(3.5, Math.max(0.3, st.s * factor));
    const ux = (px - st.x) / st.s;
    const uy = (py - st.y) / st.s;
    st.x = px - ux * next;
    st.y = py - uy * next;
    st.s = next;
    apply(vp);
  }

  function bind(vp) {
    if (vp.dataset.zoomReady) return;
    const stage = stageOf(vp);
    const svg = stage && stage.querySelector('svg');
    if (!stage || !svg) return;
    vp.dataset.zoomReady = '1';
    window.__cascadeZoomVp = vp;

    vp.addEventListener('wheel', (event) => {
      event.preventDefault();
      zoomAt(vp, event.deltaY < 0 ? 1.12 : 0.89, event.clientX, event.clientY);
    }, {passive: false});

    let drag = null;
    vp.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || event.target.closest('.zoom-toolbar')) return;
      const st = stateOf(vp);
      st.moved = false;
      drag = {id: event.pointerId, x: event.clientX, y: event.clientY, sx: st.x, sy: st.y};
      try { vp.setPointerCapture(event.pointerId); } catch (err) { /* ignore */ }
    });
    vp.addEventListener('pointermove', (event) => {
      if (!drag) return;
      const st = stateOf(vp);
      const dx = event.clientX - drag.x;
      const dy = event.clientY - drag.y;
      if (Math.abs(dx) + Math.abs(dy) > 4) {
        st.moved = true;
        vp.classList.add('dragging');
      }
      st.x = drag.sx + dx;
      st.y = drag.sy + dy;
      apply(vp);
    });
    const finish = () => {
      if (!drag) return;
      drag = null;
      vp.classList.remove('dragging');
      setTimeout(() => { stateOf(vp).moved = false; }, 80);
    };
    vp.addEventListener('pointerup', finish);
    vp.addEventListener('pointercancel', finish);
    vp.addEventListener('pointerleave', (event) => { if (!vp.hasPointerCapture(event.pointerId)) finish(); });

    // A pan must not be interpreted as a click on a Mermaid node.
    vp.addEventListener('click', (event) => {
      if (stateOf(vp).moved) {
        event.stopPropagation();
        event.preventDefault();
      }
    }, true);

    vp.addEventListener('dblclick', (event) => {
      event.preventDefault();
      fit(vp);
    });

    requestAnimationFrame(() => fit(vp));
  }

  function bindAll() {
    document.querySelectorAll('.mermaid-viewport').forEach((vp) => {
      if (!vp.dataset.zoomReady && vp.querySelector('svg')) bind(vp);
    });
  }

  window.cascadeZoomBy = (factor) => {
    const vp = window.__cascadeZoomVp;
    if (vp && document.body.contains(vp)) zoomAt(vp, factor);
  };
  window.cascadeZoomFit = () => {
    const vp = window.__cascadeZoomVp;
    if (vp && document.body.contains(vp)) fit(vp);
  };

  const observer = new MutationObserver(bindAll);
  const start = () => {
    observer.observe(document.body, {childList: true, subtree: true});
    bindAll();
  };
  if (document.body) start(); else document.addEventListener('DOMContentLoaded', start);
  setTimeout(bindAll, 120);
  setTimeout(bindAll, 600);
})();
</script>
"""


def _zoom_controls() -> None:
    with ui.element("div").classes("zoom-toolbar"):
        theme.icon_button("remove", tooltip="Dézoomer", color=theme.MUTED).on(
            "click", lambda: ui.run_javascript("window.cascadeZoomBy && window.cascadeZoomBy(0.85)")
        )
        ui.label("100%").classes("zoom-value mono").style(
            f"font-size:10.8px;color:{theme.MUTED};min-width:38px;text-align:center;user-select:none"
        )
        theme.icon_button("add", tooltip="Zoomer", color=theme.MUTED).on(
            "click", lambda: ui.run_javascript("window.cascadeZoomBy && window.cascadeZoomBy(1.18)")
        )
        theme.icon_button("fit_screen", tooltip="Ajuster à la vue (double-clic)", color=theme.MUTED).on(
            "click", lambda: ui.run_javascript("window.cascadeZoomFit && window.cascadeZoomFit()")
        )


def render(state: AppState) -> None:
    tickets = state.tickets
    edges = state.edges
    with ui.element("div").classes("dag-wrap"):
        with ui.row().classes("w-full items-start justify-between").style("gap:16px;margin-bottom:14px"):
            with ui.column().style("gap:3px"):
                ui.label("Graphe de dépendances").style("font-size:16px;font-weight:650;letter-spacing:-.01em")
                ui.label(
                    "Ordre d'exécution du flot — les nœuds à double contour sont des goulots "
                    "(2+ tickets en aval). Molette pour zoomer, glisser pour déplacer."
                ).style(f"font-size:12.2px;color:{theme.MUTED};max-width:700px")
            with ui.row().classes("items-center gap-2"):
                theme.stat_chip(str(len(tickets)), "tickets")
                theme.stat_chip(str(state.stats.get("done", 0)), "terminés", theme.SUCCESS)
                theme.stat_chip(str(state.stats.get("running", 0)), "en cours", theme.WARNING)
                theme.icon_button("refresh", tooltip="Rafraîchir le graphe", color=theme.MUTED).on(
                    "click", state.refresh_views
                )

        cycle = dag_engine.detect_cycle([ticket.id for ticket in tickets], edges) if tickets else None
        if cycle:
            with ui.element("div").style(
                "background:rgba(239,68,68,.08);border:1px solid rgba(239,68,68,.35);"
                "border-radius:9px;padding:10px 14px;margin-bottom:12px;width:100%"
            ):
                with ui.row().classes("items-center gap-2"):
                    ui.icon("error").style(f"color:{theme.DANGER};font-size:18px")
                    ui.label("Cycle détecté dans les dépendances — le flot ne peut pas démarrer.").style(
                        "color:#FCA5A5;font-size:12.5px;font-weight:550"
                    )
                ui.label(" → ".join(str(node) for node in cycle)).style(
                    "font-family:SF Mono,ui-monospace,monospace;font-size:11.5px;color:#F87171;margin-top:2px"
                )

        if not tickets:
            with ui.element("div").classes("dag-canvas"):  # noqa: SIM117
                with ui.element("div").classes("empty-state"):
                    ui.icon("account_tree").style(f"font-size:30px;color:{theme.FAINT}")
                    ui.label("Aucune dépendance à visualiser").style("font-size:14px;font-weight:550")
                    ui.label("Créez des tickets puis liez-les dans l'inspecteur (onglet Spécification).").style(
                        f"font-size:12px;color:{theme.MUTED}"
                    )
            return

        with ui.element("div").classes("dag-canvas"):  # noqa: SIM117
            with ui.element("div").classes("mermaid-viewport"):
                _zoom_controls()
                with ui.element("div").classes("mermaid-host"):
                    diagram = dag_engine.mermaid_diagram(tickets, edges)
                    ui.mermaid(diagram, config=MERMAID_CONFIG, on_node_click=lambda e: _on_node(state, e))
                ui.label("Molette : zoom · glisser : déplacer · double-clic : ajuster").classes("zoom-hint")

        _legend()
        _waves(state)


def _on_node(state: AppState, event) -> None:
    node = getattr(event, "node_id", "") or ""
    if node.startswith("t"):
        try:
            ticket_id = int(node[1:])
        except ValueError:
            return
        if state.ticket(ticket_id) is not None:
            state.select(ticket_id)


def _legend() -> None:
    with ui.row().classes("items-center gap-4").style("margin:14px 2px 18px;flex-wrap:wrap"):
        for meta in STATUS_META.values():
            with ui.row().classes("items-center gap-1").style("gap:6px"):
                ui.element("span").style(
                    f"width:8px;height:8px;border-radius:3px;background:{meta['dot']};opacity:.9"
                )
                ui.label(meta["label"]).style(f"font-size:11px;color:{theme.MUTED}")
        with ui.row().classes("items-center gap-1").style("gap:6px;margin-left:6px"):
            ui.element("span").style(
                f"width:16px;height:8px;border-radius:3px;background:transparent;"
                f"border:2px solid {theme.ACCENT}"
            )
            ui.label("goulot / cycle").style(f"font-size:11px;color:{theme.MUTED}")


def _waves(state: AppState) -> None:
    try:
        waves = dag_engine.execution_waves(state.tickets, state.edges)
    except dag_engine.CycleError:
        return
    by_id = {ticket.id: ticket for ticket in state.tickets}
    with ui.column().style("gap:8px;width:100%"):
        theme.section_label("Vagues d'exécution")
        for index, wave in enumerate(waves, start=1):
            with ui.row().classes("items-center gap-3").style("width:100%;flex-wrap:nowrap"):
                ui.label(f"Vague {index}").style(
                    f"font-size:11px;color:{theme.FAINT};min-width:58px;font-weight:600"
                )
                with ui.row().classes("gap-2").style("flex-wrap:wrap"):
                    for ticket_id in wave:
                        ticket = by_id.get(ticket_id)
                        if ticket is None:
                            continue
                        _wave_ticket(state, ticket)


def _wave_ticket(state: AppState, ticket: TicketDTO) -> None:
    meta = STATUS_META.get(ticket.status, STATUS_META["backlog"])
    chip = ui.element("div").style(
        f"display:flex;align-items:center;gap:7px;padding:5px 10px;border-radius:7px;"
        f"background:{theme.SURFACE};border:1px solid {theme.BORDER};cursor:pointer"
    )
    with chip:
        ui.element("span").style(f"width:6px;height:6px;border-radius:50%;background:{meta['dot']}")
        ui.label(ticket.code).style(
            f"font-size:10.5px;color:{theme.FAINT};font-family:SF Mono,ui-monospace,monospace"
        )
        ui.label(ticket.title[:42] + ("…" if len(ticket.title) > 42 else "")).style(
            "font-size:11.5px;color:#C4CBD8;max-width:280px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap"
        )
        if ticket.blocked and ticket.status != "done":
            ui.icon("lock").style("font-size:11px;color:#F87171")
    chip.on("click", lambda _event, tid=ticket.id: state.select(tid))
