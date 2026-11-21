//! Pull request lifecycle: commit, push, `gh pr create/list/merge` and the
//! local fallback used when `gh` or a git remote is unavailable.
//!
//! Every git/gh invocation goes through [`run`] (captured output, hard
//! timeout) so a hung credential prompt can never block a worker forever.
//! Failures raise [`PrError`] whose message is meant for the agent console.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::AppPaths;
use crate::models::{PrState, Project};
use crate::worktrees::{self, git};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
/// The Reviewer agent gets a bounded diff: enough context, never a flood.
pub const MAX_DIFF_CHARS: usize = 8_000;
const MAX_MESSAGE_CHARS: usize = 1_200;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct PrError(pub String);

impl PrError {
    fn new(message: impl Into<String>) -> PrError {
        PrError(message.into())
    }
}

/// GitHub pull requests when `gh` + a remote are available, local git merges
/// otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrMode {
    Github,
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub url: String,
    pub number: Option<i64>,
    pub state: PrState,
}

impl PullRequest {
    fn local() -> PullRequest {
        PullRequest {
            url: String::new(),
            number: None,
            state: PrState::Open,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PublishOutcome {
    pub commit_sha: Option<String>,
    pub pushed: bool,
    pub pr: Option<PullRequest>,
    pub mode: PrMode,
    /// Why no GitHub PR was created (missing `gh`, no remote, push refused…).
    pub skipped_reason: Option<String>,
    /// An already-open PR for this branch was reused instead of created.
    pub reused: bool,
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// Run a command, capturing stdout+stderr, with a hard timeout.
fn run(program: &str, args: &[&str], cwd: &Path) -> (i32, String) {
    let mut child = match Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        // 127 = command not found, the caller treats it as "unavailable".
        Err(error) => return (127, error.to_string()),
    };
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (124, "command timed out".to_string());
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

fn repo_root(project: &Project) -> PathBuf {
    crate::config::expand_tilde(&project.path)
}

/// `gh --version` exits 0 when the GitHub CLI is installed.
pub fn gh_available() -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    run("gh", &["--version"], &cwd).0 == 0
}

/// The repository has a remote named `origin`.
pub fn has_remote(repo: &Path) -> bool {
    let (code, output) = git(&["remote"], repo);
    code == 0 && output.lines().any(|line| line.trim() == "origin")
}

pub fn has_uncommitted_changes(worktree: &Path) -> bool {
    let (code, output) = git(&["status", "--porcelain"], worktree);
    code == 0 && !output.trim().is_empty()
}

fn commits_ahead(worktree: &Path, base: &str) -> i64 {
    let base = base.trim();
    if !base.is_empty() && worktrees::branch_exists(worktree, base) {
        let (code, output) = git(&["rev-list", "--count", &format!("{base}..HEAD")], worktree);
        if code == 0 {
            return output.trim().parse().unwrap_or(0);
        }
    }
    // Unknown base: assume there is something worth publishing.
    1
}

/// Stage and commit every workspace change. A "nothing to commit" race is not
/// an error: it simply yields `None`.
pub fn commit_all(worktree: &Path, message: &str) -> Result<Option<String>, PrError> {
    let (code, output) = git(&["add", "-A"], worktree);
    if code != 0 {
        return Err(PrError::new(format!(
            "git add failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    let (code, output) = git(
        &[
            "-c",
            "user.name=Cascade",
            "-c",
            "user.email=cascade@localhost",
            "commit",
            "-m",
            message,
        ],
        worktree,
    );
    if code != 0 {
        if output.contains("nothing to commit") || output.contains("rien à valider") {
            return Ok(None);
        }
        return Err(PrError::new(format!(
            "git commit failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    let (code, output) = git(&["rev-parse", "HEAD"], worktree);
    if code != 0 {
        return Err(PrError::new(format!(
            "git rev-parse failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    Ok(Some(output.trim().to_string()))
}

/// Push the branch to `origin`. `Ok(false)` means there is no remote at all.
pub fn push_branch(worktree: &Path, branch: &str) -> Result<bool, PrError> {
    if !has_remote(worktree) {
        return Ok(false);
    }
    let (code, output) = git(&["push", "-u", "origin", branch], worktree);
    if code != 0 {
        return Err(PrError::new(format!(
            "git push failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    Ok(true)
}

/// Pull the first JSON array out of `text` (gh may mix notices into stderr).
fn json_array(text: &str) -> Option<Vec<serde_json::Value>> {
    if let Ok(parsed) = serde_json::from_str::<Vec<serde_json::Value>>(text) {
        return Some(parsed);
    }
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Vec<serde_json::Value>>(&text[start..=end]).ok()
}

fn state_from_gh(value: &str) -> PrState {
    match value.trim().to_ascii_lowercase().as_str() {
        "merged" => PrState::Merged,
        "closed" => PrState::Closed,
        _ => PrState::Open,
    }
}

/// First `https://…` token of an output (the URL printed by `gh pr create`).
fn find_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.starts_with("https://") || token.starts_with("http://"))
        .map(|token| {
            token
                .trim_matches(|character: char| !character.is_ascii_graphic())
                .to_string()
        })
}

fn number_from_url(url: &str) -> Option<i64> {
    let rest = url.rsplit_once("/pull/")?.1;
    let digits: String = rest
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Reuse the PR already opened for this branch (a relaunch after a rejection
/// must not open a duplicate).
pub fn find_existing_pr(repo: &Path, head: &str) -> Option<PullRequest> {
    if !gh_available() {
        return None;
    }
    let (code, output) = run(
        "gh",
        &[
            "pr",
            "list",
            "--head",
            head,
            "--state",
            "open",
            "--limit",
            "1",
            "--json",
            "number,url,state",
        ],
        repo,
    );
    if code != 0 {
        return None;
    }
    let entry = json_array(&output)?.into_iter().next()?;
    Some(PullRequest {
        url: entry.get("url")?.as_str()?.to_string(),
        number: entry.get("number").and_then(|value| value.as_i64()),
        state: entry
            .get("state")
            .and_then(|value| value.as_str())
            .map(state_from_gh)
            .unwrap_or(PrState::Open),
    })
}

pub fn create_pr(
    repo: &Path,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<PullRequest, PrError> {
    let (code, output) = run(
        "gh",
        &[
            "pr", "create", "--head", head, "--base", base, "--title", title, "--body", body,
        ],
        repo,
    );
    if code != 0 {
        return Err(PrError::new(format!(
            "gh pr create failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    let url = find_url(&output).ok_or_else(|| {
        PrError::new(format!(
            "gh pr create returned no URL: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        ))
    })?;
    Ok(PullRequest {
        number: number_from_url(&url),
        url,
        state: PrState::Open,
    })
}

/// Squash-merge through GitHub. The PR is usually merged by the remote, so the
/// stale local branch is not touched here.
pub fn merge_pr(repo: &Path, pr: &PullRequest) -> Result<(), PrError> {
    let Some(number) = pr.number else {
        return Err(PrError::new("pull request has no number"));
    };
    let number = number.to_string();
    let (code, output) = run("gh", &["pr", "merge", &number, "--squash"], repo);
    if code != 0 {
        return Err(PrError::new(format!(
            "gh pr merge failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    Ok(())
}

/// `git merge --no-ff` in the main repository, with a guaranteed abort on
/// conflict so the working tree is never left half-merged.
pub fn merge_local(repo: &Path, branch: &str, base: &str) -> Result<(), PrError> {
    if branch.trim().is_empty() {
        return Err(PrError::new("ticket has no branch to merge"));
    }
    if !worktrees::branch_exists(repo, branch) {
        return Err(PrError::new(format!("branch {branch} does not exist")));
    }
    let base = base.trim();
    if !base.is_empty() {
        let (_, current) = git(&["symbolic-ref", "--quiet", "--short", "HEAD"], repo);
        let current = current.trim();
        if current != base {
            if !worktrees::branch_exists(repo, base) {
                return Err(PrError::new(format!("base branch {base} does not exist")));
            }
            let (code, output) = git(&["checkout", base], repo);
            if code != 0 {
                return Err(PrError::new(format!(
                    "git checkout {base} failed: {}",
                    truncate(&output, MAX_MESSAGE_CHARS)
                )));
            }
        }
    }
    let (code, output) = git(&["merge", "--no-ff", "--no-edit", branch], repo);
    if code != 0 {
        let _ = git(&["merge", "--abort"], repo);
        return Err(PrError::new(format!(
            "git merge failed: {}",
            truncate(&output, MAX_MESSAGE_CHARS)
        )));
    }
    Ok(())
}

/// Diff the ticket branch against its creation point, bounded for the agent.
pub fn review_diff(worktree: &Path, base_branch: &str) -> String {
    let base = base_branch.trim();
    let base = if base.is_empty() { "HEAD" } else { base };
    let (code, output) = git(&["merge-base", base, "HEAD"], worktree);
    if code != 0 {
        return String::new();
    }
    let merge_base = output.trim().to_string();
    if merge_base.is_empty() {
        return String::new();
    }
    let range = format!("{merge_base}..HEAD");
    let (stat_code, stat) = git(&["diff", "--stat", &range], worktree);
    let (patch_code, patch) = git(&["diff", &range], worktree);
    if stat_code != 0 && patch_code != 0 {
        return String::new();
    }
    let mut body = String::new();
    if stat_code == 0 && !stat.trim().is_empty() {
        body.push_str(stat.trim());
        body.push_str("\n\n");
    }
    if patch_code == 0 {
        body.push_str(patch.trim());
    }
    let body = body.trim().to_string();
    if body.chars().count() > MAX_DIFF_CHARS {
        let mut truncated: String = body.chars().take(MAX_DIFF_CHARS).collect();
        truncated.push_str("\n… (diff truncated)");
        return truncated;
    }
    body
}

/// Commit → push → create (or reuse) the PR, degrading to local mode whenever
/// GitHub cannot be reached. Errors are technical (console wording is chosen by
/// the caller, which knows the UI language).
pub fn publish(
    project: &Project,
    paths: &AppPaths,
    code: &str,
    branch: &str,
    base_branch: &str,
    title: &str,
    body: &str,
) -> Result<PublishOutcome, PrError> {
    let repo = repo_root(project);
    let worktree = worktrees::worktree_path(project, paths, code);
    if !worktree.is_dir() {
        return Err(PrError::new(format!(
            "worktree {} is missing",
            worktree.display()
        )));
    }
    let branch = if branch.trim().is_empty() {
        worktrees::branch_for(code)
    } else {
        branch.trim().to_string()
    };
    let review_base = if base_branch.trim().is_empty() {
        project.default_branch.trim().to_string()
    } else {
        base_branch.trim().to_string()
    };

    let mut outcome = PublishOutcome {
        commit_sha: None,
        pushed: false,
        pr: None,
        mode: PrMode::Local,
        skipped_reason: None,
        reused: false,
    };

    let subject = format!("{code}: {title}");
    if has_uncommitted_changes(&worktree) {
        outcome.commit_sha = commit_all(&worktree, &subject)?;
    }
    if outcome.commit_sha.is_none() && commits_ahead(&worktree, &review_base) == 0 {
        outcome.skipped_reason = Some("no-changes".to_string());
        return Ok(outcome);
    }

    let pr_base = if project.default_branch.trim().is_empty() {
        review_base.clone()
    } else {
        project.default_branch.trim().to_string()
    };

    if !gh_available() {
        outcome.skipped_reason = Some("gh-unavailable".to_string());
        outcome.pr = Some(PullRequest::local());
        return Ok(outcome);
    }
    if !has_remote(&repo) {
        outcome.skipped_reason = Some("no-remote".to_string());
        outcome.pr = Some(PullRequest::local());
        return Ok(outcome);
    }

    match push_branch(&worktree, &branch) {
        Ok(true) => outcome.pushed = true,
        Ok(false) => {
            outcome.skipped_reason = Some("no-remote".to_string());
            outcome.pr = Some(PullRequest::local());
            return Ok(outcome);
        }
        Err(error) => {
            outcome.skipped_reason = Some(format!("push-failed: {error}"));
            outcome.pr = Some(PullRequest::local());
            return Ok(outcome);
        }
    }

    if let Some(existing) = find_existing_pr(&repo, &branch) {
        if existing.state == PrState::Open {
            outcome.mode = PrMode::Github;
            outcome.pr = Some(existing);
            outcome.reused = true;
            return Ok(outcome);
        }
    }
    // A closed PR for the same branch must not block a fresh one: fall through
    // to `gh pr create` (which opens a new PR for the same head).
    match create_pr(&repo, &branch, &pr_base, &subject, body) {
        Ok(pr) => {
            outcome.mode = PrMode::Github;
            outcome.pr = Some(pr);
        }
        Err(error) => {
            outcome.skipped_reason = Some(format!("create-failed: {error}"));
            outcome.pr = Some(PullRequest::local());
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    fn scratch_repo(name: &str) -> (PathBuf, String) {
        let root = std::env::temp_dir().join(format!("cascade-pr-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        worktrees::init_repository(&root, Language::En).unwrap();
        let base = worktrees::default_branch(&root);
        (root, base)
    }

    fn commit_file(repo: &Path, path: &str, content: &str, message: &str) {
        let file = repo.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&file, content).unwrap();
        let (code, output) = git(&["add", "-A"], repo);
        assert_eq!(code, 0, "git add: {output}");
        let (code, output) = git(
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@localhost",
                "commit",
                "-m",
                message,
            ],
            repo,
        );
        assert_eq!(code, 0, "git commit: {output}");
    }

    #[test]
    fn commits_and_pushes_without_a_remote() {
        let (repo, _base) = scratch_repo("commit");
        std::fs::write(repo.join("work.txt"), "hello\n").unwrap();
        assert!(has_uncommitted_changes(&repo));
        let sha = commit_all(&repo, "T-1: work").unwrap().unwrap();
        assert_eq!(sha.len(), 40);
        assert!(!has_uncommitted_changes(&repo));
        // No remote configured: the branch cannot be pushed.
        assert!(!push_branch(&repo, "cascade/t-1").unwrap());
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn finds_no_pull_request_for_an_unknown_branch() {
        let (repo, _base) = scratch_repo("lookup");
        assert!(find_existing_pr(&repo, "cascade/never-opened").is_none());
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn merges_a_branch_locally() {
        let (repo, base) = scratch_repo("merge");
        let (code, output) = git(&["checkout", "-b", "cascade/t-1"], &repo);
        assert_eq!(code, 0, "{output}");
        commit_file(&repo, "feature.txt", "feature\n", "T-1: feature");
        let (code, output) = git(&["checkout", &base], &repo);
        assert_eq!(code, 0, "{output}");
        assert!(!repo.join("feature.txt").exists());
        merge_local(&repo, "cascade/t-1", &base).unwrap();
        assert!(repo.join("feature.txt").is_file());
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn aborts_a_conflicting_local_merge() {
        let (repo, base) = scratch_repo("conflict");
        commit_file(&repo, "shared.txt", "one\n", "base");
        let (code, output) = git(&["checkout", "-b", "cascade/t-1"], &repo);
        assert_eq!(code, 0, "{output}");
        commit_file(&repo, "shared.txt", "branch\n", "branch side");
        let (code, output) = git(&["checkout", &base], &repo);
        assert_eq!(code, 0, "{output}");
        commit_file(&repo, "shared.txt", "base\n", "base side");

        let error = merge_local(&repo, "cascade/t-1", &base).unwrap_err();
        assert!(!error.0.is_empty());
        // The repository was restored: no merge in progress, tree clean.
        assert!(!repo.join(".git").join("MERGE_HEAD").exists());
        assert!(!has_uncommitted_changes(&repo));
        let content = std::fs::read_to_string(repo.join("shared.txt")).unwrap();
        assert_eq!(content, "base\n");
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn review_diff_is_based_on_the_merge_base_and_truncated() {
        let (repo, base) = scratch_repo("diff");
        let (code, output) = git(&["checkout", "-b", "cascade/t-1"], &repo);
        assert_eq!(code, 0, "{output}");
        let big = "line of reviewable content\n".repeat(2_000);
        commit_file(&repo, "big.txt", &big, "T-1: big change");
        let diff = review_diff(&repo, &base);
        assert!(diff.contains("big.txt"), "diff: {diff}");
        assert!(diff.chars().count() <= MAX_DIFF_CHARS + 32);
        assert!(diff.contains("truncated"));
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn publish_commits_then_degrades_to_local_mode() {
        let (repo, base) = scratch_repo("publish");
        let root = repo.parent().unwrap().to_path_buf();
        let paths = AppPaths {
            home: root.join("home"),
        };
        let project = Project {
            id: 1,
            key: "PUB".into(),
            name: "Publish".into(),
            path: repo.display().to_string(),
            default_branch: base.clone(),
            ..Default::default()
        };
        let info =
            worktrees::ensure_worktree(&project, &paths, "PUB-1", None, Language::En).unwrap();

        // Nothing changed yet: no PR, explicit reason.
        let outcome = publish(
            &project,
            &paths,
            "PUB-1",
            &info.branch,
            &base,
            "work",
            "body",
        )
        .unwrap();
        assert_eq!(outcome.skipped_reason.as_deref(), Some("no-changes"));
        assert!(outcome.pr.is_none());

        std::fs::write(info.path.join("feature.txt"), "feature\n").unwrap();
        let outcome = publish(
            &project,
            &paths,
            "PUB-1",
            &info.branch,
            &base,
            "work",
            "body",
        )
        .unwrap();
        assert!(outcome.commit_sha.is_some());
        assert_eq!(outcome.mode, PrMode::Local);
        assert_eq!(outcome.skipped_reason.as_deref(), Some("no-remote"));
        assert_eq!(outcome.pr.as_ref().unwrap().state, PrState::Open);
        assert!(!has_uncommitted_changes(&info.path));
        let (code, subject) = git(&["log", "-1", "--format=%s"], &info.path);
        assert_eq!(code, 0);
        assert_eq!(subject.trim(), "PUB-1: work");

        // Relaunch after a rejection: same branch, still one open (local) PR.
        let again = publish(
            &project,
            &paths,
            "PUB-1",
            &info.branch,
            &base,
            "work",
            "body",
        )
        .unwrap();
        assert_eq!(again.skipped_reason.as_deref(), Some("no-remote"));
        assert!(again.pr.is_some());
        let (code, count) = git(
            &["rev-list", "--count", &format!("{base}..{}", info.branch)],
            &repo,
        );
        assert_eq!(code, 0);
        assert_eq!(count.trim(), "1");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parses_urls_and_numbers() {
        assert_eq!(
            number_from_url("https://github.com/acme/repo/pull/42"),
            Some(42)
        );
        assert_eq!(number_from_url("https://example.com"), None);
        assert_eq!(
            find_url("Creating pull request\nhttps://github.com/a/b/pull/7\n").as_deref(),
            Some("https://github.com/a/b/pull/7")
        );
    }
}
