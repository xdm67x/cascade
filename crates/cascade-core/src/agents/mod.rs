//! Cascade agents: deterministic dry-run implementations and the real LLM
//! tool-calling loop.
//!
//! Agents are synchronous (they run on a worker thread of the orchestrator):
//! they emit log lines through a callback, never touch the UI, and return an
//! [`AgentResult`] persisted by the caller.

pub mod llm;
pub mod loop_watch;
pub mod tools;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::i18n::{t, Language};
use crate::models::{ReviewVerdict, Role};

pub use loop_watch::{step_signature, LoopWatcher};
pub use tools::{AgentContext, ParentContext, WorkspaceTools};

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
pub fn run_agent(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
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
            Role::Spec => dry_spec(config, context, emit),
            Role::Reviewer => dry_review(context, emit),
            Role::Coder | Role::Architect => dry_dev(role, config, context, emit),
        }
    } else {
        llm::run_with_llm(role, config, context, emit)
    };
    let mut files = result.changed_files.clone();
    files.sort();
    files.dedup();
    AgentResult {
        changed_files: files,
        ..result
    }
}

/// Generate a spec without executing the ticket (dry-run or LLM).
pub fn run_spec(config: &AppConfig, context: &AgentContext, emit: Emit<'_>) -> AgentResult {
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
    if config.effective_dry_run() {
        dry_spec(config, context, emit)
    } else {
        llm::run_with_llm(Role::Spec, config, context, emit)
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

fn detect_stack(root: &Path, language: Language) -> String {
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

fn compose_spec(
    context: &AgentContext,
    stack: &str,
    files: &[(String, String, String)],
    tree: &str,
) -> String {
    let language = context.language;
    let intent = if context.intent.trim().is_empty() {
        context.title.clone()
    } else {
        context.intent.trim().to_string()
    };
    let mut parent_block = String::new();
    if !context.parents.is_empty() {
        parent_block.push_str(&format!("\n## {}\n", t(language, "spec.parents", &[])));
        for parent in &context.parents {
            let files = if parent.changed_files.is_empty() {
                "—".to_string()
            } else {
                parent.changed_files.join(", ")
            };
            parent_block.push_str(&format!(
                "- **{}** — {} ({})\n",
                parent.code,
                parent.title,
                t(language, "tool.prompt_parent_files", &[("files", &files)])
            ));
        }
    }
    let steps = (1..=5).map(|index| {
        t(
            language,
            &format!("spec.plan_{index}"),
            &[("intent", &intent.to_lowercase())],
        )
    });
    let plan_block = steps
        .enumerate()
        .map(|(index, step)| format!("{}. {step}", index + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let acceptance = (1..=5).map(|index| {
        t(
            language,
            &format!("spec.acceptance_{index}"),
            &[("title", &context.title)],
        )
    });
    let acceptance_block = acceptance
        .map(|item| format!("- [ ] {item}"))
        .collect::<Vec<_>>()
        .join("\n");
    let files_table = files
        .iter()
        .map(|(path, action, detail)| {
            format!(
                "| `{path}` | {} | {detail} |",
                t(language, &format!("spec.action_{action}"), &[])
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let tree_excerpt = tree.lines().take(40).collect::<Vec<_>>().join("\n");
    let footer = t(
        language,
        "spec.footer",
        &[("date", &chrono::Local::now().date_naive().to_string())],
    );
    format!(
        "# {title}\n\n## {context_heading}\n- {workspace_label}: `{workspace}`\n- {stack_label}: {stack}\n\
- {ticket_label}: {code} · {agent_label} `{role}`\n- {intent_label}: {intent}\n{parent_block}\n\n\
{excerpt_label}\n\n```text\n{tree_excerpt}\n```\n\n## {plan_heading}\n{plan_block}\n\n\
## {targets_heading}\n| {table_file} | {table_action} | {table_detail} |\n| --- | --- | --- |\n\
{files_table}\n\n## {acceptance_heading}\n{acceptance_block}\n\n---\n\n{footer}\n",
        title = context.title,
        context_heading = t(language, "spec.context", &[]),
        workspace_label = t(language, "spec.workspace", &[]),
        workspace = context.workspace.display(),
        stack_label = t(language, "spec.stack", &[]),
        ticket_label = t(language, "spec.ticket", &[]),
        code = context.ticket_code,
        agent_label = t(language, "spec.agent", &[]),
        role = context.agent_role,
        intent_label = t(language, "spec.intent", &[]),
        excerpt_label = t(language, "spec.excerpt", &[]),
        plan_heading = t(language, "spec.plan", &[]),
        targets_heading = t(language, "spec.targets", &[]),
        table_file = t(language, "spec.table_file", &[]),
        table_action = t(language, "spec.table_action", &[]),
        table_detail = t(language, "spec.table_detail", &[]),
        acceptance_heading = t(language, "spec.acceptance", &[]),
    )
}

fn dry_spec(config: &AppConfig, context: &AgentContext, emit: Emit<'_>) -> AgentResult {
    let language = context.language;
    let root = &context.workspace;
    emit(
        "thinking",
        &t(
            language,
            "spec.dry_thinking",
            &[("path", &root.display().to_string())],
        ),
    );
    beat(400);
    let tools = WorkspaceTools::new(root, config.shell_timeout, language);
    let tree = tools.file_tree(90);
    emit("tool", "→ list_files(\".\", depth=3)");
    emit("tool", &shorten(&tree, 900));
    beat(300);

    let stack = detect_stack(root, language);
    emit(
        "thinking",
        &t(language, "spec.dry_stack", &[("stack", &stack)]),
    );
    for candidate in ["README.md", "pyproject.toml", "package.json"] {
        let path = root.join(candidate);
        if path.is_file() {
            emit(
                "tool",
                &t(language, "spec.dry_reading", &[("path", candidate)]),
            );
            let head = std::fs::read_to_string(&path)
                .map(|text| text.chars().take(900).collect::<String>())
                .unwrap_or_else(|_| t(language, "common.unknown", &[]));
            emit("tool", &shorten(&head, 700));
            beat(200);
            break;
        }
    }

    let files = target_files(context, root);
    let spec = compose_spec(context, &stack, &files, &tree);
    emit("step", &t(language, "spec.dry_writing", &[]));
    for key in ["context", "plan", "targets", "acceptance"] {
        beat(250);
        emit(
            "info",
            &t(
                language,
                "spec.dry_section",
                &[("section", &t(language, &format!("spec.{key}"), &[]))],
            ),
        );
    }
    emit(
        "success",
        &t(
            language,
            "spec.dry_generated",
            &[("count", &spec.chars().count().to_string())],
        ),
    );
    AgentResult::ok(spec)
}

fn dry_dev(role: Role, config: &AppConfig, context: &AgentContext, emit: Emit<'_>) -> AgentResult {
    let language = context.language;
    emit("thinking", &t(language, "dev.dry_thinking", &[]));
    beat(300);
    let tools = WorkspaceTools::new(&context.workspace, config.shell_timeout, language);
    let tree = tools.file_tree(60);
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
        Role::Spec => {
            "You are Cascade's **Spec** agent, a senior product/technical engineer.\n\
Your mission: turn a raw intent into a precise, realistic implementation specification \
that a developer agent can execute directly.\n\n\
Required method:\n\
1. Explore the workspace with `list_files` (depth 3), then read key files \
(`README.md`, `pyproject.toml`, `package.json`, main entry point) with `read_file`.\n\
2. Infer the stack, naming conventions and real integration points.\n\
3. Write the spec in Markdown using the exact section titles given in the user message.\n\n\
Constraints:\n\
- Modify NO file (you only have list_files/read_file).\n\
- Reference real workspace file paths when they exist.\n\
- Be concrete: signatures, data structures, edge cases, expected tests.\n\
- End with the complete spec, no surrounding commentary and no wrapping code fence.\n"
        }
        Role::Architect => {
            "You are Cascade's **Coder** agent, a senior autonomous developer.\n\
Implement the provided specification in the current workspace.\n\n\
Rules:\n\
- Inspect the repository first (`list_files`, `read_file`) to follow existing conventions.\n\
- Write complete, typed code; never leave `TODO`, placeholders or pseudo-code.\n\
- Use `write_file` with the COMPLETE content of the file (no partial patch).\n\
- Run the relevant tests or build via `run_shell_command` and fix failures.\n\
- Never leave the workspace and never touch the `.git` folder.\n\
- End with a block starting exactly with `SUMMARY:` containing: what was done, the \
created/modified files (relative paths), how it was verified (command + result).\n\n\
As an architect, favour structure: modules, interfaces, configuration, migrations and \
architecture documentation. Briefly justify structural decisions.\n"
        }
        Role::Coder => {
            "You are Cascade's **Coder** agent, a senior autonomous developer.\n\
Implement the provided specification in the current workspace.\n\n\
Rules:\n\
- Inspect the repository first (`list_files`, `read_file`) to follow existing conventions.\n\
- Write complete, typed code; never leave `TODO`, placeholders or pseudo-code.\n\
- Use `write_file` with the COMPLETE content of the file (no partial patch).\n\
- Run the relevant tests or build via `run_shell_command` and fix failures.\n\
- Never leave the workspace and never touch the `.git` folder.\n\
- End with a block starting exactly with `SUMMARY:` containing:\n  * what was done,\n  * \
the created/modified files (relative paths),\n  * how it was verified (command + result).\n"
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
        Role::Spec => {
            let sections = [
                format!("# {}", context.title),
                format!("## {}", t(language, "spec.context", &[])),
                format!("## {}", t(language, "spec.plan", &[])),
                format!("## {}", t(language, "spec.targets", &[])),
                format!("## {}", t(language, "spec.acceptance", &[])),
                "- [ ] ...".to_string(),
            ]
            .join("\n");
            format!(
                "{}\n\nExplore the workspace, then produce the complete Markdown specification \
in {} with exactly these sections:\n{}\n\nAnswer with the spec only.",
                context.prompt_block(),
                language.name(),
                sections
            )
        }
        Role::Architect => format!(
            "{}\n\nDesign and implement the architectural changes, then finish with `SUMMARY:`.",
            context.prompt_block()
        ),
        Role::Coder => format!(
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

/// Tool names allowed per role.
pub fn tool_names(role: Role) -> &'static [&'static str] {
    match role {
        Role::Spec => &["list_files", "read_file"],
        Role::Reviewer => &["list_files", "read_file", "run_shell_command"],
        Role::Coder | Role::Architect => {
            &["list_files", "read_file", "write_file", "run_shell_command"]
        }
    }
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

    fn demo_workspace() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("cascade-agent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
        std::fs::write(root.join("src/app.py"), "print('hi')\n").unwrap();
        root
    }

    #[test]
    fn dry_spec_mentions_workspace_and_targets() {
        let root = demo_workspace();
        let config = AppConfig::default();
        let result = run_spec(&config, &context(&root), &|_, _| {});
        assert!(result.success);
        assert!(result.summary.contains("## "));
        assert!(result.summary.contains("Redis") || result.summary.contains("cache"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dry_dev_reports_changed_files() {
        let root = demo_workspace();
        let config = AppConfig::default();
        let result = run_agent(Role::Coder, &config, &context(&root), &|_, _| {});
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
