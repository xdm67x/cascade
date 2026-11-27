//! Live agent status, end to end and offline (Dry-Run): a run must show up on
//! the agents board while it executes, progress, then disappear; the
//! orchestrator progress must mirror the board; boards are scoped per project.
//!
//! Every wait is a polling loop with a deadline, never a bare sleep, so the
//! suite is deterministic on a slow machine.
//!
//! Dry-Run note: there is no `HarnessTick` (no process, so no sampled
//! `git status`), hence the `changed_files` of a *live* card stay empty. Only
//! the persisted `ticket.changed_files` is asserted.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cascade_core::agent_status::{AgentState, HARNESS_SLOTS};
use cascade_core::config::{binary_on_path, AppConfig, AppPaths, ConfigManager, Harness};
use cascade_core::db::Database;
use cascade_core::i18n::Language;
use cascade_core::models::{Project, Role, Status, Ticket};
use cascade_core::orchestrator::Orchestrator;

struct Fixture {
    home: std::path::PathBuf,
    config: Arc<ConfigManager>,
    db: Arc<Database>,
    orchestrator: Arc<Orchestrator>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.home).ok();
    }
}

fn fixture(name: &str) -> Fixture {
    let home = std::env::temp_dir().join(format!(
        "cascade-agent-status-{name}-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&home).unwrap();
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        dry_run: true,
        max_parallel: 2,
        ..AppConfig::default()
    });
    let db = Database::open(AppPaths { home: home.clone() }, config.clone(), false).unwrap();
    let orchestrator = Orchestrator::new(db.clone());
    Fixture {
        home,
        config,
        db,
        orchestrator,
    }
}

fn project(fixture: &Fixture, name: &str, key: &str) -> Project {
    let repo = fixture.home.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    fixture
        .db
        .create_project(name, &repo.display().to_string(), Some(key), true, "")
        .unwrap()
}

fn ticket(fixture: &Fixture, project: &Project, title: &str, status: Status) -> Ticket {
    fixture
        .db
        .create_ticket(Some(project.id), title, "intent", status, "")
        .unwrap()
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    condition()
}

#[test]
fn live_progress_is_visible_then_cleared() {
    let fixture = fixture("live");
    let project = project(&fixture, "alpha", "ALPHA");
    let ticket = ticket(&fixture, &project, "Live ticket", Status::Architecture);

    let (started, message) = fixture.orchestrator.run_ticket(ticket.id);
    assert!(started, "run_ticket refused: {message}");

    let mut samples = 0usize;
    let mut states = Vec::new();
    let mut roles = Vec::new();
    let mut max_step = 0u32;
    let mut saw_message = false;
    let mut saw_card = false;
    let finished = wait_until(Duration::from_secs(30), || {
        let board = fixture.orchestrator.agents(Some(project.id));
        for agent in &board.agents {
            samples += 1;
            saw_card = true;
            if !states.contains(&agent.state) {
                states.push(agent.state);
            }
            if !roles.contains(&agent.role) {
                roles.push(agent.role);
            }
            max_step = max_step.max(agent.step);
            saw_message |= !agent.last_message.trim().is_empty();
        }
        saw_card && board.agents.is_empty()
    });
    assert!(
        finished,
        "the card never appeared then vanished (saw_card={saw_card}, states={states:?})"
    );
    assert!(samples > 0, "no non-empty board sample");
    assert!(
        states
            .iter()
            .any(|state| matches!(state, AgentState::Running | AgentState::Reviewing)),
        "no Running/Reviewing state observed, got {states:?}"
    );
    assert!(
        roles.contains(&Role::Implementer),
        "no Implementer card observed, got {roles:?}"
    );
    assert!(max_step >= 1, "the step counter never moved: {max_step}");
    assert!(saw_message, "no card ever carried a last message");

    // No ghost card once the worker returned.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        fixture
            .orchestrator
            .agents(Some(project.id))
            .agents
            .is_empty(),
        "ghost card after the run: {:?}",
        fixture.orchestrator.agents(Some(project.id)).agents
    );

    // The persisted result of the ticket (not the live card) lists its files.
    let stored = fixture.db.get_ticket(ticket.id).unwrap().unwrap();
    assert!(
        !stored.changed_files.is_empty(),
        "ticket persisted without changed files (status {:?})",
        stored.status
    );
}

#[test]
fn orchestrator_progress_reflects_the_board() {
    let fixture = fixture("progress");
    let project = project(&fixture, "alpha", "ALPHA");
    let first = ticket(&fixture, &project, "First", Status::Architecture);
    let second = ticket(&fixture, &project, "Second", Status::Architecture);
    let third = ticket(&fixture, &project, "Third", Status::Architecture);
    assert!(
        fixture
            .db
            .set_dependencies(second.id, &[first.id])
            .unwrap()
            .0
    );
    assert!(
        fixture
            .db
            .set_dependencies(third.id, &[second.id])
            .unwrap()
            .0
    );

    let (started, message) = fixture.orchestrator.start_flow(Some(project.id));
    assert!(started, "flow did not start: {message}");
    let finished = wait_until(Duration::from_secs(90), || !fixture.orchestrator.running());
    assert!(finished, "flow did not finish in time");

    let board = fixture.orchestrator.agents(Some(project.id));
    let progress = &board.orchestrator;
    assert_eq!(progress.stats.done, 3, "stats: {:?}", progress.stats);
    assert_eq!(progress.done_ratio(), 1.0);
    assert_eq!(progress.tasks.len(), 3, "tasks: {:?}", progress.tasks);
    assert!(
        progress
            .tasks
            .iter()
            .all(|task| task.status == Status::Done),
        "tasks not all done: {:?}",
        progress.tasks
    );
    assert!(!progress.running, "flow still flagged as running");
    assert_eq!(progress.project_key, "ALPHA");

    let harnesses: Vec<Harness> = board.harnesses.iter().map(|slot| slot.harness).collect();
    assert_eq!(
        harnesses,
        vec![
            Harness::Claude,
            Harness::Hermes,
            Harness::Pi,
            Harness::Opencode
        ]
    );
    assert_eq!(harnesses, HARNESS_SLOTS.to_vec());
}

#[test]
fn agents_are_scoped_to_their_project() {
    let fixture = fixture("scope");
    let alpha = project(&fixture, "alpha", "ALPHA");
    let beta = project(&fixture, "beta", "BETA");
    let in_alpha = ticket(&fixture, &alpha, "Only in alpha", Status::Architecture);
    ticket(&fixture, &beta, "Idle in beta", Status::Backlog);

    let (started, message) = fixture.orchestrator.run_ticket(in_alpha.id);
    assert!(started, "run_ticket refused: {message}");

    let mut leaked = false;
    let mut saw_alpha = false;
    let finished = wait_until(Duration::from_secs(30), || {
        let alpha_board = fixture.orchestrator.agents(Some(alpha.id));
        let beta_board = fixture.orchestrator.agents(Some(beta.id));
        leaked |= !beta_board.agents.is_empty();
        saw_alpha |= alpha_board
            .agents
            .iter()
            .any(|agent| agent.ticket_id == in_alpha.id);
        saw_alpha && alpha_board.agents.is_empty()
    });
    assert!(finished, "the alpha run never appeared then vanished");
    assert!(!leaked, "a run of project alpha leaked into project beta");
    assert!(fixture.orchestrator.agents(Some(beta.id)).agents.is_empty());
}

#[test]
fn harness_slots_follow_the_configuration() {
    let fixture = fixture("slots");

    fixture
        .config
        .update(|config| config.harness = Harness::Claude);
    let board = fixture.orchestrator.agents(None);
    let selected: Vec<Harness> = board
        .harnesses
        .iter()
        .filter(|slot| slot.selected)
        .map(|slot| slot.harness)
        .collect();
    assert_eq!(
        selected,
        vec![Harness::Claude],
        "slots: {:?}",
        board.harnesses
    );

    fixture
        .config
        .update(|config| config.harness = Harness::Custom);
    let board = fixture.orchestrator.agents(None);
    assert_eq!(board.harnesses.len(), 4);
    assert!(
        board.harnesses.iter().all(|slot| !slot.selected),
        "Custom owns no slot: {:?}",
        board.harnesses
    );
    for slot in &board.harnesses {
        let expected = slot.harness.binary().map(binary_on_path).unwrap_or(false);
        assert_eq!(
            slot.installed, expected,
            "installed flag of {:?} disagrees with PATH",
            slot.harness
        );
    }
}

#[test]
fn planning_is_reported() {
    let fixture = fixture("planning");
    let project = project(&fixture, "alpha", "ALPHA");
    let before = fixture.db.list_tickets(Some(project.id)).unwrap().len();

    let (started, message) =
        fixture
            .orchestrator
            .launch_task(Some(project.id), "Feature", "Add a cache to the API");
    assert!(started, "launch_task refused: {message}");

    let mut saw_planning = false;
    let mut created = false;
    wait_until(Duration::from_secs(60), || {
        let board = fixture.orchestrator.agents(Some(project.id));
        saw_planning |= board.orchestrator.planning;
        created = fixture.db.list_tickets(Some(project.id)).unwrap().len() > before;
        created && !fixture.orchestrator.snapshot().planning
    });
    assert!(
        saw_planning || created,
        "neither a planning flag nor new tickets were observed"
    );
    assert!(created, "the Dry-Run planner created no ticket");
}
