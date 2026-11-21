//! Project deletion: SQL cascade onto tickets/dependencies/logs, active
//! project repointing, worktree cleanup and flow tracking.

use std::time::{Duration, Instant};

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::Database;
use cascade_core::i18n::Language;
use cascade_core::models::{LogLevel, Role, Status};
use cascade_core::orchestrator::Orchestrator;
use cascade_core::worktrees;

fn scratch_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cascade-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn delete_project_cascades_tickets_and_repoints_active() {
    let scratch = scratch_dir("delete-cascade");
    let db = Database::in_memory(false).unwrap();

    let alpha_dir = scratch.join("alpha");
    let beta_dir = scratch.join("beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    let alpha = db
        .create_project(
            "Alpha",
            &alpha_dir.display().to_string(),
            Some("ALPHA"),
            false,
            "",
        )
        .unwrap();
    let beta = db
        .create_project(
            "Beta",
            &beta_dir.display().to_string(),
            Some("BETA"),
            false,
            "",
        )
        .unwrap();

    let first = db
        .create_ticket(Some(alpha.id), "First", "", Role::Coder, Status::Ready, "")
        .unwrap();
    let second = db
        .create_ticket(Some(alpha.id), "Second", "", Role::Coder, Status::Ready, "")
        .unwrap();
    assert!(db.set_dependencies(second.id, &[first.id]).unwrap().0);
    db.add_log(first.id, LogLevel::Info, "hello", "").unwrap();

    // A worktree folder on disk must survive a deletion without the switch.
    let preserved = db.paths().worktrees().join("alpha").join("alpha-1");
    std::fs::create_dir_all(&preserved).unwrap();
    std::fs::write(preserved.join("marker.txt"), "keep me").unwrap();

    db.set_active_project(Some(alpha.id)).unwrap();
    assert_eq!(db.config().get().active_project_id, Some(alpha.id));

    assert!(db.delete_project(alpha.id, false).unwrap());

    // The project row is gone, the other one survives and becomes active.
    let projects = db.list_projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, beta.id);
    assert_eq!(db.config().get().active_project_id, Some(beta.id));

    // Tickets, dependencies and logs cascaded away.
    assert!(db.list_tickets(Some(alpha.id)).unwrap().is_empty());
    assert!(db.edges(Some(alpha.id)).unwrap().is_empty());
    assert!(db.get_ticket(first.id).unwrap().is_none());
    assert!(db.get_ticket(second.id).unwrap().is_none());

    // Without the switch, nothing is removed on disk.
    assert!(
        preserved.join("marker.txt").exists(),
        "worktree folder must be preserved when remove_worktrees is false"
    );

    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn delete_project_removes_registered_worktrees() {
    let home = scratch_dir("delete-worktrees");
    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        ..AppConfig::default()
    });
    let db = Database::open(paths.clone(), config, false).unwrap();

    // Default worktree root: <home>/worktrees/<key>.
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    worktrees::init_repository(&repo, Language::En).unwrap();
    let project = db
        .create_project(
            "Alpha",
            &repo.display().to_string(),
            Some("P1"),
            false,
            "",
        )
        .unwrap();
    let info = worktrees::ensure_worktree(&project, &paths, "P1-1", None, Language::En).unwrap();
    assert!(info.path.join(".git").is_file());
    let base = worktrees::worktree_base(&project, &paths);
    assert!(base.exists());

    assert!(db.delete_project(project.id, true).unwrap());

    // The checkout is gone and git no longer registers it…
    assert!(!info.path.exists(), "worktree folder must be removed");
    let (code, output) = worktrees::git(&["worktree", "list", "--porcelain"], &repo);
    assert_eq!(code, 0);
    assert!(
        !output.contains(&info.path.display().to_string()),
        "worktree must be unregistered, got: {output}"
    );
    // …but the cascade/* branch survives: the ticket work is kept in git.
    assert_eq!(
        worktrees::git(&["rev-parse", "--verify", "refs/heads/cascade/p1-1"], &repo).0,
        0,
        "cascade/* branches must survive the project deletion"
    );
    // The now-empty default base folder is pruned.
    assert!(!base.exists(), "empty default worktree base must be pruned");

    // A custom worktree root is never touched, even with the switch on.
    let custom_root = home.join("custom-worktrees");
    std::fs::create_dir_all(&custom_root).unwrap();
    let repo2 = home.join("repo2");
    std::fs::create_dir_all(&repo2).unwrap();
    worktrees::init_repository(&repo2, Language::En).unwrap();
    let other = db
        .create_project(
            "Beta",
            &repo2.display().to_string(),
            Some("P2"),
            false,
            &custom_root.display().to_string(),
        )
        .unwrap();
    let info2 = worktrees::ensure_worktree(&other, &paths, "P2-1", None, Language::En).unwrap();
    assert!(info2.path.exists());

    assert!(db.delete_project(other.id, true).unwrap());
    assert!(!info2.path.exists(), "the registered worktree itself is removed");
    let (code, output) = worktrees::git(&["worktree", "list", "--porcelain"], &repo2);
    assert_eq!(code, 0);
    assert!(
        !output.contains(&info2.path.display().to_string()),
        "custom worktree must be unregistered, got: {output}"
    );
    assert!(
        custom_root.exists(),
        "a custom worktree root is never deleted"
    );

    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn flow_project_id_tracks_the_flow() {
    let home = scratch_dir("delete-flow");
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
    let db = Database::open(paths, config, false).unwrap();
    let project = db
        .create_project(
            "Demo",
            &repo.display().to_string(),
            Some("FLOW"),
            true,
            "",
        )
        .unwrap();
    let _ticket = db
        .create_ticket(
            Some(project.id),
            "Do something",
            "intent",
            Role::Coder,
            Status::Ready,
            "",
        )
        .unwrap();

    let orchestrator = Orchestrator::new(db.clone());
    assert_eq!(orchestrator.flow_project_id(), None);

    let (started, message) = orchestrator.start_flow(Some(project.id));
    assert!(started, "flow did not start: {message}");
    assert_eq!(
        orchestrator.flow_project_id(),
        Some(project.id),
        "the flow must expose the project it targets"
    );

    let (stopped, _) = orchestrator.stop_flow();
    assert!(stopped);
    assert_eq!(
        orchestrator.flow_project_id(),
        None,
        "stopping the flow must clear the project, even with workers still active"
    );

    // Let detached workers unwind before deleting the scratch home.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !orchestrator.snapshot().active.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        orchestrator.snapshot().active.is_empty(),
        "ticket worker did not finish in time"
    );

    let _ = std::fs::remove_dir_all(home);
}
