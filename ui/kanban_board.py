"""Kanban board with HTML5 drag &amp; drop between the six Cascade columns."""

from __future__ import annotations

from nicegui import ui

from core.models import STATUS_META, STATUSES, TicketDTO
from i18n import status_label, t

from . import theme
from .state import AppState

DND_SCRIPT = """
<script>
(() => {
  if (window.__cascadeDnD) return;
  window.__cascadeDnD = true;
  let dragging = null;

  const clearTargets = (except) => {
    document.querySelectorAll('.kanban-col.drop-target').forEach((col) => {
      if (col !== except) col.classList.remove('drop-target');
    });
  };

  document.addEventListener('dragstart', (event) => {
    const card = event.target.closest && event.target.closest('.card[draggable="true"]');
    if (!card) return;
    dragging = card;
    card.classList.add('dragging');
    try {
      event.dataTransfer.setData('text/plain', card.dataset.ticketId || '');
      event.dataTransfer.effectAllowed = 'move';
    } catch (err) { /* ignore */ }
  });

  document.addEventListener('dragend', () => {
    dragging = null;
    document.querySelectorAll('.card.dragging').forEach((c) => c.classList.remove('dragging'));
    clearTargets(null);
  });

  document.addEventListener('dragover', (event) => {
    const col = event.target.closest && event.target.closest('.kanban-col');
    if (!col || !dragging) return;
    event.preventDefault();
    try { event.dataTransfer.dropEffect = 'move'; } catch (err) { /* ignore */ }
    clearTargets(col);
    col.classList.add('drop-target');
  });

  document.addEventListener('dragleave', (event) => {
    const col = event.target.closest && event.target.closest('.kanban-col');
    if (!col) return;
    const next = event.relatedTarget;
    if (!next || !col.contains(next)) col.classList.remove('drop-target');
  });

  document.addEventListener('drop', (event) => {
    const col = event.target.closest && event.target.closest('.kanban-col');
    if (!col || !dragging) return;
    event.preventDefault();
    const status = col.dataset.status;
    let ticketId = 0;
    try { ticketId = Number(event.dataTransfer.getData('text/plain')); } catch (err) { /* ignore */ }
    if (!ticketId) ticketId = Number(dragging.dataset.ticketId);
    clearTargets(null);
    dragging.classList.remove('dragging');
    if (ticketId && status) emitEvent('cascade_move', {ticket_id: ticketId, status: status});
  });
})();
</script>
"""


def _ensure_script(state: AppState) -> None:
    if state.refs.get("dnd_scripted"):
        return
    ui.add_body_html(DND_SCRIPT)
    state.refs["dnd_scripted"] = True


def render(state: AppState) -> None:
    _ensure_script(state)
    with ui.element("div").classes("board-wrap"):
        if state.stats.get("total", 0) == 0:
            _empty_state(state)
            return
        with ui.element("div").classes("board-scroll"):
            for status in STATUSES:
                _column(state, status)


def _empty_state(state: AppState) -> None:
    with ui.element("div").classes("empty-state").style("height:100%"):
        with ui.element("div").style(
            f"width:52px;height:52px;border-radius:14px;background:{theme.SURFACE};"
            f"border:1px solid {theme.BORDER};display:flex;align-items:center;justify-content:center"
        ):
            ui.icon("water").style(f"font-size:26px;color:{theme.ACCENT_SOFT}")
        if not state.projects:
            ui.label(t("board.no_project_title")).style(
                "font-size:16px;font-weight:600;color:#D7DBE5"
            )
            ui.label(t("board.no_project_body")).style(
                f"font-size:12.5px;color:{theme.MUTED};max-width:420px"
            )
            theme.button(
                t("board.no_project_cta"),
                icon="create_new_folder",
                on_click=lambda: state.open_new_project(),
            ).classes("btn-primary").style("margin-top:6px")
            return
        ui.label(t("board.empty_title")).style("font-size:16px;font-weight:600;color:#D7DBE5")
        ui.label(t("board.empty_body")).style(
            f"font-size:12.5px;color:{theme.MUTED};max-width:420px"
        )
        theme.button(
            t("board.empty_cta"), icon="add", on_click=lambda: state.open_new_ticket("backlog")
        ).classes("btn-primary").style("margin-top:6px")


def _column(state: AppState, status: str) -> None:
    meta = STATUS_META[status]
    tickets = state.by_status(status)
    with ui.element("div").classes("kanban-col").props(f'data-status="{status}"'):
        with ui.element("div").classes("col-head"):
            ui.element("span").style(
                f"width:7px;height:7px;border-radius:50%;background:{meta['dot']};"
                f"box-shadow:0 0 8px {meta['dot']}66"
            )
            ui.label(status_label(status)).classes("col-title").style(f"color:{meta['color']}")
            ui.label(str(len(tickets))).classes("col-count")
            ui.element("div").style("flex:1")
            plus = theme.icon_button("add", tooltip=t("board.add_tooltip"), color=theme.FAINT)
            plus.on("click", lambda _event, s=status: state.open_new_ticket(s))
        with ui.element("div").classes("col-body"):
            if not tickets:
                ui.label(t("board.drop_hint")).classes("col-empty")
            for ticket in tickets:
                _card(state, ticket)
            add = ui.element("div").classes("add-card")
            with add:
                ui.label(t("board.add_card"))
            add.on("click", lambda _event, s=status: state.open_new_ticket(s))


def _card(state: AppState, ticket: TicketDTO) -> None:
    classes = "card fade-in"
    if ticket.status == "running":
        classes += " running"
    if ticket.status == "done":
        classes += " done"
    card = ui.element("div").classes(classes).props(
        f'draggable="true" data-ticket-id="{ticket.id}"'
    )
    with card:
        with ui.row().classes("items-center w-full").style("gap:6px;flex-wrap:nowrap"):
            ui.label(ticket.code).classes("card-code")
            if ticket.status == "running":
                ui.element("span").classes("activity")
            ui.element("div").style("flex:1")
            if ticket.spec.strip():
                ui.icon("description").style(f"font-size:13px;color:{theme.FAINT}").tooltip(
                    t("board.spec_available")
                )
            theme.role_chip(ticket.agent_role)
        ui.label(ticket.title).classes("card-title")
        with ui.element("div").classes("card-meta"):
            if ticket.status == "running":
                theme.pill(t("board.active"), color=theme.WARNING, icon="bolt")
            for parent in ticket.parents[:2]:
                badge = ui.element("span").classes("dep-badge")
                with badge:
                    ui.icon("trending_flat").style(f"font-size:11px;color:{theme.FAINT}")
                    ui.label(parent.code)
                badge.tooltip(t("board.depends_on", code=parent.code, title=parent.title))
            if len(ticket.parents) > 2:
                ui.label(f"+{len(ticket.parents) - 2}").classes("dep-badge")
            for child in ticket.children[:1]:
                downstream = ui.element("span").classes("dep-badge")
                with downstream:
                    ui.label(child.code)
                    ui.icon("east").style(f"font-size:11px;color:{theme.FAINT}")
                downstream.tooltip(t("board.unblocks", code=child.code, title=child.title))
            if len(ticket.children) > 1:
                ui.label(f"+{len(ticket.children) - 1}").classes("dep-badge")
            if ticket.blocked and ticket.parents:
                blocked = ui.element("span").classes("dep-badge blocked-badge")
                with blocked:
                    ui.icon("lock").style("font-size:10px")
                    ui.label(t("board.blocked"))
                blocked.tooltip(t("board.blocked_tooltip"))
            if ticket.changed_files:
                files = ui.element("span").classes("dep-badge")
                with files:
                    ui.icon("code").style(f"font-size:10px;color:{theme.SUCCESS}")
                    ui.label(str(len(ticket.changed_files)))
                files.tooltip(", ".join(ticket.changed_files[:8]))
    card.on("click", lambda _event, tid=ticket.id: state.select(tid))
    card.tooltip(
        t(
            "board.card_tooltip",
            title=ticket.title,
            deps=len(ticket.parents),
            children=len(ticket.children),
        )
    )
