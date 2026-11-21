//! Kanban board: six status columns, ticket cards and drag & drop.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::i18n::{status_label, t};
use cascade_core::models::{PrState, Status, Ticket};
use cascade_core::theme as th;

use crate::app::Cascade;
use crate::widgets::*;

/// Payload dragged between columns.
#[derive(Clone)]
pub struct TicketDrag {
    pub id: i64,
    pub title: String,
    pub code: String,
}

/// The floating preview rendered under the pointer during a drag.
struct DragPreview {
    code: String,
    title: String,
    position: Point<Pixels>,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(110.0))
            .pt(self.position.y - px(24.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .w(px(220.0))
                    .px(px(11.0))
                    .py(px(9.0))
                    .rounded(px(th::RADIUS_MD))
                    .bg(rgb(th::SURFACE_3))
                    .border_1()
                    .border_color(rgb(th::ACCENT).opacity(0.7))
                    .shadow_lg()
                    .child(mono(self.code.clone(), 10.5, th::FAINT))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(th::TEXT_STRONG))
                            .child(self.title.clone()),
                    ),
            )
    }
}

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
                IconName::Plus,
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
                this.open_modal(crate::app::Modal::NewTicket, cx);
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

        let body = if tickets.is_empty() {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .px(px(9.0))
                .py(px(9.0))
                .child(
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
                        .child(t(language, "board.drop_hint", &[])),
                )
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("col-body-{}", status as usize)))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(9.0))
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .children(
                    tickets
                        .iter()
                        .map(|ticket| self.card(ticket, cx))
                        .collect::<Vec<_>>(),
                )
                .child(self.add_card(status, cx))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(208.0))
            .max_w(px(380.0))
            .h_full()
            .min_h(px(0.0))
            .rounded(px(th::RADIUS_LG))
            .bg(rgb(th::SURFACE).opacity(0.55))
            .border_1()
            .border_color(rgb(th::BORDER))
            .on_drop(cx.listener(move |this, drag: &TicketDrag, _, cx| {
                this.move_ticket(drag.id, status, cx);
            }))
            .child(
                div()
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
                    .child(div().flex_1())
                    .child(
                        icon_button(("col-add", status as usize), IconName::Plus, th::FAINT, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_new_ticket_in(status, cx);
                            })),
                    ),
            )
            .child(body)
    }

    fn add_card(&mut self, status: Status, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(SharedString::from(format!("add-card-{}", status as usize)))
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
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_new_ticket_in(status, cx);
            }))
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
        let drag_title = ticket.title.clone();
        let drag_code = ticket.code.clone();

        let mut card = div()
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
            .on_drag(drag_payload, move |drag: &TicketDrag, position, _, cx| {
                let code = drag.code.clone();
                let title = drag.title.clone();
                let _ = (&drag_code, &drag_title);
                cx.new(|_| DragPreview {
                    code,
                    title,
                    position,
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(Some(id), window, cx);
            }))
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

        if ticket.status == Status::Done {
            card = card.opacity(0.72);
        }
        card
    }

    pub fn open_new_ticket_in(&mut self, status: Status, cx: &mut Context<Self>) {
        self.new_ticket.status = status;
        self.open_modal(crate::app::Modal::NewTicket, cx);
    }
}
