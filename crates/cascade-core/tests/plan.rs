//! Contract tests for the feature planner: one brief must become several
//! backlog tickets, with their specifications already written and their
//! dependencies linked, without any manual column choice.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::Database;
use cascade_core::i18n::Language;
use cascade_core::models::{Role, Status};
use cascade_core::orchestrator::Orchestrator;

fn fixture() -> (std::path::PathBuf, Arc<Database>, i64) {
    let home = std::env::temp_dir().join(format!("cascade-plan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        dry_run: true,
        ..AppConfig::default()
    });
    let db = Database::open(paths, config, false).unwrap();
    let project = db
        .create_project("Demo", &repo.display().to_string(), Some("PLAN"), true, "")
        .unwrap();
    (home, db, project.id)
}

#[test]
fn a_feature_brief_becomes_linked_backlog_tickets() {
    let (home, db, project_id) = fixture();
    let before = db.signature(Some(project_id)).unwrap();
    let orchestrator = Orchestrator::new(db.clone());

    let (ok, message) = orchestrator.launch_task(
        Some(project_id),
        "Cache the hot reads",
        "Add a Redis cache with a TTL, tests and documentation.",
    );
    assert!(ok, "launch_task refused: {message}");

    let deadline = Instant::now() + Duration::from_secs(30);
    while orchestrator.is_planning() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(!orchestrator.is_planning(), "the planner did not finish");

    let tickets = db.list_tickets(Some(project_id)).unwrap();
    assert_eq!(tickets.len(), 3, "the dry plan creates three tickets");
    for ticket in &tickets {
        assert_eq!(ticket.status, Status::Backlog);
        assert_eq!(ticket.agent_role, Role::Architect);
        assert!(
            !ticket.spec.trim().is_empty(),
            "{} has no spec",
            ticket.code
        );
        assert!(
            !ticket.intent.trim().is_empty(),
            "{} has no intent",
            ticket.code
        );
    }
    // Design -> implementation -> tests, expressed as dependencies.
    assert!(tickets[0].parents.is_empty());
    assert_eq!(tickets[1].parents.len(), 1);
    assert_eq!(tickets[1].parents[0].id, tickets[0].id);
    assert_eq!(tickets[2].parents.len(), 1);
    assert_eq!(tickets[2].parents[0].id, tickets[1].id);
    // The split must not put two tickets on the same file.
    assert_ne!(tickets[0].title, tickets[1].title);
    assert_ne!(tickets[1].title, tickets[2].title);

    // The UI poller reloads the board when this changes.
    assert_ne!(before, db.signature(Some(project_id)).unwrap());

    // The plan trail is attached to the first ticket's console.
    let logs = db.logs(tickets[0].id, 0, 100).unwrap();
    assert!(
        logs.iter().any(|entry| entry.message.contains("PLAN-1")),
        "the orchestrator trail is missing from the first ticket"
    );

    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn an_empty_intent_is_refused() {
    let (home, db, project_id) = fixture();
    let orchestrator = Orchestrator::new(db.clone());
    let (ok, message) = orchestrator.launch_task(Some(project_id), "Empty", "   ");
    assert!(!ok);
    assert!(!message.is_empty());
    let _ = std::fs::remove_dir_all(home);
}
