//! Kanban board: five status columns, ticket cards and animated drag & drop.
//!
//! Tickets are only created in the Backlog: the orchestrator files them there,
//! and a manual ticket always starts there too. Every other column is a
//! destination, never a creation point.
//!
//! A right click on a card opens a context menu (edit, move to a status,
//! delete). It only routes to the existing mutations — `select`,
//! `move_ticket`, `open_modal(ConfirmDelete)` — so the guards and logs stay
//! in one place.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::i18n::{status_label, t};
use cascade_core::models::{PrState, Status, Ticket};
use cascade_core::theme as th;

use crate::app::{CardMenu, Cascade, Modal};
use crate::widgets::*;

/// Payload dragged between columns.
#[derive(Clone)]
pub struct TicketDrag {
    pub id: i64,
    pub title: String,
    pub code: String,
}

/// The floating card painted under the pointer during a drag.
///
/// GPUI repaints this view at the cursor position on every frame, so it
/// follows the pointer without any manual bookkeeping.
struct DragPreview {
    code: String,
    title: String,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .w(px(224.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(th::RADIUS_MD))
            .bg(rgb(th::SURFACE_3))
            .border_1()
            .border_color(rgb(th::ACCENT).opacity(0.85))
            .shadow_2xl()
            .opacity(0.97)
            .child(mono(self.code.clone(), 10.5, th::ACCENT_SOFT))
            .child(
                div()
                    .text_size(px(12.8))
                    .text_color(rgb(th::TEXT_STRONG))
                    .child(self.title.clone()),
            )
    }
}

/// Statuses offered by the card menu's "Move to" section, in board order:
/// every column except the ticket's own and `Running`, which only the
/// orchestrator may set.
pub(crate) fn transition_targets(current: Status) -> Vec<Status> {
    Status::ALL
        .into_iter()
        .filter(|status| *status != current && *status != Status::Running)
        .collect()
}

/// Reaction of a card menu entry, run after the menu is closed.
type CardMenuAction = Box<dyn Fn(&mut Cascade, &mut Window, &mut Context<Cascade>)>;

impl Cascade {
    pub fn board(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        if self.stats.total() == 0 {
            return self.board_empty(cx).into_any_element();
        }
        let columns = Status::ALL
            .into_iter()
            .map(|status| self.column(status, cx))
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            // Capture-phase handler: a drag moving over a gap between columns
            // clears the highlight; column handlers (deeper in the tree) set it
            // again when the pointer really is over a column.
            .on_drag_move::<TicketDrag>(cx.listener(|this, _event, _, cx| {
                if this.drag_target.take().is_some() {
                    this.drag_card = None;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    // A drag released outside every column leaves no drop event.
                    if this.drag_target.take().is_some() {
                        this.drag_card = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("board-scroll")
                    .flex()
                    .gap(px(14.0))
                    .px(px(20.0))
                    .pt(px(18.0))
                    .pb(px(24.0))
                    .h_full()
                    .w_full()
                    .items_stretch()
                    .overflow_x_scroll()
                    .children(columns),
            )
            .into_any_element()
    }

    fn board_empty(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let no_project = self.projects.is_empty();
        let (title, body, cta, icon, action) = if no_project {
            (
                t(language, "board.no_project_title", &[]),
                t(language, "board.no_project_body", &[]),
                t(language, "board.no_project_cta", &[]),
                IconName::FolderPlus,
                true,
            )
        } else {
            (
                t(language, "board.empty_title", &[]),
                t(language, "board.empty_body", &[]),
                t(language, "board.empty_cta", &[]),
                IconName::Sparkles,
                false,
            )
        };
        let mut button = primary_button("empty-cta", cta, Some(icon), cx).mt(px(6.0));
        button = if action {
            button.on_click(cx.listener(|this, _, _, cx| {
                this.open_modal(crate::app::Modal::NewProject, cx);
            }))
        } else {
            button.on_click(cx.listener(|this, _, _, cx| {
                this.open_modal(crate::app::Modal::NewTask, cx);
            }))
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .p(px(40.0))
            .child(
                div()
                    .w(px(52.0))
                    .h(px(52.0))
                    .rounded(px(14.0))
                    .bg(rgb(th::SURFACE))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Droplet)
                            .size(px(26.0))
                            .text_color(rgb(th::ACCENT_SOFT)),
                    ),
            )
            .child(strong(title, 16.0, th::TEXT_STRONG))
            .child(
                div()
                    .max_w(px(420.0))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(rgb(th::MUTED))
                    .child(body),
            )
            .child(button)
    }

    fn column(&mut self, status: Status, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let tickets: Vec<Ticket> = self
            .tickets
            .iter()
            .filter(|ticket| ticket.status == status)
            .cloned()
            .collect();
        let count = tickets.len();
        let is_target = self.drag_target == Some(status);

        let mut body = div()
            .id(SharedString::from(format!("col-body-{}", status as usize)))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(9.0))
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();

        if tickets.is_empty() && !is_target {
            body = body.child(self.empty_hint());
        }
        body = body.children(tickets.iter().map(|ticket| self.card(ticket, cx)));
        if is_target {
            body = body.child(self.drop_slot(status));
        }
        if status == Status::Backlog && !is_target {
            body = body.child(self.add_card(cx));
        }

        let mut head = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(13.0))
            .pt(px(12.0))
            .pb(px(10.0))
            .border_b_1()
            .border_color(rgb(th::BORDER))
            .child(dot(status.dot(), 7.0))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(status.color()))
                    .child(status_label(language, status.as_str()).to_uppercase()),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(rgb(th::SURFACE_3))
                    .text_size(px(10.5))
                    .text_color(rgb(th::MUTED))
                    .child(count.to_string()),
            )
            .child(div().flex_1());
        // Creation is backlog-only.
        if status == Status::Backlog {
            head = head.child(
                icon_button("col-add", IconName::Plus, th::FAINT, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.open_new_ticket(cx))),
            );
        }

        let column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(208.0))
            .max_w(px(380.0))
            .h_full()
            .min_h(px(0.0))
            .rounded(px(th::RADIUS_LG))
            .bg(if is_target {
                rgb(th::ACCENT).opacity(0.05)
            } else {
                rgb(th::SURFACE).opacity(0.55)
            })
            .border_1()
            .border_color(if is_target {
                rgb(th::ACCENT).opacity(0.55)
            } else {
                rgb(th::BORDER)
            })
            .on_drag_move::<TicketDrag>(cx.listener(
                move |this, event: &DragMoveEvent<TicketDrag>, _, cx| {
                    let Some(drag) = event.dragged_item().downcast_ref::<TicketDrag>() else {
                        return;
                    };
                    let same_target = this.drag_target == Some(status);
                    let same_card = this
                        .drag_card
                        .as_ref()
                        .map(|(code, _)| code == &drag.code)
                        .unwrap_or(false);
                    if !same_target || !same_card {
                        this.drag_target = Some(status);
                        this.drag_card = Some((drag.code.clone(), drag.title.clone()));
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(move |this, drag: &TicketDrag, _, cx| {
                this.drag_target = None;
                this.drag_card = None;
                this.move_ticket(drag.id, status, cx);
            }))
            .child(head)
            .child(body);

        // Highlight fades in when the drag enters the column.
        column.with_animation(
            SharedString::from(format!("column-{}-{}", status as usize, is_target)),
            Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
            move |element, delta| {
                if is_target {
                    element.border_color(rgb(th::ACCENT).opacity(0.25 + 0.35 * delta))
                } else {
                    element
                }
            },
        )
    }

    fn empty_hint(&self) -> impl IntoElement {
        let language = self.language();
        div()
            .flex()
            .items_center()
            .justify_center()
            .py(px(18.0))
            .px(px(10.0))
            .rounded(px(th::RADIUS_MD))
            .border_1()
            .border_dashed()
            .border_color(rgb(th::BORDER))
            .text_size(px(11.5))
            .text_color(rgb(th::FAINT))
            .child(t(language, "board.drop_hint", &[]))
    }

    /// Ghost slot appended to the hovered column: where the card will land.
    fn drop_slot(&self, status: Status) -> impl IntoElement {
        let (code, title) = self
            .drag_card
            .clone()
            .unwrap_or_else(|| (String::new(), String::new()));
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .min_w(px(0.0))
            .w_full()
            .px(px(11.0))
            .py(px(10.0))
            .rounded(px(th::RADIUS_MD))
            .border_1()
            .border_dashed()
            .border_color(rgb(th::ACCENT).opacity(0.65))
            .bg(rgb(th::ACCENT).opacity(0.07))
            .child(mono(code, 10.5, th::ACCENT_SOFT))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.4))
                    .text_color(rgb(th::TEXT_SOFT))
                    .child(title),
            )
            .with_animation(
                SharedString::from(format!("drop-slot-{}", status as usize)),
                Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()),
                |element, delta| element.opacity(delta).mt(px((1.0 - delta) * 5.0)),
            )
    }

    fn add_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("add-card-backlog")
            .flex()
            .items_center()
            .justify_center()
            .py(px(7.0))
            .rounded(px(th::RADIUS_MD))
            .border_1()
            .border_dashed()
            .border_color(rgb(th::BORDER))
            .text_size(px(12.0))
            .text_color(rgb(th::FAINT))
            .cursor_pointer()
            .hover(|style| {
                style
                    .bg(rgb(th::ACCENT).opacity(0.05))
                    .border_color(rgb(th::ACCENT).opacity(0.45))
                    .text_color(rgb(th::ACCENT_SOFT))
            })
            .child(self.tr("board.add_card"))
            .on_click(cx.listener(|this, _, _, cx| this.open_new_ticket(cx)))
    }

    fn card(&mut self, ticket: &Ticket, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let ticket = ticket.clone();
        let id = ticket.id;
        let mut head = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_w(px(0.0))
            .child(div().flex_shrink_1().min_w(px(0.0)).truncate().child(mono(
                ticket.code.clone(),
                10.5,
                th::FAINT,
            )))
            .child(div().flex_1());
        if ticket.status == Status::Running {
            head = head.child(
                div()
                    .flex_shrink_0()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(rgb(th::WARNING)),
            );
        }
        if !ticket.spec.trim().is_empty() {
            head = head.child(
                Icon::new(IconName::FileText)
                    .size(px(13.0))
                    .text_color(rgb(th::FAINT)),
            );
        }

        // Everything micro — role, dependencies, blocking, touched files — goes
        // on a wrapping row: a narrow column pushes the badges to a new line
        // instead of painting them outside the card.
        let mut meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(5.0))
            .mt(px(8.0))
            .min_w(px(0.0))
            .child(role_chip(ticket.agent_role));
        if ticket.status == Status::Running {
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(rgb(th::WARNING).opacity(0.1))
                    .border_1()
                    .border_color(rgb(th::WARNING).opacity(0.3))
                    .text_size(px(10.0))
                    .text_color(rgb(th::WARNING_TEXT))
                    .child(Icon::new(IconName::Bolt).size(px(10.0)))
                    .child(self.tr("board.active")),
            );
        }
        for parent in ticket.parents.iter().take(2) {
            meta = meta.child(dep_badge(
                parent.code.clone(),
                Some(IconName::ArrowRight),
                false,
            ));
        }
        if ticket.parents.len() > 2 {
            meta = meta.child(dep_badge(
                format!("+{}", ticket.parents.len() - 2),
                None,
                false,
            ));
        }
        for child in ticket.children.iter().take(1) {
            meta = meta.child(dep_badge(
                child.code.clone(),
                Some(IconName::ArrowRight),
                false,
            ));
        }
        if ticket.children.len() > 1 {
            meta = meta.child(dep_badge(
                format!("+{}", ticket.children.len() - 1),
                None,
                false,
            ));
        }
        if ticket.blocked() && !ticket.parents.is_empty() {
            meta = meta.child(dep_badge(
                t(language, "board.blocked", &[]),
                Some(IconName::Lock),
                true,
            ));
        }
        if !ticket.changed_files.is_empty() {
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgb(th::SURFACE_2))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .font_family(th::FONT_MONO)
                    .text_size(px(9.8))
                    .text_color(rgb(th::SUCCESS_TEXT))
                    .child(Icon::new(IconName::Code).size(px(9.5)))
                    .child(ticket.changed_files.len().to_string()),
            );
        }
        // Pull request badge: open (GitHub or local) / merged / closed.
        if matches!(ticket.status, Status::Review | Status::Done)
            && ticket.pr_state != PrState::None
        {
            let color = match ticket.pr_state {
                PrState::Open => th::ACCENT_SOFT,
                PrState::Merged => th::SUCCESS_TEXT,
                PrState::Closed => th::DANGER_TEXT,
                PrState::None => th::FAINT,
            };
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgb(th::SURFACE_2))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .child(
                        Icon::new(IconName::GitPullRequest)
                            .size(px(10.0))
                            .text_color(rgb(color)),
                    )
                    .child(div().text_size(px(9.8)).text_color(rgb(color)).child(t(
                        language,
                        match ticket.pr_state {
                            PrState::Merged => "pr.merged",
                            PrState::Closed => "pr.closed",
                            _ if ticket.pr_url.trim().is_empty() => "pr.local",
                            _ => "pr.open",
                        },
                        &[],
                    ))),
            );
        }

        let drag_payload = TicketDrag {
            id,
            title: ticket.title.clone(),
            code: ticket.code.clone(),
        };
        let source_dimmed = self
            .drag_card
            .as_ref()
            .map(|(code, _)| code == &ticket.code)
            .unwrap_or(false);

        let card = div()
            .id(SharedString::from(format!("card-{id}")))
            .flex()
            .flex_col()
            .min_w(px(0.0))
            .w_full()
            .p(px(11.0))
            .rounded(px(th::RADIUS_MD))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(if ticket.status == Status::Running {
                rgb(th::WARNING).opacity(0.5)
            } else {
                rgb(th::BORDER)
            })
            .cursor_pointer()
            .hover(|style| style.border_color(rgb(0x343B4C)).bg(rgb(th::SURFACE_2)))
            .on_drag(drag_payload, move |drag: &TicketDrag, _position, _, cx| {
                let code = drag.code.clone();
                let title = drag.title.clone();
                cx.new(|_| DragPreview { code, title })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(Some(id), window, cx);
            }))
            // Click and drag only react to the left button, so a right click
            // neither selects the card nor starts a drag.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.card_menu = Some(CardMenu {
                        ticket_id: id,
                        position: event.position,
                    });
                    this.card_menu_focus.focus(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(head)
            .child(
                div()
                    .mt(px(4.0))
                    .min_w(px(0.0))
                    .text_size(px(12.8))
                    .text_color(rgb(th::TEXT_STRONG))
                    .child(ticket.title.clone()),
            )
            .child(meta);

        let done = ticket.status == Status::Done;
        // Settle animation: a card that changed column mounts with a new ID and
        // slides/fades into place. The card being dragged stays dimmed while
        // its floating copy follows the pointer.
        card.with_animation(
            SharedString::from(format!("card-{id}-{}", ticket.status as usize)),
            Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
            move |element, delta| {
                let fade = if source_dimmed {
                    0.3
                } else {
                    0.35 + 0.65 * delta
                };
                let opacity = if done { fade * 0.72 } else { fade };
                element.opacity(opacity).mt(px((1.0 - delta) * 8.0))
            },
        )
    }

    /// Move and delete are refused while an agent works on the ticket or its
    /// deletion is already in flight; editing (opening the drawer) never is.
    pub(crate) fn card_actions_locked(&self, ticket: &Ticket) -> bool {
        ticket.status == Status::Running
            || self.flow.active.contains(&ticket.id)
            || self.deleting_tickets.contains(&ticket.id)
    }

    pub(crate) fn close_card_menu(&mut self, cx: &mut Context<Self>) {
        if self.card_menu.take().is_some() {
            cx.notify();
        }
    }

    /// The open card menu, anchored at the pointer and kept inside the
    /// window. Mounted by the root `render` so it paints above the drawer.
    pub fn card_menu_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let _ = window;
        let menu = self.card_menu?;
        // The ticket vanished (deleted, project switched): drop the menu.
        let Some(ticket) = self.ticket(menu.ticket_id).cloned() else {
            self.card_menu = None;
            return None;
        };
        let language = self.language();
        let id = ticket.id;
        let locked = self.card_actions_locked(&ticket);

        let mut list = div()
            .id("card-menu")
            .track_focus(&self.card_menu_focus)
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .p(px(4.0))
            .rounded(px(th::RADIUS_MD))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(th::BORDER))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_card_menu(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_card_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.card_menu_item(
                "card-menu-edit",
                Some(IconName::PenLine),
                t(language, "board.menu_edit", &[]),
                th::TEXT,
                false,
                Box::new(move |this, window, cx| this.select(Some(id), window, cx)),
                cx,
            ))
            .child(
                div()
                    .px(px(8.0))
                    .pt(px(6.0))
                    .pb(px(2.0))
                    .text_size(px(10.5))
                    .text_color(rgb(th::FAINT))
                    .child(t(language, "board.menu_move_to", &[])),
            );
        for status in transition_targets(ticket.status) {
            list = list.child(self.card_menu_item(
                SharedString::from(format!("card-menu-move-{}", status.as_str())),
                Some(IconName::ArrowRight),
                status_label(language, status.as_str()),
                th::TEXT,
                locked,
                Box::new(move |this, _, cx| this.move_ticket(id, status, cx)),
                cx,
            ));
        }
        list = list
            .child(div().my(px(4.0)).h(px(1.0)).bg(rgb(th::BORDER)))
            .child(self.card_menu_item(
                "card-menu-delete",
                Some(IconName::Trash),
                t(language, "board.menu_delete", &[]),
                th::DANGER_TEXT,
                locked,
                Box::new(move |this, _, cx| this.open_modal(Modal::ConfirmDelete(id), cx)),
                cx,
            ));

        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// One row of the card menu. A disabled row is greyed out and inert;
    /// an enabled one closes the menu before running `action`.
    #[allow(clippy::too_many_arguments)]
    fn card_menu_item(
        &self,
        element_id: impl Into<SharedString>,
        icon: Option<IconName>,
        label: String,
        color: u32,
        disabled: bool,
        action: CardMenuAction,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut row = div()
            .id(ElementId::Name(element_id.into()))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .text_size(px(12.5))
            .text_color(rgb(color))
            .child(
                div()
                    .flex()
                    .w(px(14.0))
                    .justify_center()
                    .children(icon.map(|icon| Icon::new(icon).size(px(13.0)))),
            )
            .child(label);
        if disabled {
            row = row.opacity(0.4).cursor_not_allowed();
        } else {
            row = row
                .cursor_pointer()
                .hover(|style| style.bg(rgb(th::SURFACE_2)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.card_menu = None;
                    action(this, window, cx);
                    cx.notify();
                }));
        }
        row
    }

    /// Manual tickets always start in the Backlog.
    pub fn open_new_ticket(&mut self, cx: &mut Context<Self>) {
        self.open_modal(crate::app::Modal::NewTicket, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::transition_targets;
    use cascade_core::models::Status;

    #[test]
    fn transition_targets_skip_current_and_running() {
        let targets = transition_targets(Status::Backlog);
        assert!(!targets.contains(&Status::Backlog));
        assert!(!targets.contains(&Status::Running));
        assert_eq!(
            targets,
            vec![Status::Architecture, Status::Review, Status::Done]
        );
    }

    #[test]
    fn transition_targets_from_done_keep_board_order() {
        assert_eq!(
            transition_targets(Status::Done),
            vec![Status::Backlog, Status::Architecture, Status::Review]
        );
    }

    #[test]
    fn transition_targets_never_offer_running() {
        for status in Status::ALL {
            let targets = transition_targets(status);
            assert!(!targets.contains(&Status::Running));
            assert!(!targets.contains(&status));
        }
    }
}
