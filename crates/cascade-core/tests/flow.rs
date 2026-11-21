//! End-to-end flow tests: a dry-run execution must walk the DAG, isolate every
//! ticket in its own worktree, publish a (simulated) pull request, review it,
//! merge it and persist results without any LLM call.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::Database;
use cascade_core::i18n::{t, Language};
use cascade_core::models::{PrState, Project, ReviewVerdict, Role, Status, Ticket};
use cascade_core::orchestrator::Orchestrator;
use cascade_core::worktrees;

fn scratch_home(name: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("cascade-flow-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    home
}

struct Fixture {
    home: std::path::PathBuf,
    db: Arc<Database>,
    orchestrator: Arc<Orchestrator>,
    project: Project,
}

fn fixture(name: &str, auto_validate: bool) -> Fixture {
    let home = scratch_home(name);
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();

    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        dry_run: true,
        auto_validate,
        max_parallel: 2,
        ..AppConfig::default()
    });
    let db = Database::open(paths, config.clone(), false).unwrap();
    let project = db
        .create_project("Demo", &repo.display().to_string(), Some("FLOW"), true, "")
        .unwrap();
    let orchestrator = Orchestrator::new(db.clone());
    Fixture {
        home,
        db,
        orchestrator,
        project,
    }
}

fn architecture_ticket(db: &Database, project: &Project, title: &str) -> Ticket {
    db.create_ticket(Some(project.id), title, "intent", Status::Architecture, "")
        .unwrap()
}

fn run_flow(orchestrator: &Arc<Orchestrator>, project_id: i64) {
    let (started, message) = orchestrator.start_flow(Some(project_id));
    assert!(started, "flow did not start: {message}");
    let deadline = Instant::now() + Duration::from_secs(90);
    while orchestrator.running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(!orchestrator.running(), "flow did not finish in time");
}

fn log_text(db: &Database, ticket_id: i64) -> String {
    db.logs(ticket_id, 0, 1_000)
        .unwrap()
        .iter()
        .map(|entry| entry.message.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn dry_run_flow_completes_the_dag() {
    let fixture = fixture("dag", true);
    let db = &fixture.db;

    let first = architecture_ticket(db, &fixture.project, "Mettre en place un cache Redis");
    // A ticket created in Architecture is executed by the Architect, without any choice.
    assert_eq!(first.agent_role, Role::Architect);
    let second = db
        .create_ticket(
            Some(fixture.project.id),
            "Tests d'intégration du cache",
            "Couvrir hit/miss et TTL",
            Status::Architecture,
            "",
        )
        .unwrap();
    let third = db
        .create_ticket(
            Some(fixture.project.id),
            "Documenter l'API",
            "Docs du cache",
            Status::Backlog,
            "",
        )
        .unwrap();
    assert_eq!(third.agent_role, Role::Architect);
    assert!(db.set_dependencies(second.id, &[first.id]).unwrap().0);

    run_flow(&fixture.orchestrator, fixture.project.id);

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
    // A backlog ticket created for the flow is promoted to Architecture by the
    // engine, so the whole board finishes.
    assert_eq!(third.status, Status::Done);
    // The final columns carry their own derived role.
    assert_eq!(first.agent_role, Role::Reviewer);
    assert_eq!(second.agent_role, Role::Reviewer);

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

    // Done now implies a reviewed and merged pull request.
    for ticket in [&first, &second] {
        assert_eq!(ticket.pr_state, PrState::Merged, "{}", ticket.code);
        assert_eq!(
            ticket.review_verdict,
            ReviewVerdict::Approved,
            "{}",
            ticket.code
        );
    }
    // Each branch is diffed against its real creation point.
    assert_eq!(first.base_branch, fixture.project.default_branch);
    assert_eq!(second.base_branch, first.worktree_branch);

    let logs = log_text(db, first.id);
    assert!(
        logs.contains(&t(
            Language::En,
            "log.review_start",
            &[("code", &first.code)]
        )),
        "missing review log: {logs}"
    );
    assert!(logs.contains(&t(Language::En, "log.review_approved", &[])));
    assert!(logs.contains(&t(
        Language::En,
        "log.pr_simulated",
        &[("branch", &first.worktree_branch)]
    )));
    assert!(logs.contains(&t(
        Language::En,
        "log.pr_merged",
        &[("target", &first.worktree_branch)]
    )));

    let _ = std::fs::remove_dir_all(fixture.home);
}

#[test]
fn dry_run_flow_creates_pr_reviews_and_merges() {
    let fixture = fixture("merge", true);
    let ticket = architecture_ticket(
        &fixture.db,
        &fixture.project,
        "Ajouter un endpoint /metrics",
    );

    run_flow(&fixture.orchestrator, fixture.project.id);

    let ticket = fixture.db.get_ticket(ticket.id).unwrap().unwrap();
    assert_eq!(ticket.status, Status::Done);
    assert_eq!(ticket.pr_state, PrState::Merged);
    assert_eq!(ticket.review_verdict, ReviewVerdict::Approved);
    // The simulated reviewer keeps its verdict marker in the notes.
    assert!(
        ticket.review_notes.contains("APPROVED"),
        "notes: {}",
        ticket.review_notes
    );
    assert!(!ticket.worktree_branch.is_empty());
    assert_eq!(ticket.base_branch, fixture.project.default_branch);

    let logs = log_text(&fixture.db, ticket.id);
    assert!(logs.contains(&t(Language::En, "log.review_approved", &[])));
    assert!(
        logs.contains(&t(
            Language::En,
            "log.review_start",
            &[("code", &ticket.code)]
        )),
        "missing review log: {logs}"
    );

    let _ = std::fs::remove_dir_all(fixture.home);
}

#[test]
fn dry_run_flow_pauses_on_review_then_human_merge() {
    let fixture = fixture("pause", false);
    let ticket = architecture_ticket(&fixture.db, &fixture.project, "Documenter le cache");

    run_flow(&fixture.orchestrator, fixture.project.id);

    let reviewed = fixture.db.get_ticket(ticket.id).unwrap().unwrap();
    assert_eq!(reviewed.status, Status::Review);
    assert_eq!(reviewed.pr_state, PrState::Open);
    assert_eq!(reviewed.review_verdict, ReviewVerdict::Approved);

    let (ok, message) = fixture.orchestrator.merge_ticket_pr(reviewed.id);
    assert!(ok, "merge failed: {message}");

    let done = fixture.db.get_ticket(ticket.id).unwrap().unwrap();
    assert_eq!(done.status, Status::Done);
    assert_eq!(done.pr_state, PrState::Merged);
    assert!(done.finished_at.is_some());

    // Merging an already finished ticket is refused, not a crash.
    let (again, _) = fixture.orchestrator.merge_ticket_pr(done.id);
    assert!(!again);

    let _ = std::fs::remove_dir_all(fixture.home);
}

#[test]
fn merge_conflict_keeps_the_ticket_in_review() {
    // A real repository whose ticket branch conflicts with the default branch.
    let home = scratch_home("conflict");
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "one\n").unwrap();
    worktrees::init_repository(&repo, Language::En).unwrap();
    let commit = |message: &str| {
        let (code, output) = worktrees::git(&["add", "-A"], &repo);
        assert_eq!(code, 0, "{output}");
        let (code, output) = worktrees::git(
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@localhost",
                "commit",
                "-m",
                message,
            ],
            &repo,
        );
        assert_eq!(code, 0, "{output}");
    };
    commit("base");
    let base = worktrees::default_branch(&repo);

    assert_eq!(
        worktrees::git(&["checkout", "-b", "cascade/conflict"], &repo).0,
        0
    );
    std::fs::write(repo.join("README.md"), "branch\n").unwrap();
    commit("ticket work");
    assert_eq!(worktrees::git(&["checkout", &base], &repo).0, 0);
    std::fs::write(repo.join("README.md"), "base\n").unwrap();
    commit("main moves on");

    let paths = AppPaths { home: home.clone() };
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        // A custom harness disables the forced Dry-Run so the merge really
        // runs; the command is never invoked by this test.
        harness: cascade_core::config::Harness::Custom,
        harness_command: "true".into(),
        dry_run: false,
        auto_validate: true,
        ..AppConfig::default()
    });
    let db = Database::open(paths, config, false).unwrap();
    let project = db
        .create_project(
            "Conflict",
            &repo.display().to_string(),
            Some("CF"),
            false,
            "",
        )
        .unwrap();
    let ticket = architecture_ticket(&db, &project, "Conflicting work");
    db.update_ticket(
        ticket.id,
        &cascade_core::db::TicketPatch {
            status: Some(Status::Review),
            worktree_branch: Some("cascade/conflict".into()),
            base_branch: Some(base.clone()),
            pr_state: Some(PrState::Open),
            ..Default::default()
        },
    )
    .unwrap();

    let orchestrator = Orchestrator::new(db.clone());
    let (ok, message) = orchestrator.merge_ticket_pr(ticket.id);
    assert!(!ok, "a conflicting merge must fail: {message}");

    let ticket = db.get_ticket(ticket.id).unwrap().unwrap();
    assert_eq!(ticket.status, Status::Review);
    assert_eq!(ticket.pr_state, PrState::Open);
    // The repository is restored: no merge in progress, base content intact.
    assert!(!repo.join(".git").join("MERGE_HEAD").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "base\n"
    );

    let _ = std::fs::remove_dir_all(home);
}
