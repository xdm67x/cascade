//! Right drawer: spec editing & links, live agent console, result & files.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::i18n::{status_label, t};
use cascade_core::models::{LogLevel, PrState, ReviewVerdict, Status, Ticket};
use cascade_core::theme as th;

use crate::app::{Cascade, DrawerTab};
use crate::markdown_editor::markdown_editor;
use crate::widgets::*;

fn fmt_date(value: Option<chrono::DateTime<chrono::Utc>>) -> String {
    match value {
        Some(value) => value
            .with_timezone(&chrono::Local)
            .format("%d/%m %H:%M")
            .to_string(),
        None => "—".to_string(),
    }
}

pub fn log_color(level: LogLevel) -> u32 {
    match level {
        LogLevel::Info => 0x8B93A7,
        LogLevel::Thinking => 0xA5B4FC,
        LogLevel::Step => 0xFBBF24,
        LogLevel::Tool => 0x7DD3FC,
        LogLevel::Success => 0x34D399,
        LogLevel::Error => 0xF87171,
        LogLevel::Warn => 0xFCD34D,
    }
}

pub fn log_prefix(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Error => "✕ ",
        LogLevel::Success => "✓ ",
        LogLevel::Warn => "! ",
        LogLevel::Tool => "  ",
        LogLevel::Step => "",
        LogLevel::Thinking => "· ",
        LogLevel::Info => "· ",
    }
}

impl Cascade {
    pub fn drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let Some(ticket) = self.selected_ticket().cloned() else {
            return div().into_any_element();
        };
        let language = self.language();
        let tab = self.tab;

        let mut actions = div().flex().items_center().gap(px(2.0));
        if matches!(ticket.status, Status::Backlog | Status::Architecture) {
            let id = ticket.id;
            actions = actions.child(
                icon_button("drawer-run", IconName::Play, th::ACCENT_SOFT, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.run_ticket(id, cx))),
            );
        }
        let id = ticket.id;
        // A running agent owns the worktree, and a deletion in flight must not
        // be started twice: the trash is disabled and says why.
        let agent_active = self.flow.active.contains(&id);
        let deleting = self.deleting_tickets.contains(&id);
        let delete_tooltip = if agent_active {
            self.tr("state.ticket_locked")
        } else if deleting {
            self.tr("drawer.deleting_tooltip")
        } else {
            self.tr("drawer.delete_tooltip")
        };
        actions = actions
            .child(
                icon_button("drawer-delete", IconName::Trash, th::FAINT, cx)
                    .disabled(agent_active || deleting)
                    .tooltip(delete_tooltip)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.flow.active.contains(&id) {
                            let message = this.tr("state.ticket_locked");
                            this.toast(message, crate::app::ToastKind::Warning, cx);
                        } else {
                            this.open_modal(crate::app::Modal::ConfirmDelete(id), cx);
                        }
                    })),
            )
            .child(
                icon_button("drawer-close", IconName::X, th::MUTED, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.select(None, window, cx))),
            );

        let mut meta = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .mt(px(7.0))
            .child(role_chip(ticket.agent_role))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(th::FAINT))
                    .child(t(
                        language,
                        "drawer.created",
                        &[("date", &fmt_date(Some(ticket.created_at)))],
                    )),
            );
        if !ticket.parents.is_empty() {
            meta = meta.child(chip(
                t(
                    language,
                    "drawer.dependencies",
                    &[("count", &ticket.parents.len().to_string())],
                ),
                th::MUTED,
                th::SURFACE_3,
            ));
        }
        if !ticket.children.is_empty() {
            meta = meta.child(chip(
                t(
                    language,
                    "drawer.downstream",
                    &[("count", &ticket.children.len().to_string())],
                ),
                th::MUTED,
                th::SURFACE_3,
            ));
        }
        if ticket.status == Status::Running {
            meta = meta.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(dot(th::WARNING, 6.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(th::WARNING))
                            .child(self.tr("drawer.agent_active")),
                    ),
            );
        }

        let head = div()
            .flex()
            .flex_col()
            .px(px(20.0))
            .pt(px(16.0))
            .pb(px(14.0))
            .border_b_1()
            .border_color(rgb(th::BORDER))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(rgb(th::SURFACE))
                            .border_1()
                            .border_color(rgb(th::BORDER))
                            .child(mono(ticket.code.clone(), 11.5, th::FAINT)),
                    )
                    .child(status_chip(ticket.status, language))
                    .child(div().flex_1())
                    .child(actions),
            )
            .child(
                div()
                    .mt(px(8.0))
                    .text_size(px(15.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(th::TEXT))
                    .child(ticket.title.clone()),
            )
            .child(meta);

        let tabs = self.tab_bar(cx);
        let body: AnyElement = match tab {
            DrawerTab::Spec => self.spec_panel(&ticket, cx),
            DrawerTab::Console => self.console_panel(&ticket, cx),
            DrawerTab::Result => self.result_panel(&ticket, cx),
        };

        div()
            .id("drawer")
            .absolute()
            .top_0()
            .right_0()
            .flex()
            .flex_col()
            .w(px(th::DRAWER_WIDTH))
            .flex_shrink_0()
            .h_full()
            .bg(rgb(th::BG))
            .border_l_1()
            .border_color(rgb(th::BORDER_STRONG))
            .shadow_2xl()
            .occlude()
            .child(head)
            .child(tabs)
            .child(
                div()
                    .id("drawer-body")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn tab_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.tab;
        let tabs = [
            (
                DrawerTab::Spec,
                IconName::FileText,
                self.tr("drawer.tab_spec"),
            ),
            (
                DrawerTab::Console,
                IconName::Terminal,
                self.tr("drawer.tab_console"),
            ),
            (
                DrawerTab::Result,
                IconName::CheckCheck,
                self.tr("drawer.tab_result"),
            ),
        ];
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .border_b_1()
            .border_color(rgb(th::BORDER))
            .flex_shrink_0()
            .bg(rgb(th::BG));
        for (tab, icon, label) in tabs {
            let active = tab == current;
            let color = if active { th::TEXT } else { th::MUTED };
            let mut item = div()
                .id(SharedString::from(format!("tab-{}", tab as usize)))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(12.0))
                .h(px(46.0))
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(rgb(color))
                .child(Icon::new(icon).size(px(16.0)).text_color(rgb(color)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    if tab == DrawerTab::Console {
                        this.scroll_console.scroll_to_bottom();
                    }
                    cx.notify();
                }));
            if active {
                item = item.border_b_2().border_color(rgb(th::ACCENT));
            }
            row = row.child(item);
        }
        row
    }

    // ------------------------------------------------------------------ //
    // Spec tab
    // ------------------------------------------------------------------ //

    fn spec_panel(&mut self, ticket: &Ticket, cx: &mut Context<Self>) -> AnyElement {
        let language = self.language();
        let ticket = ticket.clone();
        let candidates: Vec<(i64, String, bool)> = self
            .tickets
            .iter()
            .filter(|other| other.id != ticket.id)
            .map(|other| {
                (
                    other.id,
                    format!("{} · {}", other.code, truncate_chars(&other.title, 48)),
                    ticket.parents.iter().any(|parent| parent.id == other.id),
                )
            })
            .collect();
        let selected_id = ticket.id;
        let view = cx.entity().downgrade();
        let deps_label = self.deps_label(&ticket);
        let deps_button = select_field(
            "deps-select",
            &self.tr("drawer.deps_label"),
            &deps_label,
            cx,
        )
        .w_full()
        .dropdown_menu(move |menu, _, _cx| {
            let mut menu = menu.min_w(px(420.0)).max_h(px(360.0)).scrollable(true);
            for (id, label, checked) in candidates.iter() {
                let id = *id;
                let checked = *checked;
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(label.clone()).checked(checked).on_click(
                    move |_, _window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| {
                            this.toggle_dependency(selected_id, id, checked, cx);
                        });
                    },
                ));
            }
            menu
        });

        // The agent type is derived from the column: read-only, never a choice.
        let role_note = t(
            language,
            "drawer.role_auto",
            &[("status", &status_label(language, ticket.status.as_str()))],
        );

        let blocked_note = if ticket.blocked() {
            let codes = ticket
                .pending_parents()
                .map(|parent| parent.code.clone())
                .collect::<Vec<_>>()
                .join(", ");
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Icon::new(IconName::Lock)
                            .size(px(12.0))
                            .text_color(rgb(th::DANGER)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::DANGER_TEXT))
                            .child(t(language, "drawer.blocked_by", &[("codes", &codes)])),
                    ),
            )
        } else {
            None
        };

        // Persistent until the selection changes: the toast is gone after a few
        // seconds, the ticket and its worktree are still there.
        let delete_error_note = self
            .delete_error
            .as_ref()
            .filter(|(failed_id, _)| *failed_id == ticket.id)
            .map(|(_, message)| {
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .child(
                        div().pt(px(1.0)).child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(12.0))
                                .text_color(rgb(th::DANGER)),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(th::DANGER_TEXT))
                                    .child(self.tr("drawer.delete_failed")),
                            )
                            .child(
                                div()
                                    .text_size(px(10.8))
                                    .text_color(rgb(th::DANGER_TEXT))
                                    .child(message.clone()),
                            ),
                    )
            });

        let spec_refresh_note = if self.spec_refresh_pending {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(12.0))
                            .text_color(rgb(th::WARNING)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::WARNING_TEXT))
                            .child(self.tr("drawer.spec_refresh_hint")),
                    ),
            )
        } else {
            None
        };

        let title_input = self.drawer_title.clone();
        let intent_input = self.drawer_intent.clone();
        let editor = self.drawer_editor.clone();

        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(20.0))
            .pt(px(16.0))
            .pb(px(28.0))
            .child(section_label(self.tr("drawer.title")))
            .child(Input::new(&title_input))
            .child(section_label(self.tr("drawer.intent")))
            .child(Textarea::new(&intent_input).h(px(64.0)))
            .child(section_label(self.tr("drawer.spec")));

        // Editor, notes and actions form one block: the editor sizes itself
        // (toolbar + surface), so no fixed-height wrapper can clip it or let it
        // spill over the buttons. Every child is separated by the same 8 px.
        let mut spec_block = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w_full()
            .min_w(px(0.0))
            .child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .child(markdown_editor(&editor, language)),
            );
        if let Some(note) = spec_refresh_note {
            spec_block = spec_block.child(note);
        }
        if let Some(note) = delete_error_note {
            spec_block = spec_block.child(note);
        }

        // Unsaved changes promote « Enregistrer » to the primary style.
        let spec_dirty = self.drawer_editor.read(cx).is_dirty(cx);
        let save_button = if spec_dirty {
            primary_button(
                "save-spec",
                self.tr("common.save"),
                Some(IconName::Save),
                cx,
            )
        } else {
            ghost_button(
                "save-spec",
                self.tr("common.save"),
                Some(IconName::Save),
                cx,
            )
        };

        spec_block = spec_block.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .w_full()
                .min_w(px(0.0))
                .pt(px(2.0))
                .child(
                    ghost_button(
                        "reload-form",
                        self.tr("drawer.reload_form"),
                        Some(IconName::RefreshCw),
                        cx,
                    )
                    .tooltip(self.tr("drawer.reload_tooltip"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.reload_drawer_form(window, cx)),
                    ),
                )
                .child(save_button.on_click(cx.listener(|this, _, _, cx| {
                    this.save_ticket(cx);
                }))),
        );

        panel = panel.child(spec_block);

        panel = panel.child(divider());
        panel = panel.child(section_label(self.tr("drawer.deps_label")));
        panel = panel.child(deps_button);
        if let Some(note) = blocked_note {
            panel = panel.child(note);
        }
        panel = panel.child(
            div()
                .text_size(px(10.8))
                .text_color(rgb(th::FAINT))
                .child(self.tr("drawer.dep_hint")),
        );
        panel = panel.child(divider());
        panel = panel.child(section_label(self.tr("drawer.role")));
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(role_chip(ticket.agent_role))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(th::FAINT))
                        .child(role_note),
                ),
        );
        panel = panel.child(
            primary_button(
                "validate",
                self.tr("drawer.validate"),
                Some(IconName::CheckCheck),
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.validate_ticket(cx))),
        );
        panel.into_any_element()
    }

    fn deps_label(&self, ticket: &Ticket) -> String {
        if ticket.parents.is_empty() {
            return self.tr("drawer.no_deps");
        }
        ticket
            .parents
            .iter()
            .map(|parent| parent.code.clone())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn toggle_dependency(
        &mut self,
        ticket_id: i64,
        parent_id: i64,
        was_selected: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.ticket(ticket_id) else {
            return;
        };
        let mut parents: Vec<i64> = ticket.parents.iter().map(|parent| parent.id).collect();
        if was_selected {
            parents.retain(|id| *id != parent_id);
        } else {
            parents.push(parent_id);
        }
        self.selected = Some(ticket_id);
        self.set_dependencies(parents, cx);
        cx.notify();
    }

    // ------------------------------------------------------------------ //
    // Console tab
    // ------------------------------------------------------------------ //

    fn console_panel(&mut self, ticket: &Ticket, cx: &mut Context<Self>) -> AnyElement {
        let _ = ticket;
        let entries: Vec<(LogLevel, String)> = self
            .logs
            .iter()
            .map(|entry| (entry.level, entry.message.clone()))
            .collect();
        let mut lines = div()
            .id("console-lines")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(1.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll_console)
            .children(entries.into_iter().map(|(level, message)| {
                div()
                    .flex()
                    .gap(px(4.0))
                    .text_size(px(11.6))
                    .text_color(rgb(log_color(level)))
                    .child(div().flex_shrink_0().child(mono(
                        log_prefix(level),
                        11.6,
                        log_color(level),
                    )))
                    .child(
                        div()
                            .text_size(px(11.6))
                            .text_color(rgb(log_color(level)))
                            .child(message),
                    )
            }));
        if self.logs.is_empty() {
            lines = lines.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("drawer.console_empty")),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(16.0))
            .flex_1()
            .min_h(px(340.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(section_label(self.tr("drawer.console_title")))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(th::FAINT))
                            .child(self.tr("drawer.autoscroll")),
                    )
                    .child(
                        icon_button("clear-console", IconName::Trash, th::FAINT, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.clear_logs(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(280.0))
                    .p(px(11.0))
                    .rounded(px(9.0))
                    .bg(rgb(th::CONSOLE_BG))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .child(lines),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------------ //
    // Result tab
    // ------------------------------------------------------------------ //

    fn result_panel(&mut self, ticket: &Ticket, cx: &mut Context<Self>) -> AnyElement {
        let language = self.language();
        let ticket = ticket.clone();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .px(px(20.0))
            .pt(px(16.0))
            .pb(px(28.0))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(0.0)).child(stat_chip(
                        status_label(language, ticket.status.as_str()),
                        self.tr("drawer.stat_status"),
                        ticket.status.color(),
                    )))
                    .child(div().flex_1().min_w(px(0.0)).child(stat_chip(
                        ticket.changed_files.len().to_string(),
                        self.tr("drawer.stat_files"),
                        th::TEXT,
                    )))
                    .child(div().flex_1().min_w(px(0.0)).child(stat_chip(
                        truncate_chars(&fmt_date(ticket.started_at), 12),
                        self.tr("drawer.stat_start"),
                        th::MUTED,
                    )))
                    .child(div().flex_1().min_w(px(0.0)).child(stat_chip(
                        truncate_chars(&fmt_date(ticket.finished_at), 12),
                        self.tr("drawer.stat_end"),
                        th::MUTED,
                    ))),
            );

        if !ticket.worktree_branch.is_empty() || !ticket.worktree_path.is_empty() {
            panel = panel.child(section_label(self.tr("drawer.worktree")));
            let mut row = div().flex().items_center().gap(px(6.0)).flex_wrap();
            if !ticket.worktree_branch.is_empty() {
                row = row.child(chip(
                    ticket.worktree_branch.clone(),
                    th::ACCENT_SOFT,
                    th::ACCENT,
                ));
            }
            if let Some(project) = self.project() {
                row = row.child(chip(project.key.clone(), th::MUTED, th::SURFACE_3));
            }
            panel = panel.child(row);
            if !ticket.worktree_path.is_empty() {
                panel = panel.child(
                    div()
                        .font_family(th::FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(rgb(th::FAINT))
                        .child(ticket.worktree_path.clone()),
                );
            }
        }

        if ticket.pr_state != PrState::None || ticket.review_verdict != ReviewVerdict::None {
            panel = panel.child(section_label(self.tr("drawer.pull_request")));
            let mut row = div().flex().items_center().gap(px(6.0)).flex_wrap();
            let (state_key, state_color) = match ticket.pr_state {
                PrState::Open if ticket.pr_url.trim().is_empty() => ("pr.local", th::WARNING_TEXT),
                PrState::Open => ("pr.open", th::ACCENT_SOFT),
                PrState::Merged => ("pr.merged", th::SUCCESS_TEXT),
                PrState::Closed => ("pr.closed", th::DANGER_TEXT),
                PrState::None => ("pr.none", th::MUTED),
            };
            row = row.child(chip(self.tr(state_key), state_color, th::SURFACE_3));
            if ticket.review_verdict != ReviewVerdict::None {
                let (verdict_key, verdict_color) = match ticket.review_verdict {
                    ReviewVerdict::Approved => ("review.approved", th::SUCCESS_TEXT),
                    ReviewVerdict::ChangesRequested => {
                        ("review.changes_requested", th::WARNING_TEXT)
                    }
                    ReviewVerdict::None => ("pr.none", th::MUTED),
                };
                row = row.child(chip(self.tr(verdict_key), verdict_color, th::SURFACE_3));
            }
            panel = panel.child(row);
            if !ticket.pr_url.trim().is_empty() {
                panel = panel.child(
                    div()
                        .font_family(th::FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(rgb(th::ACCENT_SOFT))
                        .child(ticket.pr_url.clone()),
                );
            }
            if !ticket.review_notes.trim().is_empty() {
                panel = panel.child(section_label(self.tr("drawer.review_notes")));
                panel = panel.child(
                    div()
                        .p(px(12.0))
                        .rounded(px(9.0))
                        .bg(rgb(th::SURFACE))
                        .border_1()
                        .border_color(rgb(th::BORDER))
                        .text_size(px(12.0))
                        .text_color(rgb(th::TEXT_SOFT))
                        .child(ticket.review_notes.clone()),
                );
            }
        }

        if !ticket.summary.trim().is_empty() {
            panel = panel.child(section_label(self.tr("drawer.summary")));
            panel = panel.child(
                div()
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .bg(rgb(th::SURFACE))
                    .border_1()
                    .border_color(rgb(th::BORDER))
                    .text_size(px(12.4))
                    .text_color(rgb(th::TEXT_SOFT))
                    .child(ticket.summary.clone()),
            );
        } else {
            panel = panel.child(
                div()
                    .p(px(18.0))
                    .rounded(px(th::RADIUS_MD))
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(th::BORDER))
                    .text_size(px(11.5))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("drawer.no_result")),
            );
        }

        panel = panel.child(section_label(t(
            language,
            "drawer.changed_files",
            &[("count", &ticket.changed_files.len().to_string())],
        )));
        if ticket.changed_files.is_empty() {
            panel = panel.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("drawer.no_files")),
            );
        } else {
            for path in &ticket.changed_files {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(rgb(th::SURFACE))
                        .border_1()
                        .border_color(rgb(th::BORDER))
                        .font_family(th::FONT_MONO)
                        .text_size(px(11.5))
                        .text_color(rgb(th::TEXT_SOFT))
                        .child(
                            Icon::new(IconName::FileText)
                                .size(px(13.0))
                                .text_color(rgb(th::ACCENT_SOFT)),
                        )
                        .child(path.clone()),
                );
            }
        }

        if ticket.status == Status::Review {
            let id = ticket.id;
            let primary = if ticket.pr_state == PrState::Open {
                primary_button(
                    "merge-pr",
                    self.tr("drawer.merge_pr"),
                    Some(IconName::GitMerge),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.merge_pr(id, cx)))
            } else {
                primary_button(
                    "accept-work",
                    self.tr("drawer.validate_work"),
                    Some(IconName::CheckCheck),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.accept_work(cx)))
            };
            panel = panel.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(div().flex_1().child(primary))
                    .child(
                        ghost_button(
                            "reject-work",
                            self.tr("drawer.reject"),
                            Some(IconName::Undo2),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.reject_work(cx))),
                    ),
            );
        }

        panel.into_any_element()
    }
}

pub fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}
