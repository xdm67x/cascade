//! Contract tests for spec generation: the agent's spec must be persisted, the
//! ticket must move to `spec`, and the database signature must change so the
//! UI poller reloads the board (which is what feeds the drawer textarea).

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::Database;
use cascade_core::i18n::{t, Language};
use cascade_core::models::{Role, Status};
use cascade_core::orchestrator::Orchestrator;

#[test]
fn generated_spec_is_persisted_and_bumps_the_signature() {
    let home = std::env::temp_dir().join(format!("cascade-spec-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        dry_run: true,
        ..AppConfig::default()
    });
    let db = Database::open(paths, config.clone(), false).unwrap();
    let project = db
        .create_project("Demo", &repo.display().to_string(), Some("SPEC"), true, "")
        .unwrap();
    let ticket = db
        .create_ticket(Some(project.id), "Spec me", "intent", Status::Backlog, "")
        .unwrap();
    // Backlog (like Spec) implies the Spec agent, with no manual choice.
    assert_eq!(ticket.agent_role, Role::Spec);

    let before = db.signature(Some(project.id)).unwrap();
    let orchestrator = Orchestrator::new(db.clone());
    let result = orchestrator
        .generate_spec(ticket.id)
        .expect("spec generation returned no result");
    assert!(result.success, "spec generation failed: {:?}", result.error);

    let saved = db.get_ticket(ticket.id).unwrap().unwrap();
    assert!(!saved.spec.is_empty(), "the spec was not persisted");
    assert_eq!(saved.status, Status::Spec);
    assert!(
        saved
            .spec
            .contains(&t(Language::En, "spec.acceptance", &[])),
        "the persisted spec is not the generated one"
    );
    // The poller only reloads when this changes.
    assert_ne!(before, db.signature(Some(project.id)).unwrap());

    let _ = std::fs::remove_dir_all(&home);
}
