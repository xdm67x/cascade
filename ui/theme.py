"""Cascade visual identity: dark Linear/Zed-inspired theme and reusable widgets."""

from __future__ import annotations

from nicegui import ui

from core.models import ROLE_META, STATUS_META
from i18n import status_label

# Design tokens -------------------------------------------------------------
BG = "#0B0D11"
SURFACE = "#13161C"
SURFACE_2 = "#171B23"
SURFACE_3 = "#1D2230"
BORDER = "#222631"
BORDER_STRONG = "#2C3240"
TEXT = "#E6E8EE"
MUTED = "#8B93A7"
FAINT = "#5A6172"
ACCENT = "#6366F1"
ACCENT_SOFT = "#818CF8"
VIOLET = "#8B5CF6"
DANGER = "#EF4444"
SUCCESS = "#10B981"
WARNING = "#F59E0B"

CSS = f"""
:root {{
  --c-bg: {BG};
  --c-surface: {SURFACE};
  --c-surface-2: {SURFACE_2};
  --c-border: {BORDER};
  --c-text: {TEXT};
  --c-muted: {MUTED};
  --c-accent: {ACCENT};
}}

html, body {{
  background: {BG} !important;
  color: {TEXT};
  font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Inter", "Segoe UI", sans-serif;
  -webkit-font-smoothing: antialiased;
  overflow: hidden;
}}

.nicegui-content {{ padding: 0 !important; gap: 0 !important; }}
.q-page {{ padding: 0 !important; }}
* {{ scrollbar-width: thin; scrollbar-color: #2A2F3A transparent; }}
*::-webkit-scrollbar {{ width: 8px; height: 8px; }}
*::-webkit-scrollbar-thumb {{ background: #262B36; border-radius: 8px; }}
*::-webkit-scrollbar-thumb:hover {{ background: #343B4A; }}
*::-webkit-scrollbar-track {{ background: transparent; }}

.mono, .mono .q-field__input, .mono textarea {{
  font-family: "SF Mono", "JetBrains Mono", ui-monospace, Menlo, monospace !important;
}}

/* Header ---------------------------------------------------------------- */
.cascade-root {{ align-items: stretch !important; }}
.cascade-root > * {{ width: 100%; }}

.cascade-header {{
  background: linear-gradient(180deg, #0E1117 0%, #0B0D11 100%);
  border-bottom: 1px solid {BORDER};
  height: 64px;
  min-height: 64px;
  padding: 0 20px;
  gap: 12px;
  display: flex;
  align-items: center;
  z-index: 40;
}}

.brand {{
  display: flex; align-items: center; gap: 11px; user-select: none;
}}
.brand-mark {{
  width: 30px; height: 30px; border-radius: 9px;
  background: linear-gradient(135deg, {ACCENT} 0%, {VIOLET} 100%);
  box-shadow: 0 0 0 1px rgba(99,102,241,.35), 0 6px 18px rgba(99,102,241,.35);
  display: flex; align-items: center; justify-content: center;
  color: white; font-size: 17px;
}}
.brand-name {{ font-size: 16px; font-weight: 650; letter-spacing: -0.02em; white-space: nowrap; }}
.brand-tag {{ font-size: 10.5px; color: {FAINT}; letter-spacing: .05em; text-transform: uppercase; white-space: nowrap; }}

.cascade-header .q-btn {{ flex: 0 0 auto; }}
.cascade-header .q-btn__content {{ white-space: nowrap; }}
.workspace-field {{ flex: 0 1 290px; min-width: 190px; }}
.workspace-field .q-field__control {{ height: 34px; min-height: 34px; }}
.workspace-field .q-field__control::before {{ border-color: {BORDER}; }}
.workspace-field input {{ font-size: 12px; font-family: "SF Mono", ui-monospace, monospace; }}
.workspace-field .q-field__native span {{ font-size: 12px; color: {TEXT}; overflow: hidden; text-overflow: ellipsis; }}
.workspace-field .q-field__label {{ font-size: 11px; }}

.segmented {{
  display: flex; background: {SURFACE}; border: 1px solid {BORDER};
  border-radius: 9px; padding: 3px; gap: 3px;
}}
.segmented .seg {{
  padding: 5px 13px; border-radius: 6px; font-size: 12.5px; font-weight: 550;
  color: {MUTED}; cursor: pointer; transition: all .15s ease; border: none; background: transparent;
}}
.segmented .seg:hover {{ color: {TEXT}; }}
.segmented .seg.active {{
  background: {SURFACE_3}; color: {TEXT};
  box-shadow: inset 0 0 0 1px {BORDER_STRONG}, 0 1px 2px rgba(0,0,0,.4);
}}

.btn-primary {{
  background: linear-gradient(180deg, #6D70F5, {ACCENT}) !important;
  color: white !important; font-weight: 600 !important; font-size: 12.5px !important;
  border: 1px solid rgba(129,140,248,.5) !important;
  box-shadow: 0 4px 14px rgba(99,102,241,.28);
  border-radius: 8px !important; text-transform: none !important;
}}
.btn-primary:hover {{ filter: brightness(1.08); }}
.btn-ghost {{
  background: {SURFACE} !important; color: {MUTED} !important;
  border: 1px solid {BORDER} !important; border-radius: 8px !important;
  text-transform: none !important; font-size: 12.5px !important;
}}
.btn-ghost:hover {{ color: {TEXT} !important; border-color: {BORDER_STRONG} !important; }}
.btn-danger {{
  background: rgba(239,68,68,.12) !important; color: #F87171 !important;
  border: 1px solid rgba(239,68,68,.35) !important; border-radius: 8px !important;
  text-transform: none !important; font-size: 12.5px !important;
}}
.btn-danger:hover {{ background: rgba(239,68,68,.2) !important; }}

.flow-pill {{
  display: inline-flex; align-items: center; gap: 7px;
  font-size: 11.5px; color: {MUTED}; background: {SURFACE};
  border: 1px solid {BORDER}; border-radius: 999px; padding: 5px 11px;
  max-width: 320px; min-width: 0; flex: 0 1 auto; overflow: hidden;
}}
.flow-pill > div {{ min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }}
.flow-pill.running {{ color: #FCD34D; border-color: rgba(245,158,11,.35); background: rgba(245,158,11,.07); }}

/* Board ----------------------------------------------------------------- */
.board-wrap {{ flex: 1 1 auto; min-height: 0; overflow: hidden; width: 100%; }}
.board-scroll {{
  display: flex; gap: 14px; padding: 18px 20px 24px; height: 100%;
  overflow-x: auto; overflow-y: hidden; align-items: stretch;
}}
.kanban-col {{
  flex: 1 1 208px; min-width: 208px; max-width: 360px;
  display: flex; flex-direction: column; min-height: 0;
  background: rgba(19,22,28,.55); border: 1px solid {BORDER}; border-radius: 12px;
  transition: border-color .15s ease, background .15s ease;
}}
.kanban-col.drop-target {{
  border-color: {ACCENT}; background: rgba(99,102,241,.07);
  box-shadow: inset 0 0 0 1px rgba(99,102,241,.25);
}}
.col-head {{
  display: flex; align-items: center; gap: 8px; padding: 12px 13px 10px;
  border-bottom: 1px solid {BORDER};
}}
.col-title {{ font-size: 11.5px; font-weight: 650; letter-spacing: .055em; text-transform: uppercase; }}
.col-count {{
  font-size: 10.5px; color: {MUTED}; background: {SURFACE_3};
  border-radius: 999px; padding: 1px 7px; min-width: 20px; text-align: center;
}}
.col-body {{
  flex: 1 1 auto; min-height: 90px; overflow-y: auto; overflow-x: hidden;
  padding: 9px; display: flex; flex-direction: column; gap: 8px;
}}
.col-empty {{
  border: 1px dashed {BORDER}; border-radius: 8px; color: {FAINT};
  font-size: 11.5px; padding: 18px 10px; text-align: center; margin-top: 2px;
}}

.card {{
  background: {SURFACE}; border: 1px solid {BORDER};
  border-radius: 9px; padding: 10px 11px 9px; cursor: grab;
  transition: border-color .14s ease, transform .14s ease, box-shadow .14s ease, opacity .14s;
  position: relative; user-select: none;
}}
.card:hover {{ border-color: #343B4C; transform: translateY(-1px); box-shadow: 0 8px 20px rgba(0,0,0,.35); }}
.card.dragging {{ opacity: .4; cursor: grabbing; }}
.card.running {{ border-color: rgba(245,158,11,.5); }}
.card.done {{ opacity: .72; }}
.card .card-code {{ font-size: 10.5px; color: {FAINT}; font-family: "SF Mono", ui-monospace, monospace; letter-spacing: .02em; }}
.card .card-title {{ font-size: 12.8px; line-height: 1.35; font-weight: 520; color: #D7DBE5; margin-top: 4px; }}
.card .card-meta {{ display: flex; align-items: center; gap: 5px; flex-wrap: wrap; margin-top: 8px; }}

.agent-badge {{
  display: inline-flex; align-items: center; gap: 4px;
  font-size: 10px; font-weight: 600; letter-spacing: .02em;
  padding: 2px 6px; border-radius: 5px; border: 1px solid transparent;
}}
.dep-badge {{
  display: inline-flex; align-items: center; gap: 3px;
  font-size: 9.8px; font-family: "SF Mono", ui-monospace, monospace;
  color: {MUTED}; background: {SURFACE_2}; border: 1px solid {BORDER};
  border-radius: 4px; padding: 1px 5px;
}}
.blocked-badge {{ color: #FCA5A5; background: rgba(239,68,68,.08); border-color: rgba(239,68,68,.25); }}

.activity {{
  width: 13px; height: 13px; border-radius: 50%;
  border: 1.6px solid rgba(245,158,11,.22); border-top-color: {WARNING};
  animation: spin .7s linear infinite;
}}
@keyframes spin {{ to {{ transform: rotate(360deg); }} }}
.pulse-dot {{
  width: 6px; height: 6px; border-radius: 50%; background: {WARNING};
  box-shadow: 0 0 0 0 rgba(245,158,11,.7); animation: pulse 1.6s infinite;
}}
@keyframes pulse {{
  0% {{ box-shadow: 0 0 0 0 rgba(245,158,11,.55); }}
  70% {{ box-shadow: 0 0 0 7px rgba(245,158,11,0); }}
  100% {{ box-shadow: 0 0 0 0 rgba(245,158,11,0); }}
}}

.add-card {{
  border: 1px dashed {BORDER}; color: {FAINT}; border-radius: 8px;
  font-size: 12px; padding: 7px; text-align: center; cursor: pointer;
  transition: all .15s ease;
}}
.add-card:hover {{ color: {ACCENT_SOFT}; border-color: rgba(99,102,241,.45); background: rgba(99,102,241,.05); }}

/* Drawer ---------------------------------------------------------------- */
.cascade-drawer {{
  background: {BG} !important; border-left: 1px solid {BORDER} !important;
  height: 100% !important; padding: 0 !important;
}}
.q-drawer:has(> .cascade-drawer) {{
  top: 64px !important; height: calc(100% - 64px) !important; z-index: 1500;
}}
.drawer-head {{ padding: 16px 20px 14px; border-bottom: 1px solid {BORDER}; width: 100%; box-sizing: border-box; }}
.drawer-tabs {{ padding: 0 8px; }}
.drawer-tabs .q-tabs__content {{ justify-content: flex-start; }}
.drawer-tabs .q-tab {{
  flex: 0 0 auto; padding: 0 12px; min-height: 46px;
  text-transform: none; font-size: 12.5px; color: {MUTED};
}}
.drawer-tabs .q-tab:hover {{ color: {TEXT}; }}
.drawer-tabs .q-tab--active {{ color: {TEXT}; }}
.drawer-tabs .q-tab__content {{ flex-direction: row; align-items: center; gap: 6px; min-height: 46px; }}
.drawer-tabs .q-tab__icon {{ font-size: 17px; }}
.drawer-tabs .q-tab__indicator {{ background: {ACCENT}; height: 2px; }}
.drawer-body {{ padding: 16px 20px 28px; width: 100%; box-sizing: border-box; }}
.cascade-drawer .q-drawer__content {{ display: flex; flex-direction: column; overflow: hidden; }}
.cascade-drawer .q-tab-panels {{ background: transparent !important; flex: 1 1 auto; min-height: 0; display: flex; flex-direction: column; }}
.cascade-drawer .q-tab-panel {{
  padding: 0 !important; flex: 1 1 auto; min-height: 0;
  overflow-y: auto; overflow-x: hidden; scrollbar-gutter: stable;
}}

.spec-area .q-field__control, .spec-area .q-field__native {{ height: 100% !important; }}
.spec-area .q-field__native {{
  font-family: "SF Mono", ui-monospace, monospace !important;
  font-size: 12.2px !important; line-height: 1.55 !important;
  color: #CDD3DF !important; resize: none !important; padding: 8px 12px !important;
}}
.spec-area .q-field__control {{ padding: 0 !important; }}
.field-dark .q-field__control {{ background: {SURFACE} !important; border-radius: 8px; }}
.field-dark .q-field__control::before {{ border-color: {BORDER} !important; }}
.field-dark .q-field__control:hover::before {{ border-color: {BORDER_STRONG} !important; }}
.field-dark .q-field__label, .field-dark .q-field__native, .field-dark .q-field__input {{ font-size: 12.5px; color: {TEXT}; }}

.console {{
  background: #08090D; border: 1px solid {BORDER}; border-radius: 9px;
  padding: 10px 12px; height: 100%; min-height: 260px;
  font-family: "SF Mono", ui-monospace, monospace; font-size: 11.6px; line-height: 1.5;
}}
.console .nicegui-log {{ height: 100%; }}
.console .q-scrollarea {{ height: 100%; }}
.console label, .console .nicegui-label, .console .q-scrollarea__content > div {{
  white-space: pre-wrap !important; overflow-wrap: anywhere !important;
  color: #A9B1C2; display: block; max-width: 100%;
}}
.console .q-scrollarea__container {{ overflow-x: hidden !important; }}

.result-file {{
  display: flex; align-items: center; gap: 8px; padding: 6px 9px;
  background: {SURFACE}; border: 1px solid {BORDER}; border-radius: 7px;
  font-family: "SF Mono", ui-monospace, monospace; font-size: 11.5px; color: #B7BFD0;
}}

.badge-soft {{
  display: inline-flex; align-items: center; gap: 5px;
  border-radius: 6px; padding: 2px 8px; font-size: 11px; font-weight: 550;
}}

/* DAG view -------------------------------------------------------------- */
.dag-wrap {{ flex: 1 1 auto; min-height: 0; overflow: auto; padding: 18px 22px 30px; width: 100%; }}
.dag-canvas {{
  background: radial-gradient(circle at 30% 0%, rgba(99,102,241,.07), transparent 55%), {SURFACE};
  border: 1px solid {BORDER}; border-radius: 14px; padding: 20px; min-height: 420px;
}}
.dag-canvas svg {{ width: 100% !important; height: auto !important; }}
.dag-canvas .mermaid, .dag-canvas [id^="mermaid"] {{ width: 100%; }}
.mermaid-viewport {{
  position: relative; width: 100%; height: 520px; overflow: hidden;
  cursor: grab; touch-action: none; border-radius: 10px;
  background: radial-gradient(circle at 50% 0%, rgba(99,102,241,.05), transparent 60%);
}}
.mermaid-viewport.dragging {{ cursor: grabbing; }}
.zoom-toolbar {{
  position: absolute; top: 10px; left: 10px; z-index: 6;
  display: flex; align-items: center; gap: 1px;
  background: rgba(23,27,35,.92); border: 1px solid {BORDER};
  border-radius: 8px; padding: 2px 4px; backdrop-filter: blur(6px);
}}
.mermaid-viewport .zoom-label {{
  position: absolute; right: 10px; bottom: 8px; font-size: 10.5px; color: {FAINT};
  font-family: "SF Mono", ui-monospace, monospace; pointer-events: none; user-select: none;
}}
.mermaid-host {{ display: block; position: relative; width: 100%; height: 100%; }}
.mermaid-host > div {{ width: 100%; transform-origin: 0 0; will-change: transform; }}
.mermaid-host > div > svg {{ display: block; margin: 0 auto; }}
.mermaid-host svg g.node {{ cursor: pointer; }}
.mermaid-host .zoom-hint {{
  position: absolute; left: 10px; bottom: 8px; font-size: 10.5px; color: {FAINT};
  pointer-events: none; user-select: none;
}}

.empty-state {{
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 10px; color: {MUTED}; padding: 60px 20px; text-align: center;
}}
.stat-chip {{
  display: flex; flex-direction: column; gap: 1px; padding: 8px 13px;
  background: {SURFACE}; border: 1px solid {BORDER}; border-radius: 9px; min-width: 84px;
}}
.stat-chip .n {{ font-size: 16px; font-weight: 650; letter-spacing: -.02em; }}
.stat-chip .l {{ font-size: 10px; color: {FAINT}; text-transform: uppercase; letter-spacing: .06em; }}

dialog .q-dialog__inner > div, .q-dialog .q-card {{
  background: {SURFACE} !important; color: {TEXT};
  border: 1px solid {BORDER_STRONG}; border-radius: 14px;
  box-shadow: 0 30px 80px rgba(0,0,0,.6);
}}
html body .q-notification, html body .q-notification.bg-positive,
html body .q-notification.bg-negative, html body .q-notification.bg-warning,
html body .q-notification.bg-info, html body .q-notification.bg-ongoing {{
  background: {SURFACE_3} !important; color: {TEXT} !important;
  border: 1px solid {BORDER_STRONG}; box-shadow: 0 16px 40px rgba(0,0,0,.5);
}}
.q-notification .q-icon {{ color: {ACCENT_SOFT} !important; }}
.q-notification.bg-positive .q-icon {{ color: {SUCCESS} !important; }}
.q-notification.bg-negative .q-icon {{ color: {DANGER} !important; }}
.q-notification.bg-warning .q-icon {{ color: {WARNING} !important; }}

.fade-in {{ animation: fadeIn .18s ease-out; }}
@keyframes fadeIn {{ from {{ opacity: 0; transform: translateY(3px); }} to {{ opacity: 1; transform: none; }} }}
"""

HEAD_HTML = """
<link rel="preconnect" href="https://fonts.googleapis.com">
"""


def install() -> None:
    """Inject the theme once per page."""
    ui.add_css(CSS)
    ui.add_head_html(HEAD_HTML)
    ui.dark_mode().enable()


# --------------------------------------------------------------------------- #
# Small building blocks
# --------------------------------------------------------------------------- #


def notify(message: str, *, type: str | None = None, position: str = "bottom", **kwargs) -> None:
    """Dark toast matching the app theme (Quasar's default colors are too loud)."""
    ui.notify(
        message,
        type=type,
        position=position,
        color=SURFACE_3,
        **{"textColor": TEXT, "attrs": {"style": f"border:1px solid {BORDER_STRONG}"}, **kwargs},
    )


def status_chip(status: str) -> ui.element:
    meta = STATUS_META.get(status, {"color": MUTED, "dot": MUTED})
    return ui.element("span").classes("badge-soft").style(
        f"color:{meta['color']};background:{meta['dot']}14;border:1px solid {meta['dot']}33"
    )


def fill_status_chip(element: ui.element, status: str) -> None:
    meta = STATUS_META.get(status, {"color": MUTED, "dot": MUTED})
    element.clear()
    element.style(
        f"color:{meta['color']};background:{meta['dot']}14;border:1px solid {meta['dot']}33"
    )
    with element:
        ui.element("span").style(
            f"width:6px;height:6px;border-radius:50%;background:{meta['dot']};display:inline-block"
        )
        ui.label(status_label(status)).style(
            f"color:{meta['color']};font-size:11px;font-weight:600"
        )


def role_chip(role: str) -> ui.element:
    meta = ROLE_META.get(role, ROLE_META["coder"])
    chip = ui.element("span").classes("agent-badge").style(
        f"color:{meta['color']};background:{meta['color']}14;border-color:{meta['color']}30"
    )
    with chip:
        ui.icon(meta["icon"]).style(f"font-size:11px;color:{meta['color']}")
        ui.label(meta["label"])
    return chip


def pill(text: str, *, color: str = MUTED, icon: str | None = None, mono: bool = False) -> ui.element:
    element = ui.element("span").classes("badge-soft" + (" mono" if mono else "")).style(
        f"color:{color};background:{color}12;border:1px solid {color}2e"
    )
    with element:
        if icon:
            ui.icon(icon).style(f"font-size:12px;color:{color}")
        ui.label(text)
    return element


def section_label(text: str) -> None:
    ui.label(text).style(
        f"font-size:10.5px;font-weight:650;letter-spacing:.07em;text-transform:uppercase;color:{FAINT}"
    )


def separator() -> None:
    ui.element("div").style(f"height:1px;background:{BORDER};margin:12px 0")


def button(text: str = "", *, icon: str | None = None, **kwargs) -> ui.button:
    """Quasar button without a color prop, so our CSS classes control the look."""
    return ui.button(text, icon=icon, color=None, **kwargs)


def icon_button(icon: str, *, tooltip: str = "", color: str = MUTED) -> ui.button:
    element = button(icon=icon).props("flat dense round size=sm").style(f"color:{color}")
    if tooltip:
        element.tooltip(tooltip)
    return element


def stat_chip(value: str, label: str, color: str = TEXT) -> ui.element:
    chip = ui.element("div").classes("stat-chip")
    with chip:
        ui.label(value).classes("n").style(f"color:{color}")
        ui.label(label).classes("l")
    return chip


# --------------------------------------------------------------------------- #
# Form fields (dark styling + i18n labels in one place)
# --------------------------------------------------------------------------- #


def text_input(
    label: str = "",
    value: str = "",
    *,
    placeholder: str = "",
    mono: bool = False,
    password: bool = False,
    width: str | None = None,
) -> ui.input:
    element = ui.input(
        label=label, value=value, placeholder=placeholder,
        password=password, password_toggle_button=password,
    ).props("outlined dense dark").classes("field-dark" + (" mono" if mono else ""))
    if width is None:
        element.classes("w-full")
    else:
        element.style(f"width:{width}")
    return element


def text_area(
    label: str = "",
    value: str = "",
    *,
    placeholder: str = "",
    height: str | None = None,
    autogrow: bool = False,
) -> ui.textarea:
    element = ui.textarea(
        label=label, value=value, placeholder=placeholder
    ).props("outlined dense dark" + (" autogrow" if autogrow else "")).classes("field-dark w-full")
    if height:
        element.style(f"height:{height}")
    return element


def number_field(
    label: str, value: float, *, minimum: float = 0, maximum: float = 100, step: float = 1
) -> ui.number:
    return (
        ui.number(label=label, value=value, min=minimum, max=maximum, step=step)
        .props("outlined dense dark")
        .classes("field-dark w-full")
    )


def select_field(
    options: dict,
    *,
    value=None,
    label: str = "",
    multiple: bool = False,
    clearable: bool = False,
    on_change=None,
) -> ui.select:
    element = ui.select(
        options, value=value, label=label, multiple=multiple, clearable=clearable,
        on_change=on_change,
    ).props("outlined dense dark")
    if multiple:
        element.props("use-chips")
    return element.classes("field-dark w-full")
