//! Cascade agents: deterministic dry-run implementations and the real LLM
//! tool-calling loop.
//!
//! Agents are synchronous (they run on a worker thread of the orchestrator):
//! they emit log lines through a callback, never touch the UI, and return an
//! [`AgentResult`] persisted by the caller.

pub mod harness;
pub mod model_catalog;
pub mod planner;
pub mod tools;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::i18n::{t, Language};
use crate::models::{ReviewVerdict, Role};

pub use tools::{file_tree, AgentContext, ParentContext};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AgentResult {
    pub success: bool,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub error: Option<String>,
}

impl AgentResult {
    pub fn ok(summary: impl Into<String>) -> AgentResult {
        AgentResult {
            success: true,
            summary: summary.into(),
            changed_files: Vec::new(),
            error: None,
        }
    }

    pub fn failed(error: impl Into<String>) -> AgentResult {
        AgentResult {
            success: false,
            summary: String::new(),
            changed_files: Vec::new(),
            error: Some(error.into()),
        }
    }
}

/// Log sink used by every agent (`level`, `message`).
pub type Emit<'a> = &'a dyn Fn(&str, &str);

/// Run one agent for a ticket. `emit` receives the live console lines.
///
/// Two execution paths: the deterministic Dry-Run simulation (forced
/// explicitly or when no harness is installed), and the external harness CLI
/// (Claude Code, Hermes, Pi, OpenCode, custom).
pub fn run_agent(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
) -> AgentResult {
    run_agent_observed(role, config, context, emit, None)
}

/// Same run, with the live progress of a real harness forwarded to `observe`.
///
/// `observe` is only called by the harness path (at most every 400 ms and once
/// at the end). The Dry-Run simulation emits no tick: every simulated step is
/// already a log line, and the orchestrator counts its steps from that stream —
/// a second, coarser counter on top of it would only make the card jump.
pub fn run_agent_observed(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
    observe: Option<&dyn Fn(&harness::HarnessTick)>,
) -> AgentResult {
    if !context.workspace.exists() {
        emit(
            "error",
            &t(
                context.language,
                "agent.workspace_missing",
                &[("path", &context.workspace.display().to_string())],
            ),
        );
        return AgentResult::failed(t(context.language, "agent.workspace_error", &[]));
    }
    let result = if config.effective_dry_run() {
        match role {
            Role::Reviewer => dry_review(context, emit),
            Role::Orchestrator => dry_orchestrator(context, emit),
            Role::Architect | Role::Implementer => dry_dev(role, context, emit),
        }
    } else {
        harness_agent(role, config, context, emit, observe)
    };
    let mut files = result.changed_files.clone();
    files.sort();
    files.dedup();
    AgentResult {
        changed_files: files,
        ..result
    }
}

/// Delegate the run to the configured coding-agent CLI.
fn harness_agent(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
    observe: Option<&dyn Fn(&harness::HarnessTick)>,
) -> AgentResult {
    let prompt = format!(
        "{}\n\n{}",
        system_prompt(role),
        initial_prompt(role, context)
    );
    let run = harness::run_prompt_observed(
        config,
        &context.workspace,
        &prompt,
        harness::HarnessMode::Execute,
        role,
        context.language,
        emit,
        observe,
    );
    if !run.ok {
        return AgentResult::failed(
            run.error
                .unwrap_or_else(|| t(context.language, "harness.failed_short", &[])),
        );
    }
    AgentResult {
        success: true,
        summary: extract_summary(&run.output),
        changed_files: harness::changed_files(&context.workspace),
        error: None,
    }
}

// --------------------------------------------------------------------------- //
// Dry-run agents (default until an API key is configured)
// --------------------------------------------------------------------------- //

fn beat(millis: u64) {
    std::thread::sleep(std::time::Duration::from_millis(millis));
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str(" …");
    out
}

/// Detected language of the target repository, used to propose coherent paths.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stack {
    Rust,
    Node,
    Python,
}

fn stack_of(root: &Path) -> Stack {
    if root.join("Cargo.toml").is_file() {
        Stack::Rust
    } else if root.join("package.json").is_file() {
        Stack::Node
    } else {
        Stack::Python
    }
}

impl Stack {
    fn ext(self) -> &'static str {
        match self {
            Stack::Rust => "rs",
            Stack::Node => "ts",
            Stack::Python => "py",
        }
    }
}

fn slug_of(title: &str) -> String {
    let slug: String = title
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(32)
        .collect();
    if slug.is_empty() {
        "module".to_string()
    } else {
        slug
    }
}

/// `(path, action, i18n detail key)` target files derived from the ticket text
/// and the repository's stack (Rust, Node or Python).
pub fn target_files(context: &AgentContext, root: &Path) -> Vec<(String, String, String)> {
    let language = context.language;
    let text = format!("{} {}", context.title, context.intent).to_lowercase();
    let stack = stack_of(root);
    let mut existing = std::collections::HashSet::new();
    collect_files(root, root, &mut existing, 0);
    let slug = slug_of(&context.title);

    let candidates: Vec<(String, &str, &str)> = if [
        "test",
        "quality",
        "qualité",
        "qualite",
        "coverage",
        "couverture",
        "pytest",
    ]
    .iter()
    .any(|word| text.contains(word))
    {
        match stack {
            Stack::Rust => vec![
                ("tests/integration.rs".into(), "create", "spec.target_test"),
                ("Cargo.toml".into(), "modify", "spec.target_cargo"),
            ],
            Stack::Node => vec![
                (format!("src/{slug}.test.ts"), "create", "spec.target_test"),
                ("package.json".into(), "modify", "spec.target_package"),
            ],
            Stack::Python => vec![
                (
                    "tests/test_integration.py".into(),
                    "create",
                    "spec.target_test",
                ),
                ("tests/conftest.py".into(), "modify", "spec.target_conftest"),
                ("pyproject.toml".into(), "modify", "spec.target_pyproject"),
            ],
        }
    } else if ["document", "doc", "readme", "documentation"]
        .iter()
        .any(|word| text.contains(word))
    {
        vec![
            ("docs/architecture.md".into(), "create", "spec.target_docs"),
            ("README.md".into(), "modify", "spec.target_readme"),
        ]
    } else if [
        "metric",
        "métrique",
        "metrique",
        "prometheus",
        "observability",
        "observabilité",
        "observabilite",
        "endpoint /metrics",
    ]
    .iter()
    .any(|word| text.contains(word))
    {
        match stack {
            Stack::Rust => vec![
                (
                    "src/observability/metrics.rs".into(),
                    "create",
                    "spec.target_metrics",
                ),
                (
                    "src/observability/mod.rs".into(),
                    "create",
                    "spec.target_mod",
                ),
                ("src/main.rs".into(), "modify", "spec.target_entry"),
            ],
            Stack::Node => vec![
                (
                    "src/observability/metrics.ts".into(),
                    "create",
                    "spec.target_metrics",
                ),
                (
                    "src/observability/index.ts".into(),
                    "create",
                    "spec.target_mod",
                ),
                ("src/index.ts".into(), "modify", "spec.target_entry"),
            ],
            Stack::Python => vec![
                (
                    "src/observability/metrics.py".into(),
                    "create",
                    "spec.target_metrics",
                ),
                (
                    "src/observability/__init__.py".into(),
                    "create",
                    "spec.target_metrics_init",
                ),
                ("main.py".into(), "modify", "spec.target_main"),
            ],
        }
    } else if ["cache", "redis", "memory", "mémoire", "memoire"]
        .iter()
        .any(|word| text.contains(word))
    {
        match stack {
            Stack::Rust => vec![
                (
                    "src/cache/redis_cache.rs".into(),
                    "create",
                    "spec.target_cache",
                ),
                (
                    "src/cache/mod.rs".into(),
                    "create",
                    "spec.target_cache_init",
                ),
                (
                    "tests/redis_cache.rs".into(),
                    "create",
                    "spec.target_cache_tests",
                ),
                ("Cargo.toml".into(), "modify", "spec.target_cargo"),
            ],
            Stack::Node => vec![
                (
                    "src/cache/redisCache.ts".into(),
                    "create",
                    "spec.target_cache",
                ),
                (
                    "src/cache/index.ts".into(),
                    "create",
                    "spec.target_cache_init",
                ),
                (
                    "src/cache/redisCache.test.ts".to_string(),
                    "create",
                    "spec.target_cache_tests",
                ),
                ("package.json".into(), "modify", "spec.target_package"),
            ],
            Stack::Python => vec![
                (
                    "src/cache/redis_cache.py".into(),
                    "create",
                    "spec.target_cache",
                ),
                (
                    "src/cache/__init__.py".into(),
                    "create",
                    "spec.target_cache_init",
                ),
                (
                    "tests/test_redis_cache.py".into(),
                    "create",
                    "spec.target_cache_tests",
                ),
                ("config.py".into(), "modify", "spec.target_config"),
            ],
        }
    } else {
        let source = match stack {
            Stack::Rust => format!("src/{slug}.rs"),
            Stack::Node => format!("src/{slug}.ts"),
            Stack::Python => format!("src/{slug}.py"),
        };
        let tests = match stack {
            Stack::Rust => format!("tests/{slug}.rs"),
            Stack::Node => format!("src/{slug}.test.ts"),
            Stack::Python => format!("tests/test_{slug}.py"),
        };
        vec![
            (source, "create", "spec.target_generic"),
            (tests, "create", "spec.target_generic_tests"),
        ]
    };
    let _ = stack.ext();
    candidates
        .into_iter()
        .map(|(path, action, detail_key)| {
            let action = if existing.contains(&path) {
                "modify"
            } else {
                action
            };
            (path, action.to_string(), t(language, detail_key, &[]))
        })
        .collect()
}

fn collect_files(
    root: &Path,
    directory: &Path,
    out: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | "dist" | "build" | ".venv"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out, depth + 1);
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.insert(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

pub(crate) fn detect_stack(root: &Path, language: Language) -> String {
    let markers: [(&str, &str); 7] = [
        ("pyproject.toml", "Python (pyproject/uv)"),
        ("requirements.txt", "Python (pip)"),
        ("package.json", "JavaScript/TypeScript (Node)"),
        ("Cargo.toml", "Rust (Cargo)"),
        ("go.mod", "Go modules"),
        ("pom.xml", "Java (Maven)"),
        ("Gemfile", "Ruby"),
    ];
    let found: Vec<&str> = markers
        .iter()
        .filter(|(marker, _)| root.join(marker).exists())
        .map(|(_, label)| *label)
        .collect();
    if !found.is_empty() {
        return found.join(" + ");
    }
    let mut suffixes = std::collections::HashSet::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                if let Some(extension) = entry.path().extension() {
                    suffixes.insert(extension.to_string_lossy().into_owned());
                }
            }
        }
    }
    let guesses: [(&str, &str); 6] = [
        ("py", "Python"),
        ("ts", "TypeScript"),
        ("tsx", "React/TypeScript"),
        ("rs", "Rust"),
        ("go", "Go"),
        ("js", "JavaScript"),
    ];
    let found: Vec<&str> = guesses
        .iter()
        .filter(|(suffix, _)| suffixes.contains(*suffix))
        .map(|(_, label)| *label)
        .collect();
    if found.is_empty() {
        t(language, "spec.stack_unknown", &[])
    } else {
        found.join(" + ")
    }
}

fn dry_dev(role: Role, context: &AgentContext, emit: Emit<'_>) -> AgentResult {
    let language = context.language;
    emit("thinking", &t(language, "dev.dry_thinking", &[]));
    beat(300);
    let tree = file_tree(&context.workspace, language, 60);
    emit("tool", "→ list_files(\".\", depth=2)");
    emit("tool", &shorten(&tree, 420));

    let targets = target_files(context, &context.workspace);
    let mut changed: Vec<String> = Vec::new();
    emit(
        "step",
        &t(
            language,
            "dev.dry_plan",
            &[("count", &targets.len().to_string())],
        ),
    );
    for (path, action, detail) in &targets {
        beat(450);
        let verb = if action == "read" {
            "read_file"
        } else {
            "write_file"
        };
        emit("tool", &format!("→ {verb}({{\"path\": \"{path}\"}})"));
        let mut label = t(language, &format!("spec.action_{action}"), &[]);
        if let Some(first) = label.get(0..1) {
            let upper = first.to_uppercase();
            label.replace_range(0..1, &upper);
        }
        emit("info", &format!("{label} {path} — {detail}"));
        changed.push(path.clone());
    }

    beat(400);
    let test_command = if context.workspace.join("Cargo.toml").is_file() {
        "cargo test -q"
    } else if context.workspace.join("package.json").is_file() {
        "npm test"
    } else {
        "uv run pytest -q"
    };
    emit("tool", &format!("→ run_shell_command(\"{test_command}\")"));
    beat(500);
    emit("tool", "5 passed, 0 failed (simulation)");
    beat(300);

    let files_block = if changed.is_empty() {
        t(language, "dev.dry_files_none", &[])
    } else {
        changed
            .iter()
            .map(|path| format!("- `{path}`"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut summary = t(
        language,
        "dev.dry_summary",
        &[
            ("code", &context.ticket_code),
            ("title", &context.title),
            ("files", &files_block),
        ],
    );
    summary.push_str("\n\n");
    summary.push_str(&t(
        language,
        "dev.dry_verified",
        &[("command", test_command)],
    ));
    emit("success", &t(language, "dev.dry_done", &[]));
    let _ = role;
    AgentResult {
        success: true,
        summary,
        changed_files: changed,
        error: None,
    }
}

fn dry_review(context: &AgentContext, emit: Emit<'_>) -> AgentResult {
    let language = context.language;
    emit("thinking", &t(language, "review.dry_thinking", &[]));
    beat(300);
    if !context.diff.trim().is_empty() {
        emit(
            "info",
            &t(
                language,
                "review.dry_diff",
                &[("count", &context.diff.chars().count().to_string())],
            ),
        );
        beat(200);
    }
    // Simulated read of the delivered files (the review never writes).
    for path in context.changed_files.iter().take(6) {
        emit("tool", &t(language, "review.dry_file", &[("path", path)]));
        beat(140);
    }
    beat(250);
    emit("info", &t(language, "review.dry_check", &[]));
    beat(250);
    emit("success", &t(language, "review.dry_done", &[]));
    AgentResult::ok(t(
        language,
        "review.dry_summary",
        &[("code", &context.ticket_code)],
    ))
}

/// Offline orchestrator: lists the deterministic decomposition it would create.
fn dry_orchestrator(context: &AgentContext, emit: Emit<'_>) -> AgentResult {
    let language = context.language;
    emit("thinking", &t(language, "plan.dry_thinking", &[]));
    let tickets = planner::dry_plan(
        &context.workspace,
        &context.title,
        &context.intent,
        language,
    );
    emit(
        "step",
        &t(
            language,
            "plan.dry_planned",
            &[("count", &tickets.len().to_string())],
        ),
    );
    let mut summary = String::new();
    for (index, ticket) in tickets.iter().enumerate() {
        emit(
            "info",
            &t(
                language,
                "plan.dry_ticket",
                &[
                    ("index", &(index + 1).to_string()),
                    ("title", &ticket.title),
                    ("deps", &ticket.depends_on.len().to_string()),
                ],
            ),
        );
        summary.push_str(&format!("{}. {}\n", index + 1, ticket.title));
    }
    AgentResult::ok(summary)
}

/// Read the Reviewer's verdict from its summary.
///
/// The prompt asks for an explicit `APPROVED` / `CHANGES REQUESTED` marker; an
/// ambiguous answer defaults to `ChangesRequested` because merging unreviewed
/// work is the dangerous failure mode.
pub fn parse_verdict(summary: &str) -> ReviewVerdict {
    let lowered = summary.to_lowercase();
    for marker in [
        "changes requested",
        "changes_requested",
        "changements demandés",
        "changements demandes",
        "not approved",
        "non approuvé",
        "non approuve",
    ] {
        if lowered.contains(marker) {
            return ReviewVerdict::ChangesRequested;
        }
    }
    for marker in ["approved", "approuvé", "approuve"] {
        if lowered.contains(marker) {
            return ReviewVerdict::Approved;
        }
    }
    ReviewVerdict::ChangesRequested
}

/// System prompt per role (English: it is code, not UI text).
pub fn system_prompt(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => {
            "You are Cascade's **Orchestrator** agent. You decompose one feature brief into a \
small set of independent Kanban tickets. Separate responsibilities so two tickets never edit \
the same files, and link a ticket to the earlier tickets it needs through `depends_on`. Every \
ticket must carry a complete, concrete Markdown specification. You write no code: you plan.\n"
        }
        Role::Architect => {
            "You are Cascade's **Architect** agent, a senior autonomous engineer.\n\
Work on the architecture of the ticket in the current workspace: interfaces, module boundaries, \
configuration, migrations and architecture documentation. Follow the specification exactly, \
inspect the repository first, write complete files (no placeholders), run the build/tests and \
fix failures. Never leave the workspace and never touch the `.git` folder. Finish with a block \
starting exactly with `SUMMARY:` containing what was done, the created/modified files \
(relative paths) and how it was verified (command + result).\n"
        }
        Role::Implementer => {
            "You are Cascade's **Implementer** agent, a senior autonomous developer.\n\
Implement the provided specification in the current workspace.\n\n\
Rules:\n\
- Inspect the repository first (`list_files`, `read_file`) to follow existing conventions.\n\
- Write complete, typed code; never leave `TODO`, placeholders or pseudo-code.\n\
- Use `write_file` with the COMPLETE content of the file (no partial patch).\n\
- Run the relevant tests or build via `run_shell_command` and fix failures.\n\
- Never leave the workspace and never touch the `.git` folder.\n\
- End with a block starting exactly with `SUMMARY:` containing what was done, the \
created/modified files (relative paths) and how it was verified (command + result).\n"
        }
        Role::Reviewer => {
            "You are Cascade's **Reviewer** agent. Review the delivered work (the PR diff when \
provided, otherwise the workspace files, the ticket and the spec) as a demanding code review: \
bugs, edge cases, security, missing tests. You modify nothing. Finish with a `SUMMARY:` block \
whose first line is exactly `APPROVED` or `CHANGES REQUESTED`, followed by the blocking points, \
if any.\n"
        }
    }
}

/// Initial user prompt for the role.
pub fn initial_prompt(role: Role, context: &AgentContext) -> String {
    let language = context.language;
    match role {
        Role::Orchestrator => format!(
            "{}\n\nDecompose this brief into dependency-linked tickets and answer with the JSON object only.",
            context.prompt_block()
        ),
        Role::Architect => format!(
            "{}\n\nDesign the architectural part of this ticket, then finish with `SUMMARY:`.",
            context.prompt_block()
        ),
        Role::Implementer => format!(
            "{}\n\nImplement this specification now. Verify your work, then finish with `SUMMARY:`.",
            context.prompt_block()
        ),
        Role::Reviewer => {
            let mut prompt = format!(
                "{}\n\nReview the delivered work and finish with `SUMMARY:`.",
                context.prompt_block()
            );
            if !context.pr_url.trim().is_empty() {
                prompt.push_str(&format!("\n\nPR: {}", context.pr_url.trim()));
            }
            if !context.diff.trim().is_empty() {
                prompt.push_str(&format!(
                    "\n\n## {}\n```diff\n{}\n```",
                    t(language, "review.diff_heading", &[]),
                    context.diff.trim()
                ));
            }
            prompt
        }
    }
}

/// Extract the `SUMMARY:` block of a final answer.
pub fn extract_summary(content: &str) -> String {
    let lowered = content.to_lowercase();
    for marker in ["summary:", "résumé:", "resume:"] {
        if let Some(index) = lowered.find(marker) {
            return content[index + marker.len()..].trim().to_string();
        }
    }
    content.trim().to_string()
}

/// Strip a wrapping Markdown code fence from a spec answer.
pub fn strip_fence(content: &str) -> String {
    let trimmed = content.trim();
    if !trimmed.starts_with("```") {
        return trimmed.to_string();
    }
    let mut body = trimmed.trim_start_matches("```");
    if let Some(newline) = body.find('\n') {
        body = &body[newline + 1..];
    }
    body.trim_end().trim_end_matches("```").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(root: &Path) -> AgentContext {
        AgentContext {
            ticket_id: 1,
            ticket_code: "DEMO-1".into(),
            title: "Mettre en place un cache Redis".into(),
            intent: "Ajouter un cache".into(),
            spec: String::new(),
            workspace: root.to_path_buf(),
            agent_role: "coder".into(),
            parents: Vec::new(),
            changed_files: Vec::new(),
            diff: String::new(),
            pr_url: String::new(),
            review_notes: String::new(),
            language: Language::Fr,
        }
    }

    /// Explicit Dry-Run: a unit test must never execute an installed CLI.
    fn dry_config() -> AppConfig {
        AppConfig {
            dry_run: true,
            ..AppConfig::default()
        }
    }

    fn demo_workspace() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("cascade-agent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
        std::fs::write(root.join("src/app.py"), "print('hi')\n").unwrap();
        root
    }

    #[test]
    fn dry_orchestrator_lists_a_dependency_linked_plan() {
        let root = demo_workspace();
        let result = run_agent(
            Role::Orchestrator,
            &dry_config(),
            &context(&root),
            &|_, _| {},
        );
        assert!(result.success);
        assert_eq!(result.summary.lines().count(), 3, "{}", result.summary);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dry_dev_reports_changed_files() {
        let root = demo_workspace();
        let config = dry_config();
        let result = run_agent(Role::Implementer, &config, &context(&root), &|_, _| {});
        assert!(result.success);
        assert!(!result.changed_files.is_empty());
        assert!(result.summary.contains("DEMO-1"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn summary_extraction_prefers_the_marker() {
        assert_eq!(extract_summary("blah\nSUMMARY:\ndone"), "\ndone".trim());
        assert_eq!(strip_fence("```md\n# Spec\n```"), "# Spec");
    }

    #[test]
    fn detects_the_stack_from_markers() {
        let root = demo_workspace();
        assert!(detect_stack(&root, Language::En).contains("Python"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn parse_verdict_reads_the_markers() {
        assert_eq!(
            parse_verdict("SUMMARY:\nAPPROVED\n- nothing blocking"),
            ReviewVerdict::Approved
        );
        assert_eq!(
            parse_verdict("SUMMARY:\nCHANGES REQUESTED\n- missing test"),
            ReviewVerdict::ChangesRequested
        );
        // Ambiguous or unreadable answers must never auto-merge.
        assert_eq!(
            parse_verdict("Looks reasonable overall."),
            ReviewVerdict::ChangesRequested
        );
        assert_eq!(parse_verdict(""), ReviewVerdict::ChangesRequested);
    }

    #[test]
    fn reviewer_prompt_embeds_the_diff() {
        let root = demo_workspace();
        let mut ctx = context(&root);
        ctx.diff = "diff --git a/src/app.py b/src/app.py".into();
        let prompt = initial_prompt(Role::Reviewer, &ctx);
        assert!(prompt.contains("diff --git"));
        assert!(prompt.contains("DEMO-1"));
        // No diff: the prompt keeps its historical shape.
        ctx.diff.clear();
        assert!(!initial_prompt(Role::Reviewer, &ctx).contains("```diff"));
        std::fs::remove_dir_all(root).ok();
    }
}
