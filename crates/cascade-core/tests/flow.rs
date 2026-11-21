//! End-to-end flow test: a dry-run execution must walk the DAG, isolate every
//! ticket in its own worktree and persist results without any LLM call.

use std::time::{Duration, Instant};

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::Database;
use cascade_core::i18n::Language;
use cascade_core::models::{Role, Status};
use cascade_core::orchestrator::Orchestrator;

fn scratch_home(name: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("cascade-flow-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    home
}

#[test]
fn dry_run_flow_completes_the_dag() {
    let home = scratch_home("dag");
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        dry_run: true,
        auto_validate: true,
        max_parallel: 2,
        ..AppConfig::default()
    });
    let db = Database::open(paths, config.clone(), false).unwrap();
    let project = db
        .create_project("Demo", &repo.display().to_string(), Some("FLOW"), true, "")
        .unwrap();

    let first = db
        .create_ticket(
            Some(project.id),
            "Mettre en place un cache Redis",
            "Cache des requêtes chaudes",
            Role::Coder,
            Status::Ready,
            "",
        )
        .unwrap();
    let second = db
        .create_ticket(
            Some(project.id),
            "Tests d'intégration du cache",
            "Couvrir hit/miss et TTL",
            Role::Coder,
            Status::Ready,
            "",
        )
        .unwrap();
    let third = db
        .create_ticket(
            Some(project.id),
            "Documenter l'API",
            "Docs du cache",
            Role::Architect,
            Status::Backlog,
            "",
        )
        .unwrap();
    assert!(db.set_dependencies(second.id, &[first.id]).unwrap().0);

    let orchestrator = Orchestrator::new(db.clone());
    let (started, message) = orchestrator.start_flow(Some(project.id));
    assert!(started, "flow did not start: {message}");

    let deadline = Instant::now() + Duration::from_secs(60);
    while orchestrator.running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(!orchestrator.running(), "flow did not finish in time");

    let first = db.get_ticket(first.id).unwrap().unwrap();
    let second = db.get_ticket(second.id).unwrap().unwrap();
    let third = db.get_ticket(third.id).unwrap().unwrap();
    assert_eq!(
        first.status,
        Status::Done,
        "first ticket: {:?}",
        first.status
    );
    assert_eq!(
        second.status,
        Status::Done,
        "second ticket: {:?}",
        second.status
    );
    // A backlog ticket is not launched by the flow.
    assert_eq!(third.status, Status::Backlog);

    // Each executed ticket got its own worktree on its own branch.
    assert!(first.worktree_branch.starts_with("cascade/"));
    assert!(std::path::Path::new(&first.worktree_path)
        .join(".git")
        .is_file());
    assert!(second.worktree_branch.starts_with("cascade/"));
    assert!(second.summary.contains("FLOW-2"));

    // The child inherited the parent's branch as its base.
    assert!(!first.changed_files.is_empty());
    assert_eq!(second.parents.len(), 1);

    let logs = db.logs(first.id, 0, 500).unwrap();
    assert!(logs.len() > 3, "expected agent logs, got {}", logs.len());
    assert!(logs
        .iter()
        .any(|entry| entry.level == cascade_core::models::LogLevel::Success));

    let _ = std::fs::remove_dir_all(home);
}
