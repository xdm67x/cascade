//! Ticket deletion (worktree removal, branch kept, refused git removal) and
//! monotone ticket codes, against a real git repository and an on-disk database.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cascade_core::config::{AppConfig, AppPaths, ConfigManager};
use cascade_core::db::{Database, TicketPatch};
use cascade_core::i18n::Language;
use cascade_core::models::{Project, Status, Ticket};
use cascade_core::orchestrator::{Orchestrator, TicketDeleteError, TicketDeletion};
use cascade_core::worktrees;

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cascade-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A database in its own home plus a real git project keyed `CASC`.
fn setup(name: &str) -> (PathBuf, Arc<Database>, Project) {
    let home = scratch_dir(name);
    let repo = home.join("repo");
    worktrees::init_repository(&repo, Language::En).expect("init the repository");
    let config = ConfigManager::in_memory(AppConfig {
        language: Language::En,
        ..Default::default()
    });
    let db = Database::open(AppPaths { home: home.clone() }, config, false).unwrap();
    let project = db
        .create_project(
            "Cascade",
            &repo.display().to_string(),
            Some("CASC"),
            false,
            "",
        )
        .unwrap();
    (home, db, project)
}

fn backlog(db: &Database, project: &Project, title: &str) -> Ticket {
    db.create_ticket(Some(project.id), title, "", Status::Backlog, "")
        .unwrap()
}

/// Create the ticket worktree and record it on the row, like a real run does.
fn with_worktree(db: &Database, project: &Project, ticket: &Ticket) -> PathBuf {
    let info = worktrees::ensure_worktree(project, db.paths(), &ticket.code, None, Language::En)
        .expect("create the ticket worktree");
    db.update_ticket(
        ticket.id,
        &TicketPatch {
            worktree_path: Some(info.path.display().to_string()),
            worktree_branch: Some(info.branch.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    info.path
}

fn git_ok(args: &[&str], cwd: &Path) -> String {
    let (status, output) = worktrees::git(args, cwd);
    assert_eq!(status, 0, "git {args:?}: {output}");
    output
}

#[test]
fn delete_ticket_removes_its_worktree() {
    let (home, db, project) = setup("tickets-remove");
    let ticket = backlog(&db, &project, "Run me");
    assert_eq!(ticket.code, "CASC-1");
    let path = with_worktree(&db, &project, &ticket);
    assert!(path.is_dir());
    let repo = PathBuf::from(&project.path);

    assert!(
        db.delete_ticket(ticket.id).unwrap(),
        "a checkout was removed"
    );

    assert!(!path.exists(), "the checkout folder is gone");
    let listing = git_ok(&["worktree", "list", "--porcelain"], &repo);
    assert!(
        !listing.contains(&path.display().to_string()),
        "git no longer registers the checkout: {listing}"
    );
    let (status, _) = worktrees::git(
        &["rev-parse", "--verify", "refs/heads/cascade/casc-1"],
        &repo,
    );
    assert_eq!(status, 0, "the cascade/casc-1 branch is kept");
    assert!(db.get_ticket(ticket.id).unwrap().is_none());
    assert!(db.list_tickets(Some(project.id)).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn delete_ticket_is_idempotent() {
    let (home, db, project) = setup("tickets-idempotent");
    let ticket = backlog(&db, &project, "Twice");
    with_worktree(&db, &project, &ticket);
    assert!(db.delete_ticket(ticket.id).unwrap());
    assert!(
        !db.delete_ticket(ticket.id).unwrap(),
        "the second deletion is a no-op"
    );
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn delete_ticket_without_worktree() {
    let (home, db, project) = setup("tickets-plain");
    let ticket = backlog(&db, &project, "Never executed");
    assert!(ticket.worktree_path.is_empty());
    assert!(!db.delete_ticket(ticket.id).unwrap());
    assert!(db.get_ticket(ticket.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn deleted_codes_are_never_reissued() {
    let (home, db, project) = setup("tickets-codes");
    let first = backlog(&db, &project, "One");
    let second = backlog(&db, &project, "Two");
    db.delete_ticket(second.id).unwrap();
    let third = backlog(&db, &project, "Three");
    assert_eq!(third.code, "CASC-3");
    db.delete_ticket(first.id).unwrap();
    let fourth = backlog(&db, &project, "Four");
    assert_eq!(fourth.code, "CASC-4");

    let numbers: Vec<u32> = db
        .list_tickets(Some(project.id))
        .unwrap()
        .iter()
        .map(|ticket| ticket.code.trim_start_matches("CASC-").parse().unwrap())
        .collect();
    assert!(
        numbers.windows(2).all(|pair| pair[0] < pair[1]),
        "codes are unique and strictly increasing: {numbers:?}"
    );
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn delete_ticket_keeps_a_foreign_directory() {
    let (home, db, project) = setup("tickets-foreign");
    let foreign = worktrees::worktree_path(&project, db.paths(), "CASC-5");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("marker.txt"), "mine").unwrap();
    for title in ["a", "b", "c", "d", "e"] {
        backlog(&db, &project, title);
    }
    let ticket = db
        .list_tickets(Some(project.id))
        .unwrap()
        .into_iter()
        .find(|ticket| ticket.code == "CASC-5")
        .unwrap();
    assert!(!db.delete_ticket(ticket.id).unwrap());
    assert!(foreign.join("marker.txt").is_file());
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn orchestrator_reports_the_code_and_the_removed_worktree() {
    let (home, db, project) = setup("tickets-orchestrator");
    let orchestrator = Orchestrator::new(db.clone());
    let plain = backlog(&db, &project, "Plain");
    let run = backlog(&db, &project, "Run");
    with_worktree(&db, &project, &run);

    assert_eq!(
        orchestrator.delete_ticket(plain.id),
        Ok(TicketDeletion {
            code: "CASC-1".into(),
            worktree_removed: false
        })
    );
    assert_eq!(
        orchestrator.delete_ticket(run.id),
        Ok(TicketDeletion {
            code: "CASC-2".into(),
            worktree_removed: true
        })
    );
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_git_refusal_is_reported_and_a_retry_succeeds() {
    let (home, db, project) = setup("tickets-refused");
    let orchestrator = Orchestrator::new(db.clone());
    let ticket = backlog(&db, &project, "Locked");
    let path = with_worktree(&db, &project, &ticket);
    let repo = PathBuf::from(&project.path);
    let target = path.display().to_string();
    git_ok(&["worktree", "lock", target.as_str()], &repo);

    match orchestrator.delete_ticket(ticket.id) {
        Err(TicketDeleteError::Failed(message)) => assert!(
            message.contains(&ticket.code),
            "the message names the ticket: {message}"
        ),
        other => panic!("expected a Failed error, got {other:?}"),
    }
    assert!(
        db.get_ticket(ticket.id).unwrap().is_some(),
        "the ticket is kept"
    );
    assert!(path.is_dir(), "the checkout is untouched");

    git_ok(&["worktree", "unlock", target.as_str()], &repo);
    assert_eq!(
        orchestrator.delete_ticket(ticket.id),
        Ok(TicketDeletion {
            code: ticket.code.clone(),
            worktree_removed: true
        }),
        "the reservation was released, the retry goes through"
    );
    assert!(db.get_ticket(ticket.id).unwrap().is_none());
    let _ = std::fs::remove_dir_all(home);
}
