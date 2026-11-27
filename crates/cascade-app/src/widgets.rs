//! Design-system building blocks for the Cascade GPUI app.
//!
//! Every widget here mirrors a piece of the NiceGUI theme (`ui/theme.py`):
//! same colours, radii, sizes and typography, so the rewrite is visually
//! indistinguishable from the Python app.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::agent_status::AgentState;
use cascade_core::i18n::{status_label, t, Language};
use cascade_core::models::{Role, Status};
use cascade_core::theme as th;

pub fn white() -> Rgba {
    rgb(0xFFFFFF)
}

/// A styled text node.
pub fn text(value: impl Into<SharedString>, size: f32, color: u32, weight: FontWeight) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .font_weight(weight)
        .child(value.into())
}

pub fn body(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    text(value, size, color, FontWeight::NORMAL)
}

#[allow(dead_code)]
pub fn medium(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    text(value, size, color, FontWeight::MEDIUM)
}

pub fn strong(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    text(value, size, color, FontWeight::SEMIBOLD)
}

/// Monospace text (ticket codes, paths, the agent console).
pub fn mono(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .font_family(th::FONT_MONO)
        .text_size(px(size))
        .text_color(rgb(color))
        .child(value.into())
}

#[allow(dead_code)]
pub fn tiny_label(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(th::FAINT))
        .child(value.into())
}

pub fn section_label(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(th::FAINT))
        .child(value.into())
}

pub fn divider() -> Div {
    div().w_full().h(px(1.0)).bg(rgb(th::BORDER))
}

pub fn v_divider(height: f32) -> Div {
    div().w(px(1.0)).h(px(height)).bg(rgb(th::BORDER))
}

/// Status dot with a soft glow, used in column headers.
pub fn dot(color: u32, size: f32) -> Div {
    div()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .bg(rgb(color))
        .flex_shrink_0()
}

/// Rounded soft badge (`badge-soft` in the CSS theme).
pub fn chip(label: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(th::RADIUS_SM))
        .bg(rgb(bg).opacity(0.14))
        .border_1()
        .border_color(rgb(bg).opacity(0.22))
        .text_size(px(11.0))
        .text_color(rgb(fg))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

pub fn status_chip(status: Status, language: Language) -> Div {
    chip(
        status_label(language, status.as_str()),
        status.color(),
        status.dot(),
    )
}

pub fn role_chip(role: Role) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(rgb(role.color()).opacity(0.08))
        .border_1()
        .border_color(rgb(role.color()).opacity(0.22))
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(role.color()))
        .child(
            Icon::new(icon_for_role(role))
                .size(px(10.5))
                .text_color(rgb(role.color())),
        )
        .child(role.label())
}

pub fn icon_for_role(role: Role) -> IconName {
    match role {
        Role::Orchestrator => IconName::Sparkles,
        Role::Architect => IconName::GitFork,
        Role::Implementer => IconName::Terminal,
        Role::Reviewer => IconName::CheckCheck,
    }
}

/// Small mono badge for dependency codes (`dep-badge`).
pub fn dep_badge(label: impl Into<SharedString>, icon: Option<IconName>, blocked: bool) -> Div {
    let (fg, bg, border) = if blocked {
        (
            0xFCA5A5u32,
            rgb(0xEF4444).opacity(0.18),
            rgb(0xEF4444).opacity(0.5),
        )
    } else {
        (th::MUTED, rgb(th::SURFACE_2), rgb(th::BORDER))
    };
    let mut badge = div()
        .flex()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(132.0))
        .items_center()
        .gap(px(3.0))
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .font_family(th::FONT_MONO)
        .text_size(px(9.8))
        .text_color(rgb(fg));
    if let Some(name) = icon {
        badge = badge.child(
            div()
                .flex_shrink_0()
                .child(Icon::new(name).size(px(9.5)).text_color(rgb(fg))),
        );
    }
    badge.child(div().truncate().min_w(px(0.0)).child(label.into()))
}

pub fn stat_chip(
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    color: u32,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .px(px(13.0))
        .py(px(8.0))
        .min_w(px(84.0))
        .rounded(px(th::RADIUS_MD))
        .bg(rgb(th::SURFACE))
        .border_1()
        .border_color(rgb(th::BORDER))
        .child(text(value.into(), 16.0, color, FontWeight::SEMIBOLD))
        .child(
            div()
                .text_size(px(10.0))
                .text_color(rgb(th::FAINT))
                .child(label.into()),
        )
}

// --------------------------------------------------------------------------- //
// Buttons
// --------------------------------------------------------------------------- //

/// Gradient-indigo primary action ("Lancer le flot", "Valider", …).
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    cx: &App,
) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(th::ACCENT).into())
        .foreground(white().into())
        .hover(rgb(0x6D70F5).into())
        .active(rgb(0x5457E0).into())
        .shadow(true);
    let mut button = Button::new(id).custom(style).label(label.into());
    if let Some(icon) = icon {
        button = button.icon(icon);
    }
    button
}

pub fn ghost_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    cx: &App,
) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(th::SURFACE).into())
        .foreground(rgb(th::MUTED).into())
        .hover(rgb(th::SURFACE_3).into())
        .active(rgb(th::SURFACE_3).into());
    let mut button = Button::new(id).custom(style).label(label.into());
    if let Some(icon) = icon {
        button = button.icon(icon);
    }
    button
}

pub fn danger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    cx: &App,
) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(th::DANGER).into())
        .foreground(rgb(th::DANGER_TEXT).into())
        .hover(rgb(0x2A1518).into())
        .active(rgb(0x3A1A1E).into());
    let mut button = Button::new(id).custom(style).label(label.into());
    if let Some(icon) = icon {
        button = button.icon(icon);
    }
    button
}

/// Borderless icon action used in the header, columns and drawer.
pub fn icon_button(id: impl Into<ElementId>, icon: IconName, color: u32, cx: &App) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(th::SURFACE).opacity(0.0).into())
        .foreground(rgb(color).into())
        .hover(rgb(th::SURFACE_3).into())
        .active(rgb(th::SURFACE_3).into());
    Button::new(id).custom(style).icon(icon).compact()
}

#[allow(dead_code)]
pub fn bordered_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    color: u32,
    _cx: &App,
) -> Button {
    Button::new(id)
        .icon(icon)
        .outline()
        .rounded(px(th::RADIUS_MD))
        .text_color(rgb(color))
}

/// A 30×30 gradient brand mark with the Cascade droplet.
pub fn brand_mark() -> Div {
    div()
        .w(px(30.0))
        .h(px(30.0))
        .rounded(px(9.0))
        .bg(rgb(th::ACCENT))
        .flex()
        .items_center()
        .justify_center()
        .shadow_md()
        .child(
            Icon::new(IconName::Droplet)
                .size(px(16.0))
                .text_color(white()),
        )
}

/// The dark, outlined dropdown trigger used in the header.
pub fn select_field(id: impl Into<ElementId>, label: &str, value: &str, cx: &App) -> Button {
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(th::SURFACE).into())
                .foreground(rgb(th::TEXT).into())
                .hover(rgb(th::SURFACE_2).into())
                .active(rgb(th::SURFACE_3).into()),
        )
        .label(value.to_string())
        .dropdown_caret(true)
        .tooltip(label.to_string())
}

/// Accent colour of an agent state: green while it works, violet while it
/// reviews, red on failure, grey when it does not run.
pub fn agent_state_color(state: AgentState) -> u32 {
    match state {
        AgentState::Running | AgentState::Finishing => th::SUCCESS,
        AgentState::Reviewing => th::VIOLET,
        AgentState::Failed => th::DANGER,
        AgentState::Idle | AgentState::Waiting => th::FAINT,
    }
}

/// Soft badge naming the state of an agent (`agents.state.*`).
pub fn agent_state_chip(state: AgentState, language: Language) -> Div {
    let color = agent_state_color(state);
    chip(
        t(language, &format!("agents.state.{}", state.as_str()), &[]),
        color,
        color,
    )
}

#[cfg(test)]
mod tests {
    use super::agent_state_color;
    use cascade_core::agent_status::AgentState;
    use cascade_core::theme as th;

    #[test]
    fn state_colors_follow_the_spec() {
        assert_eq!(agent_state_color(AgentState::Running), th::SUCCESS);
        assert_eq!(agent_state_color(AgentState::Finishing), th::SUCCESS);
        assert_eq!(agent_state_color(AgentState::Reviewing), th::VIOLET);
        assert_eq!(agent_state_color(AgentState::Failed), th::DANGER);
        assert_eq!(agent_state_color(AgentState::Idle), th::FAINT);
        assert_eq!(agent_state_color(AgentState::Waiting), th::FAINT);
    }
}
