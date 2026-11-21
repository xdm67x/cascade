//! Git worktree lifecycle: each ticket gets its own branch and checkout.
//!
//! A project is a git repository and every ticket runs in an isolated
//! `git worktree` so two agents never fight over the same files. Worktrees live
//! outside the repository (`~/.cascade/worktrees/<key>`) unless the project
//! defines its own `worktree_root`.
//!
//! Failures raise [`WorktreeError`] with a message meant for the agent console.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config::AppPaths;
use crate::i18n::{t, Language};
use crate::models::Project;

const GIT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct WorktreeError(pub String);

impl WorktreeError {
    fn new(message: impl Into<String>) -> WorktreeError {
        WorktreeError(message.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub branch: String,
    pub created: bool,
}

/// `CASC-12` -> `casc-12` (safe for branches and directories).
pub fn slugify_code(code: &str) -> String {
    let mut cleaned: String = code
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '-'
            }
        })
        .collect();
    while cleaned.starts_with('-') || cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    while cleaned.ends_with('-') || cleaned.ends_with('.') {
        cleaned.pop();
    }
    let cleaned = cleaned.to_lowercase();
    if cleaned.is_empty() {
        "ticket".to_string()
    } else {
        cleaned
    }
}

pub fn branch_for(code: &str) -> String {
    format!("cascade/{}", slugify_code(code))
}

/// Run git, capturing stdout+stderr, with a hard timeout.
pub fn git(args: &[&str], cwd: &Path) -> (i32, String) {
    let mut child = match Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return (127, error.to_string()),
    };
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    return (124, "git command timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(error) => return (127, error.to_string()),
        }
    }
    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => return (127, error.to_string()),
    };
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    (output.status.code().unwrap_or(1), text)
}

pub fn is_repository(path: &Path) -> bool {
    let path = crate::config::expand_tilde(&path.to_string_lossy());
    if !path.is_dir() {
        return false;
    }
    let (code, output) = git(&["rev-parse", "--show-toplevel"], &path);
    if code != 0 {
        return false;
    }
    match (
        PathBuf::from(output.trim()).canonicalize(),
        path.canonicalize(),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

pub fn has_commits(path: &Path) -> bool {
    git(&["rev-parse", "--verify", "HEAD"], path).0 == 0
}

/// Initialise a repository (and an empty root commit when needed).
pub fn init_repository(path: &Path, language: Language) -> Result<(), WorktreeError> {
    std::fs::create_dir_all(path).map_err(|error| {
        WorktreeError::new(t(
            language,
            "error.mkdir",
            &[
                ("path", &path.display().to_string()),
                ("error", &error.to_string()),
            ],
        ))
    })?;
    if !is_repository(path) {
        let (code, output) = git(&["init"], path);
        if code != 0 {
            return Err(WorktreeError::new(output));
        }
    }
    if !has_commits(path) {
        let (code, output) = git(
            &[
                "-c",
                "user.name=Cascade",
                "-c",
                "user.email=cascade@localhost",
                "commit",
                "--allow-empty",
                "-m",
                "chore: initialise repository",
            ],
            path,
        );
        if code != 0 {
            return Err(WorktreeError::new(output));
        }
    }
    Ok(())
}

pub fn default_branch(path: &Path) -> String {
    for args in [
        ["symbolic-ref", "--quiet", "--short", "HEAD"].as_slice(),
        ["rev-parse", "--abbrev-ref", "HEAD"].as_slice(),
    ] {
        let (code, output) = git(args, path);
        let value = output.trim().to_string();
        if code == 0 && !value.is_empty() && value != "HEAD" {
            return value;
        }
    }
    "main".to_string()
}

pub(crate) fn branch_exists(repo: &Path, branch: &str) -> bool {
    git(
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        repo,
    )
    .0 == 0
}

/// Map worktree path -> checked-out branch.
fn registered_worktrees(repo: &Path) -> HashMap<PathBuf, String> {
    let (code, output) = git(&["worktree", "list", "--porcelain"], repo);
    if code != 0 {
        return HashMap::new();
    }
    let mut entries = HashMap::new();
    let mut current: Option<PathBuf> = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            let path = PathBuf::from(rest);
            let resolved = path.canonicalize().unwrap_or(path);
            current = Some(resolved.clone());
            entries.entry(resolved).or_insert_with(String::new);
        } else if let Some(rest) = line.strip_prefix("branch ") {
            if let Some(path) = &current {
                entries.insert(
                    path.clone(),
                    rest.replacen("refs/heads/", "", 1).to_string(),
                );
            }
        }
    }
    entries
}

/// Resolve a path as far as it exists on disk.
///
/// Existing paths are canonicalised (so a recorded path and the derived one
/// compare equal however they are spelled); a path whose folder was erased is
/// resolved through its closest existing ancestor, which is enough to match
/// the registration git still holds for it.
fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    let mut missing: Vec<OsString> = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(mut resolved) = parent.canonicalize() {
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

/// Directory holding this project's worktrees.
pub fn worktree_base(project: &Project, paths: &AppPaths) -> PathBuf {
    let custom = project.worktree_root.trim();
    if !custom.is_empty() {
        return crate::config::expand_tilde(custom);
    }
    let key = if project.key.trim().is_empty() {
        "proj".to_string()
    } else {
        project.key.to_lowercase()
    };
    paths.worktrees().join(key)
}

pub fn worktree_path(project: &Project, paths: &AppPaths, code: &str) -> PathBuf {
    worktree_base(project, paths).join(slugify_code(code))
}

/// One creation lock per repository: `git worktree add` mutates shared
/// metadata, so parallel ticket execution must not race on the git locks.
fn repo_lock(repo: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = repo
        .canonicalize()
        .unwrap_or_else(|_| repo.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut guard = locks.lock().expect("worktree lock map poisoned");
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Create (or reuse) the worktree dedicated to `code` in `project`.
///
/// `base` is the branch the ticket branch starts from (typically the parent
/// ticket's branch, so a child inherits its parents' work); it falls back to
/// the project default branch, then to `HEAD`.
pub fn ensure_worktree(
    project: &Project,
    paths: &AppPaths,
    code: &str,
    base: Option<&str>,
    language: Language,
) -> Result<WorktreeInfo, WorktreeError> {
    let repo = crate::config::expand_tilde(&project.path);
    let lock = repo_lock(&repo);
    let _guard = lock.lock().expect("worktree lock poisoned");
    ensure_worktree_locked(project, paths, &repo, code, base, language)
}

fn ensure_worktree_locked(
    project: &Project,
    paths: &AppPaths,
    repo: &Path,
    code: &str,
    base: Option<&str>,
    language: Language,
) -> Result<WorktreeInfo, WorktreeError> {
    if !is_repository(repo) {
        return Err(WorktreeError::new(t(
            language,
            "error.not_git",
            &[("path", &repo.display().to_string())],
        )));
    }
    if !has_commits(repo) {
        return Err(WorktreeError::new(t(
            language,
            "error.no_commit",
            &[("path", &repo.display().to_string())],
        )));
    }
    let _ = git(&["worktree", "prune"], repo);

    let path = worktree_path(project, paths, code);
    let path = path.canonicalize().unwrap_or(path);
    let branch = branch_for(code);
    let registered = registered_worktrees(repo);
    if let Some(existing) = registered.get(&path) {
        return Ok(WorktreeInfo {
            path,
            branch: if existing.is_empty() {
                branch
            } else {
                existing.clone()
            },
            created: false,
        });
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            WorktreeError::new(t(
                language,
                "error.mkdir",
                &[
                    ("path", &parent.display().to_string()),
                    ("error", &error.to_string()),
                ],
            ))
        })?;
    }
    if path.exists() {
        // A real worktree has a `.git` *file* at its root: that is the only
        // leftover we may delete, never an arbitrary user directory.
        if path.is_dir() && path.join(".git").is_file() {
            std::fs::remove_dir_all(&path).map_err(|error| {
                WorktreeError::new(t(
                    language,
                    "error.cleanup",
                    &[
                        ("path", &path.display().to_string()),
                        ("error", &error.to_string()),
                    ],
                ))
            })?;
        } else if path.is_dir()
            && std::fs::read_dir(&path)
                .map(|mut i| i.next().is_none())
                .unwrap_or(false)
        {
            std::fs::remove_dir(&path).map_err(|_| {
                WorktreeError::new(t(
                    language,
                    "error.leftover",
                    &[("path", &path.display().to_string())],
                ))
            })?;
        } else {
            return Err(WorktreeError::new(t(
                language,
                "error.existing_file",
                &[("path", &path.display().to_string())],
            )));
        }
    }

    let path_string = path.display().to_string();
    let args: Vec<String> = if branch_exists(repo, &branch) {
        vec![
            "worktree".into(),
            "add".into(),
            path_string.clone(),
            branch.clone(),
        ]
    } else {
        let mut start = base.unwrap_or("").trim().to_string();
        if start.is_empty() || !branch_exists(repo, &start) {
            start = project.default_branch.trim().to_string();
        }
        if start.is_empty() || !branch_exists(repo, &start) {
            start = "HEAD".to_string();
        }
        vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.clone(),
            path_string,
            start,
        ]
    };
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code_result, output) = git(&arg_refs, repo);
    if code_result != 0 {
        return Err(WorktreeError::new(if output.is_empty() {
            t(
                language,
                "error.worktree_add",
                &[("path", &path.display().to_string())],
            )
        } else {
            output
        }));
    }
    Ok(WorktreeInfo {
        path,
        branch,
        created: true,
    })
}

pub fn remove_worktree(
    project: &Project,
    path: &Path,
    language: Language,
) -> Result<(), WorktreeError> {
    let repo = crate::config::expand_tilde(&project.path);
    if !is_repository(&repo) {
        return Err(WorktreeError::new(t(
            language,
            "error.not_git",
            &[("path", &repo.display().to_string())],
        )));
    }
    let target = crate::config::expand_tilde(&path.to_string_lossy());
    if !target.exists() {
        let _ = git(&["worktree", "prune"], &repo);
        return Ok(());
    }
    // Only a worktree registered on this repository may be force-removed:
    // the path can come from the database, never trust it blindly.
    let resolved = target.canonicalize().unwrap_or(target.clone());
    if !registered_worktrees(&repo).contains_key(&resolved) {
        return Err(WorktreeError::new(t(
            language,
            "error.not_a_worktree",
            &[("path", &target.display().to_string())],
        )));
    }
    let target_string = target.display().to_string();
    let (code, output) = git(&["worktree", "remove", "--force", &target_string], &repo);
    if code != 0 {
        return Err(WorktreeError::new(output));
    }
    let _ = git(&["worktree", "prune"], &repo);
    Ok(())
}

/// Remove the checkout of a ticket, whatever state it is in.
///
/// `recorded_path` is the path remembered in the database (a ticket row): it
/// may be empty, stale, or point at a folder git no longer registers as a
/// worktree (an orphan checkout). Both it and the path derived from `code` are
/// considered, so deleting a ticket never leaves a worktree behind.
///
/// Returns `Ok(true)` when a checkout was actually deleted and `Ok(false)`
/// when there was nothing to remove. Only a directory git registers on this
/// repository, or one holding a `.git` *file* (a worktree root), is ever
/// deleted: an arbitrary folder is left untouched, and so is the project's
/// main working tree. The `cascade/<code>` branch is always kept, so no ticket
/// work is lost.
pub fn remove_ticket_worktree(
    project: &Project,
    paths: &AppPaths,
    code: &str,
    recorded_path: &str,
    language: Language,
) -> Result<bool, WorktreeError> {
    let repo = crate::config::expand_tilde(&project.path);
    // A ticket of a non-git project — or of one whose repository vanished —
    // must stay deletable: there is no git metadata to reconcile.
    if !is_repository(&repo) {
        return Ok(false);
    }
    // `git worktree remove/prune` mutates shared metadata: never race a
    // parallel `ensure_worktree` on the same repository.
    let lock = repo_lock(&repo);
    let _guard = lock.lock().expect("worktree lock poisoned");
    // The main working tree is listed by `git worktree list`, yet git refuses
    // to remove it: a candidate resolving there must be skipped, not fail the
    // whole ticket deletion.
    let repo_root = repo.canonicalize().unwrap_or_else(|_| repo.clone());

    let mut candidates: Vec<PathBuf> = Vec::new();
    let recorded = recorded_path.trim();
    if !recorded.is_empty() {
        candidates.push(crate::config::expand_tilde(recorded));
    }
    candidates.push(worktree_path(project, paths, code));

    // Registered checkouts, normalised the same way as the candidates so an
    // erased folder still matches the registration git remembers.
    let registered: Vec<PathBuf> = registered_worktrees(&repo)
        .keys()
        .map(|path| resolve_path(path))
        .collect();

    let mut handled: Vec<PathBuf> = Vec::new();
    let mut removed = false;
    let mut stale_registration = false;
    for candidate in candidates {
        // Canonicalise what exists, compare raw paths otherwise: a recorded
        // path and the derived one may name the same folder differently.
        let path = resolve_path(&candidate);
        if path == repo_root {
            continue;
        }
        if handled.contains(&path) {
            continue;
        }
        handled.push(path.clone());
        let is_registered = registered.contains(&path);
        // Absent (or replaced by a plain file): nothing to delete.
        if !path.is_dir() {
            // Git may still hold a phantom registration (and the branch lock
            // it implies) for a folder deleted without `worktree remove`.
            stale_registration |= is_registered;
            continue;
        }
        if is_registered {
            let target = path.display().to_string();
            let (status, output) = git(&["worktree", "remove", "--force", &target], &repo);
            if status != 0 {
                // Refuse the deletion rather than leave a live checkout behind.
                return Err(WorktreeError::new(if output.is_empty() {
                    t(language, "error.worktree_remove", &[])
                } else {
                    output
                }));
            }
            let _ = git(&["worktree", "prune"], &repo);
            removed = true;
        } else if path.join(".git").is_file() {
            // Orphan checkout: git forgot it, but the folder is still a
            // worktree root (`.git` is a file pointing back at the repo).
            std::fs::remove_dir_all(&path).map_err(|error| {
                WorktreeError::new(t(
                    language,
                    "error.cleanup",
                    &[
                        ("path", &path.display().to_string()),
                        ("error", &error.to_string()),
                    ],
                ))
            })?;
            let _ = git(&["worktree", "prune"], &repo);
            removed = true;
        }
        // Anything else is a user directory: never delete it.
    }
    if stale_registration {
        // No folder to delete, but the worktree metadata must go: otherwise
        // the branch stays locked and a later `ensure_worktree` sees a
        // phantom checkout.
        let _ = git(&["worktree", "prune"], &repo);
    }
    Ok(removed)
}

/// Best-effort removal of the project's default worktree base folder.
///
/// Only an **empty** directory located under `paths.worktrees()` may be
/// removed (paths are compared canonicalised); a custom `worktree_root`
/// defined on the project is never touched, wherever it points. Callers that
/// also delete the checkouts must do so first, otherwise the base is not empty.
pub fn prune_worktree_base(project: &Project, paths: &AppPaths) {
    if !project.worktree_root.trim().is_empty() {
        return;
    }
    let base = worktree_base(project, paths);
    let floor = paths.worktrees();
    let (Ok(base), Ok(floor)) = (base.canonicalize(), floor.canonicalize()) else {
        return;
    };
    if !base.starts_with(&floor) || base == floor {
        return;
    }
    let is_empty = std::fs::read_dir(&base)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false);
    if is_empty {
        let _ = std::fs::remove_dir(&base);
    }
}

pub fn list_worktrees(project: &Project) -> Vec<WorktreeInfo> {
    let repo = crate::config::expand_tilde(&project.path);
    let root = repo.canonicalize().unwrap_or(repo);
    let mut entries: Vec<WorktreeInfo> = registered_worktrees(&root)
        .into_iter()
        .filter(|(path, _)| *path != root)
        .map(|(path, branch)| WorktreeInfo {
            path,
            branch,
            created: false,
        })
        .collect();
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugifies_ticket_codes() {
        assert_eq!(slugify_code("CASC-12"), "casc-12");
        assert_eq!(slugify_code(" API/3 "), "api-3");
        assert_eq!(slugify_code(""), "ticket");
        assert_eq!(branch_for("DEMO-4"), "cascade/demo-4");
    }

    #[test]
    fn creates_and_reuses_a_worktree() {
        let root = std::env::temp_dir().join(format!("cascade-wt-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repository(&repo, Language::En).unwrap();
        assert!(is_repository(&repo));

        let paths = AppPaths {
            home: root.join("home"),
        };
        let project = Project {
            key: "TEST".into(),
            name: "Test".into(),
            path: repo.display().to_string(),
            default_branch: default_branch(&repo),
            ..Default::default()
        };
        let info = ensure_worktree(&project, &paths, "TEST-1", None, Language::En).unwrap();
        assert!(info.created);
        assert!(info.path.join(".git").is_file());
        assert_eq!(info.branch, "cascade/test-1");

        let again = ensure_worktree(&project, &paths, "TEST-1", None, Language::En).unwrap();
        assert!(!again.created);
        assert_eq!(again.branch, "cascade/test-1");
        assert_eq!(list_worktrees(&project).len(), 1);

        let _ = std::fs::remove_dir_all(root);
    }

    /// Repository + project + paths under a throwaway directory.
    fn scratch_project() -> (PathBuf, Project, AppPaths) {
        let root = std::env::temp_dir().join(format!("cascade-wt-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("scratch repository");
        init_repository(&repo, Language::En).expect("initialise repository");
        let paths = AppPaths {
            home: root.join("home"),
        };
        let project = Project {
            key: "TEST".into(),
            name: "Test".into(),
            path: repo.display().to_string(),
            default_branch: default_branch(&repo),
            ..Default::default()
        };
        (root, project, paths)
    }

    fn repo_of(project: &Project) -> PathBuf {
        PathBuf::from(project.path.as_str())
    }

    #[test]
    fn removes_a_ticket_worktree_and_keeps_its_branch() {
        let (root, project, paths) = scratch_project();
        let info = ensure_worktree(&project, &paths, "TEST-1", None, Language::En)
            .expect("create the ticket worktree");
        let recorded = info.path.display().to_string();
        assert!(info.path.join(".git").is_file());

        let removed = remove_ticket_worktree(&project, &paths, "TEST-1", &recorded, Language::En)
            .expect("remove the ticket worktree");
        assert!(removed, "the checkout was there and must be deleted");
        assert!(!info.path.exists(), "the checkout folder is gone");
        assert!(
            list_worktrees(&project).is_empty(),
            "git no longer registers the checkout"
        );
        assert!(
            branch_exists(&repo_of(&project), "cascade/test-1"),
            "removing a worktree must never delete its branch"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn removing_twice_is_a_no_op() {
        let (root, project, paths) = scratch_project();
        let info = ensure_worktree(&project, &paths, "TEST-2", None, Language::En)
            .expect("create the ticket worktree");
        let recorded = info.path.display().to_string();
        assert!(
            remove_ticket_worktree(&project, &paths, "TEST-2", &recorded, Language::En)
                .expect("first removal")
        );

        let removed = remove_ticket_worktree(&project, &paths, "TEST-2", &recorded, Language::En)
            .expect("second removal must not fail");
        assert!(!removed, "nothing left to remove");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ignores_a_registered_path_whose_folder_is_gone() {
        let (root, project, paths) = scratch_project();
        let info = ensure_worktree(&project, &paths, "TEST-3", None, Language::En)
            .expect("create the ticket worktree");
        let recorded = info.path.display().to_string();
        std::fs::remove_dir_all(&info.path).expect("erase the checkout by hand");
        assert!(!info.path.exists());

        let removed = remove_ticket_worktree(&project, &paths, "TEST-3", &recorded, Language::En)
            .expect("a stale registration is not an error");
        assert!(!removed, "there was no folder left to delete");

        // The phantom registration must be pruned: otherwise git keeps the
        // branch locked and a later `ensure_worktree` believes the checkout
        // still exists.
        let (status, output) = git(&["worktree", "list", "--porcelain"], &repo_of(&project));
        assert_eq!(status, 0);
        assert!(
            !output.contains(recorded.as_str()),
            "git must forget the erased checkout, got: {output}"
        );
        assert_eq!(
            output
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1,
            "only the main working tree may remain registered, got: {output}"
        );
        assert!(
            branch_exists(&repo_of(&project), "cascade/test-3"),
            "pruning the worktree metadata keeps the branch"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn never_removes_the_project_root() {
        let (root, project, paths) = scratch_project();
        let repo = repo_of(&project);
        let recorded = repo.display().to_string();

        let removed = remove_ticket_worktree(&project, &paths, "ROOT-1", &recorded, Language::En)
            .expect("git refuses to remove the main working tree: this is not an error");
        assert!(!removed, "there is no ticket checkout to delete");
        assert!(
            repo.join(".git").is_dir(),
            "the project repository is left untouched"
        );
        assert!(repo.is_dir());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn never_deletes_a_directory_that_is_not_a_worktree() {
        let (root, project, paths) = scratch_project();
        let stray = root.join("stray");
        std::fs::create_dir_all(&stray).expect("create the stray folder");
        std::fs::write(stray.join("keep.txt"), "keep me").expect("seed the stray folder");

        let removed = remove_ticket_worktree(
            &project,
            &paths,
            "TEST-4",
            &stray.display().to_string(),
            Language::En,
        )
        .expect("a plain folder is not an error");
        assert!(!removed, "a plain folder is never reported as removed");
        assert!(stray.join("keep.txt").is_file(), "its content is intact");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn removes_an_orphan_checkout_git_forgot() {
        let (root, project, paths) = scratch_project();
        // A worktree root always holds a `.git` *file*: recreate one that git
        // no longer lists, the exact leftover of a crashed deletion.
        let orphan = worktree_path(&project, &paths, "TEST-5");
        std::fs::create_dir_all(&orphan).expect("create the orphan checkout");
        std::fs::write(orphan.join(".git"), "gitdir: nowhere\n").expect("seed the .git file");
        assert!(!registered_worktrees(&repo_of(&project)).contains_key(&orphan));

        let removed = remove_ticket_worktree(&project, &paths, "TEST-5", "", Language::En)
            .expect("remove the orphan checkout");
        assert!(
            removed,
            "an orphan checkout is cleaned through the derived path"
        );
        assert!(!orphan.exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_non_git_project_stays_deletable() {
        let root = std::env::temp_dir().join(format!("cascade-wt-{}", uuid::Uuid::new_v4()));
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).expect("create a plain folder");
        let paths = AppPaths {
            home: root.join("home"),
        };
        let project = Project {
            key: "PLAIN".into(),
            name: "Plain".into(),
            path: plain.display().to_string(),
            ..Default::default()
        };

        let removed = remove_ticket_worktree(&project, &paths, "PLAIN-1", "", Language::En)
            .expect("a non-git project must not fail the ticket deletion");
        assert!(!removed, "there is no worktree metadata to reconcile");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prunes_only_an_empty_default_worktree_base() {
        let (root, mut project, paths) = scratch_project();
        std::fs::create_dir_all(paths.worktrees()).expect("create the worktree floor");
        let base = worktree_base(&project, &paths);
        std::fs::create_dir_all(&base).expect("create the worktree base");

        prune_worktree_base(&project, &paths);
        assert!(!base.exists(), "an empty base is removed");

        std::fs::create_dir_all(base.join("keep")).expect("recreate a non-empty base");
        prune_worktree_base(&project, &paths);
        assert!(base.exists(), "a non-empty base is kept");
        std::fs::remove_dir_all(&base).expect("clean the base");

        let custom = root.join("custom-worktrees");
        std::fs::create_dir_all(&custom).expect("create the custom root");
        project.worktree_root = custom.display().to_string();
        prune_worktree_base(&project, &paths);
        assert!(custom.exists(), "a custom worktree_root is never touched");

        let _ = std::fs::remove_dir_all(root);
    }
}
