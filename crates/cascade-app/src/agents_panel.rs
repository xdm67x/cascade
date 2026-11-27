//! « Agents » panel: progress of the orchestrator, of the four harnesses and
//! of every run in flight.
//!
//! `render` only reads `Cascade::agents`, a plain [`AgentBoard`] refreshed off
//! the UI thread by the poller (see `Cascade::refresh_agents`). Nothing here
//! touches SQLite, the filesystem or the orchestrator. The layout decisions
//! (duration, percentage, file list split, orchestrator state) are pure
//! functions covered by the tests below.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;

use cascade_core::agent_status::{
    AgentProgress, HarnessSlot, OrchestratorProgress, OrchestratorTask,
};
use cascade_core::i18n::{t, Language};
use cascade_core::theme as th;

use crate::app::Cascade;
use crate::drawer::truncate_chars;
use crate::widgets::*;

/// Width of the panel, in pixels.
const PANEL_WIDTH: f32 = 420.0;
/// Changed files listed on a card before collapsing into « +N ».
pub const MAX_FILES_SHOWN: usize = 8;
/// Characters of the last message kept on a card (two lines).
const LAST_MESSAGE_CHARS: usize = 180;
/// Characters of a ticket title kept in the orchestrator task list.
const TASK_TITLE_CHARS: usize = 44;

// --------------------------------------------------------------------------- //
// Pure formatting
// --------------------------------------------------------------------------- //

/// Minutes and seconds of a duration, each zero-padded to two digits
/// (`83 s` → `("01", "23")`). Minutes keep growing past 99 instead of wrapping.
pub fn elapsed_parts(elapsed: Duration) -> (String, String) {
    let total = elapsed.as_secs();
    (format!("{:02}", total / 60), format!("{:02}", total % 60))
}

/// `mm:ss` rendering of a duration.
#[allow(dead_code)] // used by the tests; the view goes through `agents.elapsed`
pub fn format_elapsed(elapsed: Duration) -> String {
    let (minutes, seconds) = elapsed_parts(elapsed);
    format!("{minutes}:{seconds}")
}

/// Whole percentage (`0..=100`) of a `done_ratio()`; non-finite input is `0`.
pub fn percent(ratio: f32) -> u32 {
    if !ratio.is_finite() {
        return 0;
    }
    (ratio.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// First [`MAX_FILES_SHOWN`] files and the number of hidden ones.
pub fn split_files(files: &[String]) -> (&[String], usize) {
    let shown = files.len().min(MAX_FILES_SHOWN);
    (&files[..shown], files.len() - shown)
}

/// Suffix of the `agents.orchestrator.*` key describing the flow.
pub fn orchestrator_state_key(progress: &OrchestratorProgress) -> &'static str {
    if progress.planning {
        "planning"
    } else if progress.running || progress.stopping {
        "running"
    } else {
        "idle"
    }
}

fn orchestrator_state_color(progress: &OrchestratorProgress) -> u32 {
    match orchestrator_state_key(progress) {
        "planning" => th::VIOLET,
        "running" => th::SUCCESS,
        _ => th::FAINT,
    }
}

// --------------------------------------------------------------------------- //
// View
// --------------------------------------------------------------------------- //

impl Cascade {
    /// The right-hand panel, or `None` when it is closed (a closed panel is not
    /// in the element tree, so it can never swallow a click).
    pub fn agents_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.agents_panel_open {
            return None;
        }
        let language = self.language();
        let board = self.agents.clone();

        let head = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(18.0))
            .py(px(14.0))
            .border_b_1()
            .border_color(rgb(th::BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(strong(self.tr("agents.title"), 15.0, th::TEXT))
                    .child(body(self.tr("agents.subtitle"), 11.0, th::FAINT)),
            )
            .child(
                icon_button("agents-close", IconName::X, th::MUTED, cx)
                    .tooltip(self.tr("agents.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_agents_panel(cx))),
            );

        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .p(px(16.0))
            .child(orchestrator_section(&board.orchestrator, language));

        if !board.harnesses.is_empty() {
            let mut rows = div().flex().flex_col().gap(px(6.0));
            for slot in &board.harnesses {
                rows = rows.child(harness_row(slot, language));
            }
            content = content.child(rows);
        }

        if board.agents.is_empty() {
            content = content.child(body(self.tr("agents.empty"), 12.0, th::MUTED));
        } else {
            let mut cards = div().flex().flex_col().gap(px(10.0));
            for agent in &board.agents {
                cards = cards.child(self.agent_card(agent, language, cx));
            }
            content = content.child(cards);
        }

        Some(
            div()
                .id("agents-panel")
                .absolute()
                .top_0()
                .right_0()
                .flex()
                .flex_col()
                .w(px(PANEL_WIDTH))
                .flex_shrink_0()
                .h_full()
                .bg(rgb(th::BG))
                .border_l_1()
                .border_color(rgb(th::BORDER_STRONG))
                .shadow_2xl()
                .occlude()
                .child(head)
                .child(
                    div()
                        .id("agents-panel-body")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn agent_card(
        &self,
        agent: &AgentProgress,
        language: Language,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ticket_id = agent.ticket_id;
        let (minutes, seconds) = elapsed_parts(agent.elapsed);

        let mut meta = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.0))
            .child(agent_state_chip(agent.state, language))
            .child(body(t(language, agent.phase_key(), &[]), 11.0, th::MUTED))
            .child(body(
                t(
                    language,
                    "agents.step",
                    &[("count", &agent.step.to_string())],
                ),
                11.0,
                th::FAINT,
            ))
            .child(mono(
                t(
                    language,
                    "agents.elapsed",
                    &[("minutes", &minutes), ("seconds", &seconds)],
                ),
                11.0,
                th::FAINT,
            ));
        if let Some(harness) = agent.harness {
            meta = meta.child(body(harness.label(), 11.0, th::FAINT));
        }

        let last = if agent.last_message.trim().is_empty() {
            body(t(language, "agents.no_step", &[]), 11.0, th::FAINT)
        } else {
            body(
                truncate_chars(agent.last_message.trim(), LAST_MESSAGE_CHARS),
                11.5,
                th::TEXT_SOFT,
            )
        };

        let (shown, hidden) = split_files(&agent.changed_files);
        let mut files = div().flex().flex_col().gap(px(2.0)).child(section_label(
            if agent.changed_files.is_empty() {
                t(language, "agents.no_files", &[])
            } else {
                t(
                    language,
                    "agents.files",
                    &[("count", &agent.changed_files.len().to_string())],
                )
            },
        ));
        for path in shown {
            files = files.child(div().truncate().child(mono(path.clone(), 10.5, th::MUTED)));
        }
        if hidden > 0 {
            files = files.child(body(
                t(
                    language,
                    "agents.more_files",
                    &[("count", &hidden.to_string())],
                ),
                10.5,
                th::FAINT,
            ));
        }

        div()
            .id(("agent-card", ticket_id as u64))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(th::RADIUS_MD))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(agent_state_color(agent.state)).opacity(0.3))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(th::SURFACE_2)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(Some(ticket_id), window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(mono(agent.ticket_code.clone(), 11.5, th::ACCENT_SOFT))
                    .child(div().flex_1().min_w(px(0.0)).truncate().child(strong(
                        agent.title.clone(),
                        12.5,
                        th::TEXT,
                    ))),
            )
            .child(meta)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(section_label(t(language, "agents.last_step", &[])))
                    .child(last),
            )
            .child(files)
    }
}

fn orchestrator_section(progress: &OrchestratorProgress, language: Language) -> Div {
    let state = orchestrator_state_key(progress);
    let color = orchestrator_state_color(progress);
    let done = progress.stats.done;
    let total = progress.stats.total();
    let pct = percent(progress.done_ratio());

    let mut head = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(dot(color, 8.0))
        .child(strong(
            t(language, "agents.orchestrator", &[]),
            12.5,
            th::TEXT,
        ))
        .child(body(
            t(language, &format!("agents.orchestrator.{state}"), &[]),
            11.5,
            color,
        ));
    if !progress.project_key.is_empty() {
        head =
            head.child(div().flex_1())
                .child(mono(progress.project_key.clone(), 11.0, th::FAINT));
    }

    let bar = div()
        .w_full()
        .h(px(5.0))
        .rounded_full()
        .bg(rgb(th::SURFACE_3))
        .child(
            div()
                .h_full()
                .w(relative(pct as f32 / 100.0))
                .rounded_full()
                .bg(rgb(th::SUCCESS)),
        );

    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(th::RADIUS_MD))
        .bg(rgb(th::SURFACE))
        .border_1()
        .border_color(rgb(th::BORDER))
        .child(head);
    if !progress.message.trim().is_empty() {
        section = section.child(body(progress.message.clone(), 11.5, th::MUTED));
    }
    section = section.child(bar).child(body(
        t(
            language,
            "agents.progress",
            &[
                ("done", &done.to_string()),
                ("total", &total.to_string()),
                ("percent", &pct.to_string()),
            ],
        ),
        11.0,
        th::FAINT,
    ));
    for task in &progress.tasks {
        section = section.child(task_row(task, language));
    }
    section
}

fn task_row(task: &OrchestratorTask, language: Language) -> Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(mono(task.code.clone(), 10.5, th::ACCENT_SOFT))
        .child(div().flex_1().min_w(px(0.0)).truncate().child(body(
            truncate_chars(&task.title, TASK_TITLE_CHARS),
            11.5,
            th::TEXT_SOFT,
        )))
        .child(status_chip(task.status, language))
        .child(role_chip(task.role));
    if task.changed_files > 0 {
        row = row.child(body(format!("{}", task.changed_files), 10.5, th::FAINT));
    }
    if task.blocked {
        row = row.child(
            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(
                    Icon::new(IconName::Lock)
                        .size(px(10.0))
                        .text_color(rgb(th::WARNING_TEXT)),
                )
                .child(body(
                    t(language, "agents.task.blocked", &[]),
                    10.0,
                    th::WARNING_TEXT,
                )),
        );
    }
    row
}

fn harness_row(slot: &HarnessSlot, language: Language) -> Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(th::RADIUS_MD))
        .bg(rgb(th::SURFACE))
        .border_1()
        .border_color(rgb(th::BORDER))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(strong(slot.harness.label(), 12.0, th::TEXT)),
        );
    row = row.child(if slot.installed {
        chip(
            t(language, "agents.harness.installed", &[]),
            th::SUCCESS_TEXT,
            th::SUCCESS,
        )
    } else {
        chip(
            t(language, "agents.harness.missing", &[]),
            th::MUTED,
            th::FAINT,
        )
    });
    if slot.selected {
        row = row.child(chip(
            t(language, "agents.harness.selected", &[]),
            th::ACCENT_SOFT,
            th::ACCENT,
        ));
    }
    row.child(body(
        if slot.busy() {
            t(
                language,
                "agents.harness.active",
                &[("count", &slot.active.len().to_string())],
            )
        } else {
            t(language, "agents.harness.idle", &[])
        },
        11.0,
        if slot.busy() {
            th::SUCCESS_TEXT
        } else {
            th::FAINT
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        elapsed_parts, format_elapsed, orchestrator_state_key, percent, split_files,
        MAX_FILES_SHOWN,
    };
    use cascade_core::agent_status::OrchestratorProgress;
    use cascade_core::models::Stats;
    use std::time::Duration;

    #[test]
    fn elapsed_is_zero_padded_mm_ss() {
        assert_eq!(format_elapsed(Duration::ZERO), "00:00");
        assert_eq!(format_elapsed(Duration::from_secs(5)), "00:05");
        assert_eq!(format_elapsed(Duration::from_millis(83_900)), "01:23");
        assert_eq!(format_elapsed(Duration::from_secs(600)), "10:00");
        // Minutes do not wrap at 99.
        assert_eq!(
            elapsed_parts(Duration::from_secs(100 * 60 + 7)),
            ("100".to_string(), "07".to_string())
        );
    }

    #[test]
    fn percent_rounds_and_clamps() {
        assert_eq!(percent(0.0), 0);
        assert_eq!(percent(1.0), 100);
        assert_eq!(percent(1.0 / 3.0), 33);
        assert_eq!(percent(2.0 / 3.0), 67);
        assert_eq!(percent(7.0), 100);
        assert_eq!(percent(-1.0), 0);
        assert_eq!(percent(f32::NAN), 0);
    }

    #[test]
    fn percent_comes_from_done_ratio() {
        let mut progress = OrchestratorProgress::default();
        assert_eq!(percent(progress.done_ratio()), 0);
        progress.stats = Stats {
            backlog: 1,
            architecture: 0,
            running: 0,
            review: 0,
            done: 3,
        };
        assert_eq!(percent(progress.done_ratio()), 75);
    }

    #[test]
    fn files_are_cut_after_eight() {
        let files: Vec<String> = (0..11).map(|n| format!("f{n}.rs")).collect();
        let (shown, hidden) = split_files(&files);
        assert_eq!(shown.len(), MAX_FILES_SHOWN);
        assert_eq!(shown[0], "f0.rs");
        assert_eq!(hidden, 3);

        let (shown, hidden) = split_files(&files[..8]);
        assert_eq!((shown.len(), hidden), (8, 0));
        let (shown, hidden) = split_files(&files[..2]);
        assert_eq!((shown.len(), hidden), (2, 0));
        let (shown, hidden) = split_files(&[]);
        assert_eq!((shown.len(), hidden), (0, 0));
    }

    #[test]
    fn orchestrator_state_prefers_planning() {
        let mut progress = OrchestratorProgress::default();
        assert_eq!(orchestrator_state_key(&progress), "idle");
        progress.running = true;
        assert_eq!(orchestrator_state_key(&progress), "running");
        progress.planning = true;
        assert_eq!(orchestrator_state_key(&progress), "planning");
        progress.planning = false;
        progress.running = false;
        progress.stopping = true;
        assert_eq!(orchestrator_state_key(&progress), "running");
    }
}
