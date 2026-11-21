//! Pure description of what the agents and the orchestrator are doing.
//!
//! The UI needs to answer three questions on every frame: which harness is
//! running, what each agent is doing right now, and how far the orchestrator
//! got through the board. Answering them from the live stores (SQLite, the
//! filesystem, the running processes) would make rendering depend on I/O and
//! make the layout impossible to unit test.
//!
//! This module is therefore the shared vocabulary of that snapshot: a handful
//! of plain values plus pure aggregation functions. Nothing here opens a
//! database, touches a file or spawns a process; the caller gathers the raw
//! facts ([`AppConfig`], [`FlowState`], [`Stats`], ticket ids per harness) and
//! hands them over.
//!
//! Two invariants keep the UI cheap:
//!
//! * every type is `Clone + Debug + Default + PartialEq`, so a view can keep
//!   the previous snapshot and repaint only when the new one differs;
//! * the aggregates are total: they never panic and never return `NaN`
//!   (`done_ratio` is clamped to `[0.0, 1.0]`) and the slot list always has the
//!   same four rows in the same order (`HARNESS_SLOTS`), so a redraw never
//!   shifts the columns.

use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::config::{AppConfig, Harness};
use crate::models::{FlowState, LogLevel, PrState, Role, Stats, Status};

// --------------------------------------------------------------------------- //
// Fixed vocabulary
// --------------------------------------------------------------------------- //

/// Harnesses that get their own row on the agents board, in display order.
///
/// `Auto` and `Custom` are deliberately absent: `Auto` is a selection policy
/// that always resolves to one of these four, and a custom command has no
/// stable identity to show. Neither can ever own a slot.
pub const HARNESS_SLOTS: [Harness; 4] = [
    Harness::Claude,
    Harness::Hermes,
    Harness::Pi,
    Harness::Opencode,
];

/// The four phases a flow walks through, in execution order.
///
/// [`phase_position`] renders a progress indicator ("phase 2 of 4") from this
/// order, so the constants and the function must stay in sync.
pub const ALL_PHASES: [Role; 4] = [
    Role::Orchestrator,
    Role::Architect,
    Role::Implementer,
    Role::Reviewer,
];

/// What one agent is doing right now.
///
/// `Idle` is the resting state and the [`Default`], so a freshly built board
/// shows no activity before the first poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentState {
    /// No ticket assigned: nothing runs, nothing queued.
    #[default]
    Idle,
    /// Assigned but not started yet (blocked by a parent, or a free slot is
    /// still being waited for).
    Waiting,
    /// The harness is executing the ticket.
    Running,
    /// The Reviewer agent is reading the published diff.
    Reviewing,
    /// The run is wrapping up (publishing, merging, writing the summary).
    Finishing,
    /// The last run ended in an error; the ticket stays on the board.
    Failed,
}

impl AgentState {
    /// Stable identifier used by the i18n catalogs and by logs.
    pub fn as_str(self) -> &'static str {
        match self {
            AgentState::Idle => "idle",
            AgentState::Waiting => "waiting",
            AgentState::Running => "running",
            AgentState::Reviewing => "reviewing",
            AgentState::Finishing => "finishing",
            AgentState::Failed => "failed",
        }
    }

    /// True while the agent occupies a slot: queued, running or wrapping up.
    ///
    /// `Idle` and `Failed` are terminal for this snapshot — a failed agent
    /// holds no capacity, so it must not be counted as active.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            AgentState::Waiting
                | AgentState::Running
                | AgentState::Reviewing
                | AgentState::Finishing
        )
    }
}

// --------------------------------------------------------------------------- //
// Snapshot values
// --------------------------------------------------------------------------- //

/// One agent card: the ticket it works on, the phase, and how far it got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentProgress {
    pub ticket_id: i64,
    /// Human-facing code (`CASC-7`).
    pub ticket_code: String,
    pub title: String,
    /// Phase played by this agent (planning, architecture, implementation…).
    pub role: Role,
    pub state: AgentState,
    /// Resolved harness (`None` while queued, or when no harness is available
    /// and the run happens as a Dry-Run simulation).
    pub harness: Option<Harness>,
    /// Monotonic step counter of the current run (`0` before the first step).
    pub step: u32,
    /// Severity of [`Self::last_message`], used to colour the card.
    pub last_level: LogLevel,
    pub last_message: String,
    /// Wall-clock start of the run; drives the "since" label.
    pub started_at: Option<DateTime<Utc>>,
    /// Already-elapsed time, computed by the caller from `started_at` so this
    /// module needs no clock.
    pub elapsed: Duration,
    /// Files the agent touched, normalised and deduplicated.
    pub changed_files: Vec<String>,
    /// Worktree the agent runs in (empty when unknown).
    pub worktree_path: String,
}

impl AgentProgress {
    /// i18n key of the phase label (`phase.planning`, `phase.architecture`…).
    ///
    /// Delegates to [`Role::phase_label_key`] so the four phases are named in
    /// one place only, shared with the rest of the UI.
    pub fn phase_key(&self) -> &'static str {
        self.role.phase_label_key()
    }
}

/// One harness row of the agents board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HarnessSlot {
    pub harness: Harness,
    /// The binary was found (value of the injected probe, never re-checked
    /// here).
    pub installed: bool,
    /// This is the harness the flow will actually run.
    pub selected: bool,
    /// Ticket ids currently executed by this harness.
    pub active: Vec<i64>,
}

impl HarnessSlot {
    /// True when the harness is executing at least one ticket.
    pub fn busy(&self) -> bool {
        !self.active.is_empty()
    }
}

/// One row of the orchestrator's task list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrchestratorTask {
    pub id: i64,
    pub code: String,
    pub title: String,
    pub status: Status,
    /// Phase the ticket is in (derived from `status`, except for planning).
    pub role: Role,
    /// A parent ticket is not `done` yet.
    pub blocked: bool,
    /// Number of files modified by the agent (count only: the list lives in
    /// [`AgentProgress::changed_files`]).
    pub changed_files: usize,
    pub pr_state: PrState,
}

/// State of the flow plus the tickets it drives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrchestratorProgress {
    /// A feature brief is being decomposed into tickets.
    pub planning: bool,
    pub running: bool,
    /// A stop was requested; the current ticket finishes before the flow halts.
    pub stopping: bool,
    /// Project key (`CASC`) the flow targets; empty when there is none.
    pub project_key: String,
    pub message: String,
    /// Board-wide counts: the authoritative source of [`Self::done_ratio`].
    pub stats: Stats,
    /// Tickets the orchestrator is working on, in board order.
    pub tasks: Vec<OrchestratorTask>,
}

impl OrchestratorProgress {
    /// Share of the board that reached `done`, in `[0.0, 1.0]`.
    ///
    /// `0.0` on an empty board, and never `NaN`: the caller may divide by this
    /// value or feed it straight to a progress bar.
    pub fn done_ratio(&self) -> f32 {
        let total = self.stats.total();
        if total <= 0 {
            return 0.0;
        }
        let ratio = self.stats.done as f32 / total as f32;
        if ratio.is_nan() {
            0.0
        } else {
            ratio.clamp(0.0, 1.0)
        }
    }

    /// True when nothing is planned, nothing runs and no ticket is in flight.
    ///
    /// `stopping` counts as busy: the flow is still winding down. The `stats`
    /// are ignored on purpose — a board full of `backlog` tickets is idle.
    pub fn is_idle(&self) -> bool {
        !self.planning
            && !self.running
            && !self.stopping
            && !self
                .tasks
                .iter()
                .any(|task| matches!(task.status, Status::Running | Status::Review))
    }
}

/// Everything the agents panel draws, in one comparable value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentBoard {
    /// Always the four rows of [`HARNESS_SLOTS`], in that order.
    pub harnesses: Vec<HarnessSlot>,
    /// Agents currently on the board (idle harnesses produce no card).
    pub agents: Vec<AgentProgress>,
    pub orchestrator: OrchestratorProgress,
}

impl AgentBoard {
    /// True when the panel has nothing to show and can be hidden entirely.
    pub fn is_empty(&self) -> bool {
        self.harnesses.is_empty() && self.agents.is_empty() && self.orchestrator.is_idle()
    }

    /// Number of agent cards representing work in progress.
    pub fn active_agents(&self) -> usize {
        self.agents
            .iter()
            .filter(|agent| agent.state.is_active())
            .count()
    }
}

// --------------------------------------------------------------------------- //
// Pure aggregations
// --------------------------------------------------------------------------- //

/// Build the four harness rows from the configuration and the live activity.
///
/// * the returned vector always has exactly [`HARNESS_SLOTS`], in that order,
///   so the UI layout is stable whatever the configuration;
/// * `installed` comes only from `installed` — this function never probes
///   `PATH`;
/// * `selected` follows the same resolution as [`AppConfig::resolved_harness`],
///   except that `Auto` is resolved with the injected `installed` probe instead
///   of a `PATH` lookup: the board then agrees with its own `installed` column
///   and stays deterministic in tests;
/// * `active` keeps the order of `activity` (deduplicated) and ignores entries
///   for `Auto` or `Custom`, which own no slot.
pub fn harness_slots(
    config: &AppConfig,
    installed: &dyn Fn(Harness) -> bool,
    activity: &[(Harness, i64)],
) -> Vec<HarnessSlot> {
    let selected = selected_harness(config, installed);
    HARNESS_SLOTS
        .iter()
        .copied()
        .map(|harness| {
            let mut active: Vec<i64> = Vec::new();
            for (owner, ticket_id) in activity {
                if *owner == harness && !active.contains(ticket_id) {
                    active.push(*ticket_id);
                }
            }
            HarnessSlot {
                harness,
                installed: installed(harness),
                selected: selected == Some(harness),
                active,
            }
        })
        .collect()
}

/// Harness the flow will run, mirroring [`AppConfig::resolved_harness`].
///
/// `Auto` is resolved against the same probe the board displays, and an
/// explicit choice is returned as-is (even when the binary is missing) so the
/// run reports the error instead of silently simulating.
fn selected_harness(config: &AppConfig, installed: &dyn Fn(Harness) -> bool) -> Option<Harness> {
    match config.harness {
        Harness::Auto => Harness::AUTO_ORDER
            .iter()
            .copied()
            .find(|harness| installed(*harness)),
        Harness::Custom => Some(Harness::Custom),
        explicit => Some(explicit),
    }
}

/// Snapshot the orchestrator from the flow flags and the gathered tasks.
///
/// `project_key` is taken verbatim (empty when no project is targeted) and
/// `stats` is the board-wide count, not a recount of `tasks`.
pub fn orchestrator_progress(
    flow: &FlowState,
    project_key: &str,
    stats: &Stats,
    tasks: Vec<OrchestratorTask>,
) -> OrchestratorProgress {
    OrchestratorProgress {
        planning: flow.planning,
        running: flow.running,
        stopping: flow.stopping,
        project_key: project_key.to_string(),
        message: flow.message.clone(),
        stats: *stats,
        tasks,
    }
}

/// Merge `incoming` into `target`, keeping it sorted, deduplicated and
/// normalised.
///
/// Paths use `/` as separator (Git's convention), so a Windows path and its
/// POSIX spelling are the same file after the merge: backslashes are rewritten,
/// empty (or blank) entries are dropped, and the final vector is sorted. The
/// invariant holds for the whole vector, including entries already present in
/// `target`.
pub fn merge_changed_files(target: &mut Vec<String>, incoming: impl IntoIterator<Item = String>) {
    target.extend(incoming);
    for path in target.iter_mut() {
        if path.contains('\\') {
            *path = path.replace('\\', "/");
        }
    }
    target.retain(|path| !path.trim().is_empty());
    target.sort_unstable();
    target.dedup();
}

/// Position of `role` in the flow, as `(1-based index, total)`.
///
/// Strictly increasing along [`ALL_PHASES`]: `(1, 4)` for the orchestrator up
/// to `(4, 4)` for the reviewer.
pub fn phase_position(role: Role) -> (usize, usize) {
    match ALL_PHASES.iter().position(|phase| *phase == role) {
        Some(index) => (index + 1, ALL_PHASES.len()),
        None => {
            // Unreachable today: ALL_PHASES covers every Role variant. Keeping
            // a non-panicking fallback means a future variant cannot crash the
            // UI; the assertion catches it in tests and debug builds.
            debug_assert!(false, "role {role:?} is missing from ALL_PHASES");
            (1, ALL_PHASES.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(harness: Harness) -> AppConfig {
        AppConfig {
            harness,
            ..AppConfig::default()
        }
    }

    fn installed_only(harness: Harness) -> impl Fn(Harness) -> bool {
        move |candidate| candidate == harness
    }

    fn task(status: Status) -> OrchestratorTask {
        OrchestratorTask {
            status,
            role: Role::for_status(status),
            ..OrchestratorTask::default()
        }
    }

    #[test]
    fn the_board_always_shows_exactly_the_four_harness_slots() {
        for harness in Harness::ALL {
            let slots = harness_slots(&config_with(harness), &|_| false, &[]);
            let shown: Vec<Harness> = slots.iter().map(|slot| slot.harness).collect();
            assert_eq!(
                shown,
                HARNESS_SLOTS.to_vec(),
                "unexpected slots for config {harness:?}"
            );
            assert!(
                !shown.contains(&Harness::Custom),
                "Custom must never own a slot"
            );
            assert!(
                !shown.contains(&Harness::Auto),
                "Auto must never own a slot"
            );
        }
    }

    #[test]
    fn installed_and_selected_come_from_the_right_source() {
        // Explicit choice: selected even though the probe says it is missing.
        let slots = harness_slots(
            &config_with(Harness::Pi),
            &installed_only(Harness::Claude),
            &[],
        );
        let pi = slots
            .iter()
            .find(|slot| slot.harness == Harness::Pi)
            .unwrap();
        let claude = slots
            .iter()
            .find(|slot| slot.harness == Harness::Claude)
            .unwrap();
        assert!(pi.selected, "an explicit harness is always selected");
        assert!(!pi.installed, "installed comes only from the probe");
        assert!(claude.installed);
        assert!(!claude.selected);
        assert_eq!(slots.iter().filter(|slot| slot.selected).count(), 1);
    }

    #[test]
    fn auto_selects_the_installed_harness_reported_by_the_probe() {
        let slots = harness_slots(
            &config_with(Harness::Auto),
            &installed_only(Harness::Hermes),
            &[],
        );
        let selected: Vec<Harness> = slots
            .iter()
            .filter(|slot| slot.selected)
            .map(|slot| slot.harness)
            .collect();
        assert_eq!(selected, vec![Harness::Hermes]);
    }

    #[test]
    fn auto_prefers_the_configured_auto_order() {
        let both = |candidate: Harness| matches!(candidate, Harness::Pi | Harness::Opencode);
        let expected = *Harness::AUTO_ORDER
            .iter()
            .find(|harness| both(**harness))
            .expect("at least one candidate is installed");
        let slots = harness_slots(&config_with(Harness::Auto), &both, &[]);
        let selected = slots.iter().find(|slot| slot.selected).unwrap();
        assert_eq!(selected.harness, expected);
    }

    #[test]
    fn auto_with_nothing_installed_selects_no_slot() {
        let slots = harness_slots(&config_with(Harness::Auto), &|_| false, &[]);
        assert!(slots.iter().all(|slot| !slot.selected));
        assert!(slots.iter().all(|slot| !slot.installed));
    }

    #[test]
    fn custom_is_selected_by_the_config_but_has_no_slot() {
        let slots = harness_slots(&config_with(Harness::Custom), &|_| true, &[]);
        assert!(
            slots.iter().all(|slot| !slot.selected),
            "Custom is not a slot, so no row can carry the selection"
        );
    }

    #[test]
    fn activity_is_grouped_per_slot_and_foreign_entries_are_ignored() {
        let activity = [
            (Harness::Claude, 7),
            (Harness::Claude, 7),
            (Harness::Claude, 3),
            (Harness::Pi, 9),
            (Harness::Auto, 11),
            (Harness::Custom, 12),
        ];
        let slots = harness_slots(&config_with(Harness::Claude), &|_| true, &activity);

        let active_of = |harness: Harness| {
            slots
                .iter()
                .find(|slot| slot.harness == harness)
                .unwrap()
                .active
                .clone()
        };
        assert_eq!(active_of(Harness::Claude), vec![7, 3]);
        assert_eq!(active_of(Harness::Pi), vec![9]);
        assert!(active_of(Harness::Hermes).is_empty());
        assert!(active_of(Harness::Opencode).is_empty());

        let total: usize = slots.iter().map(|slot| slot.active.len()).sum();
        assert_eq!(total, 3, "Auto and Custom entries must be dropped");
    }

    #[test]
    fn busy_follows_the_active_list() {
        let slot = HarnessSlot {
            harness: Harness::Claude,
            installed: true,
            selected: true,
            active: Vec::new(),
        };
        assert!(!slot.busy());
        let busy = HarnessSlot {
            active: vec![1],
            ..slot
        };
        assert!(busy.busy());
    }

    #[test]
    fn an_empty_board_has_a_zero_ratio() {
        let progress =
            orchestrator_progress(&FlowState::default(), "", &Stats::default(), Vec::new());
        assert_eq!(progress.stats.total(), 0);
        assert_eq!(progress.done_ratio(), 0.0);
        assert!(!progress.done_ratio().is_nan());
    }

    #[test]
    fn a_fully_done_board_has_a_ratio_of_one() {
        let stats = Stats {
            done: 5,
            ..Stats::default()
        };
        let progress = orchestrator_progress(&FlowState::default(), "CASC", &stats, Vec::new());
        assert_eq!(progress.done_ratio(), 1.0);
    }

    #[test]
    fn the_ratio_is_bounded_and_never_nan() {
        let partial = Stats {
            backlog: 1,
            running: 1,
            done: 2,
            ..Stats::default()
        };
        let progress = orchestrator_progress(&FlowState::default(), "CASC", &partial, Vec::new());
        assert!((progress.done_ratio() - 0.5).abs() < f32::EPSILON);

        // A negative column (only reachable from a corrupt count) makes
        // `done / total` exceed 1.0: the ratio must be clamped.
        let inconsistent = Stats {
            done: 9,
            backlog: -4,
            ..Stats::default()
        };
        let progress = orchestrator_progress(&FlowState::default(), "", &inconsistent, Vec::new());
        assert_eq!(progress.stats.total(), 5);
        assert_eq!(progress.done_ratio(), 1.0, "clamped above 1.0");

        let negative = Stats {
            done: -3,
            backlog: 4,
            ..Stats::default()
        };
        let progress = orchestrator_progress(&FlowState::default(), "", &negative, Vec::new());
        assert_eq!(progress.done_ratio(), 0.0, "clamped below 0.0");
    }

    #[test]
    fn change_lists_are_sorted_deduplicated_and_normalised() {
        let mut files = vec!["z.rs".to_string(), "a.rs".to_string(), String::new()];
        merge_changed_files(
            &mut files,
            [
                "b.rs".to_string(),
                "a.rs".to_string(),
                "  ".to_string(),
                "dir\\sub\\x.rs".to_string(),
                "dir/sub/x.rs".to_string(),
            ],
        );
        assert_eq!(
            files,
            vec![
                "a.rs".to_string(),
                "b.rs".to_string(),
                "dir/sub/x.rs".to_string(),
                "z.rs".to_string(),
            ]
        );
    }

    #[test]
    fn merging_an_empty_batch_keeps_the_list_stable() {
        let mut files = vec!["b.rs".to_string(), "a.rs".to_string()];
        merge_changed_files(&mut files, std::iter::empty::<String>());
        assert_eq!(files, vec!["a.rs".to_string(), "b.rs".to_string()]);
        assert!(files.iter().all(|path| !path.contains('\\')));
    }

    #[test]
    fn phase_positions_are_one_based_and_strictly_increasing() {
        assert_eq!(phase_position(Role::Orchestrator), (1, 4));
        assert_eq!(phase_position(Role::Reviewer), (4, 4));

        let positions: Vec<usize> = ALL_PHASES
            .iter()
            .copied()
            .map(|role| phase_position(role).0)
            .collect();
        assert_eq!(positions, vec![1, 2, 3, 4]);
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(ALL_PHASES
            .iter()
            .all(|role| phase_position(*role).1 == ALL_PHASES.len()));
    }

    #[test]
    fn every_role_exposes_a_distinct_phase_key() {
        let mut keys = Vec::new();
        for role in ALL_PHASES {
            let agent = AgentProgress {
                role,
                ..AgentProgress::default()
            };
            let key = agent.phase_key();
            assert!(key.starts_with("phase."), "unexpected key: {key}");
            assert_eq!(key, role.phase_label_key());
            keys.push(key);
        }
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), ALL_PHASES.len(), "phase keys must be unique");
    }

    #[test]
    fn the_orchestrator_is_idle_only_when_nothing_is_in_flight() {
        let stats = Stats {
            backlog: 3,
            done: 2,
            ..Stats::default()
        };
        let idle = orchestrator_progress(&FlowState::default(), "CASC", &stats, Vec::new());
        assert!(idle.is_idle());

        let planning = orchestrator_progress(
            &FlowState {
                planning: true,
                ..FlowState::default()
            },
            "CASC",
            &stats,
            Vec::new(),
        );
        assert!(!planning.is_idle());

        let stopping = orchestrator_progress(
            &FlowState {
                running: true,
                stopping: true,
                ..FlowState::default()
            },
            "CASC",
            &stats,
            Vec::new(),
        );
        assert!(!stopping.is_idle());

        let running_task = orchestrator_progress(
            &FlowState::default(),
            "CASC",
            &stats,
            vec![task(Status::Done), task(Status::Running)],
        );
        assert!(!running_task.is_idle());

        let review_task = orchestrator_progress(
            &FlowState::default(),
            "CASC",
            &stats,
            vec![task(Status::Review)],
        );
        assert!(!review_task.is_idle());
    }

    #[test]
    fn the_snapshot_copies_the_flow_flags_and_the_project_key() {
        let flow = FlowState {
            running: true,
            stopping: true,
            planning: false,
            active: vec![1, 2],
            project_id: Some(42),
            message: "running CASC-7".into(),
        };
        let stats = Stats {
            running: 2,
            done: 1,
            ..Stats::default()
        };
        let progress = orchestrator_progress(&flow, "CASC", &stats, vec![task(Status::Running)]);
        assert!(progress.running);
        assert!(progress.stopping);
        assert!(!progress.planning);
        assert_eq!(progress.project_key, "CASC");
        assert_eq!(progress.message, "running CASC-7");
        assert_eq!(progress.stats, stats);
        assert_eq!(progress.tasks.len(), 1);
        assert_eq!(progress.tasks[0].role, Role::Implementer);
    }

    #[test]
    fn board_helpers_count_only_live_agents() {
        let agent = |state: AgentState| AgentProgress {
            state,
            ..AgentProgress::default()
        };
        let board = AgentBoard {
            harnesses: harness_slots(&config_with(Harness::Auto), &|_| false, &[]),
            agents: vec![
                agent(AgentState::Running),
                agent(AgentState::Reviewing),
                agent(AgentState::Waiting),
                agent(AgentState::Finishing),
                agent(AgentState::Idle),
                agent(AgentState::Failed),
            ],
            orchestrator: OrchestratorProgress::default(),
        };
        assert_eq!(board.active_agents(), 4);
        assert!(!board.is_empty(), "rows and cards are present");

        let empty = AgentBoard::default();
        assert!(empty.is_empty());
        assert_eq!(empty.active_agents(), 0);
    }

    #[test]
    fn agent_state_names_are_distinct() {
        let states = [
            AgentState::Idle,
            AgentState::Waiting,
            AgentState::Running,
            AgentState::Reviewing,
            AgentState::Finishing,
            AgentState::Failed,
        ];
        let mut names: Vec<&str> = states.iter().map(|state| state.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), states.len());
        assert_eq!(AgentState::default(), AgentState::Idle);
        assert!(!AgentState::Idle.is_active());
        assert!(!AgentState::Failed.is_active());
        assert!(AgentState::Running.is_active());
    }
}
