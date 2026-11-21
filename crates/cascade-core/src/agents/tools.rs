//! Sandboxed workspace tools available to Cascade agents.
//!
//! Every path is resolved and checked against the workspace root: writes
//! outside the root, into `.git` or oversized payloads are refused. Shell
//! commands run inside the workspace with a timeout and a blocklist of
//! destructive or privilege-escalating commands.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::i18n::{t, Language};

const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".venv",
    "venv",
    "env",
    "node_modules",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".next",
    ".nuxt",
    ".turbo",
    "dist",
    "build",
    "target",
    ".idea",
    ".vscode",
    ".DS_Store",
];

const MAX_READ_BYTES: usize = 160_000;
const MAX_WRITE_BYTES: usize = 400_000;
const MAX_OUTPUT_CHARS: usize = 12_000;

#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub output: String,
    pub ok: bool,
    pub changed_files: Vec<String>,
}

impl ToolOutcome {
    fn ok(output: impl Into<String>) -> ToolOutcome {
        ToolOutcome {
            output: output.into(),
            ok: true,
            changed_files: Vec::new(),
        }
    }

    fn fail(message: impl Into<String>) -> ToolOutcome {
        ToolOutcome {
            output: message.into(),
            ok: false,
            changed_files: Vec::new(),
        }
    }
}

/// Everything an agent needs to work on one ticket.
#[derive(Clone, Debug)]
pub struct AgentContext {
    pub ticket_id: i64,
    pub ticket_code: String,
    pub title: String,
    pub intent: String,
    pub spec: String,
    pub workspace: PathBuf,
    pub agent_role: String,
    pub parents: Vec<ParentContext>,
    pub changed_files: Vec<String>,
    /// Truncated PR diff injected for the Reviewer (empty outside a review).
    pub diff: String,
    /// URL of the published pull request, shown to the Reviewer.
    pub pr_url: String,
    /// Verdict summary of the previous review, re-injected after a rejection.
    pub review_notes: String,
    pub language: Language,
}

#[derive(Clone, Debug, Default)]
pub struct ParentContext {
    pub code: String,
    pub title: String,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub status: String,
}

impl AgentContext {
    /// The ticket briefing injected as the first user message.
    pub fn prompt_block(&self) -> String {
        let language = self.language;
        let intent = if self.intent.trim().is_empty() {
            t(language, "tool.prompt_no_intent", &[])
        } else {
            self.intent.trim().to_string()
        };
        let mut lines = vec![
            format!("Ticket {} — {}", self.ticket_code, self.title),
            t(language, "tool.prompt_intent", &[("intent", &intent)]),
            t(
                language,
                "tool.prompt_workspace",
                &[("path", &self.workspace.display().to_string())],
            ),
        ];
        if !self.parents.is_empty() {
            lines.push(format!("\n{}", t(language, "tool.prompt_parents", &[])));
            for parent in &self.parents {
                let files = if parent.changed_files.is_empty() {
                    t(language, "tool.prompt_parent_no_files", &[])
                } else {
                    parent.changed_files.join(", ")
                };
                let summary = if parent.summary.trim().is_empty() {
                    t(language, "tool.prompt_no_summary", &[])
                } else {
                    parent.summary.trim().to_string()
                };
                lines.push(format!(
                    "- {} · {} — {}",
                    parent.code,
                    parent.title,
                    t(language, "tool.prompt_parent_files", &[("files", &files)])
                ));
                let excerpt: String = summary.chars().take(600).collect();
                lines.push(t(
                    language,
                    "tool.prompt_parent_summary",
                    &[("summary", &excerpt)],
                ));
            }
        }
        if !self.spec.trim().is_empty() {
            lines.push(format!(
                "\n{}\n{}",
                t(language, "tool.prompt_spec", &[]),
                self.spec.trim()
            ));
        }
        if !self.review_notes.trim().is_empty() {
            lines.push(format!(
                "\n{}\n{}",
                t(language, "tool.prompt_review_notes", &[]),
                self.review_notes.trim()
            ));
        }
        lines.join("\n")
    }
}

/// A small, workspace-scoped toolbox.
pub struct WorkspaceTools {
    root: PathBuf,
    timeout: Duration,
    pub changed_files: Vec<String>,
    pub language: Language,
}

impl WorkspaceTools {
    pub fn new(root: &Path, timeout_secs: u64, language: Language) -> WorkspaceTools {
        WorkspaceTools {
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
            timeout: Duration::from_secs(timeout_secs.max(5)),
            changed_files: Vec::new(),
            language,
        }
    }

    fn resolve(&self, relative: &str) -> Result<PathBuf, String> {
        let raw = if relative.trim().is_empty() {
            "."
        } else {
            relative.trim()
        };
        let candidate = crate::config::expand_tilde(raw);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            self.root.join(candidate)
        };
        let resolved = normalize_path(&resolved);
        if resolved != self.root && !resolved.starts_with(&self.root) {
            return Err(t(self.language, "tool.err_outside", &[("path", raw)]));
        }
        let relative_parts = resolved
            .strip_prefix(&self.root)
            .map(|value| value.components().count())
            .unwrap_or(0);
        if relative_parts > 0
            && resolved
                .strip_prefix(&self.root)
                .map(|value| value.components().any(|part| part.as_os_str() == ".git"))
                .unwrap_or(false)
        {
            return Err(t(self.language, "tool.err_git_dir", &[]));
        }
        self.ensure_within_root(raw, &resolved)
    }

    /// Re-resolve the path through the filesystem so a symlink inside the
    /// workspace cannot be used to read or write outside of it. The deepest
    /// existing ancestor is canonicalized (the tail may not exist yet, e.g.
    /// for a file about to be created) and containment is re-checked.
    fn ensure_within_root(&self, raw: &str, resolved: &Path) -> Result<PathBuf, String> {
        let root_real = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        let mut probe = resolved.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let real = loop {
            match probe.canonicalize() {
                Ok(real) => break real,
                Err(_) => match probe.file_name() {
                    Some(name) => {
                        tail.push(name.to_os_string());
                        if !probe.pop() {
                            return Ok(resolved.to_path_buf());
                        }
                    }
                    None => return Ok(resolved.to_path_buf()),
                },
            }
        };
        let mut real = real;
        for part in tail.into_iter().rev() {
            real.push(part);
        }
        if real != root_real && !real.starts_with(&root_real) {
            return Err(t(self.language, "tool.err_outside", &[("path", raw)]));
        }
        if real
            .strip_prefix(&root_real)
            .map(|value| value.components().any(|part| part.as_os_str() == ".git"))
            .unwrap_or(false)
        {
            return Err(t(self.language, "tool.err_git_dir", &[]));
        }
        Ok(real)
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|value| {
                if value.as_os_str().is_empty() {
                    ".".to_string()
                } else {
                    value.to_string_lossy().replace('\\', "/")
                }
            })
            .unwrap_or_else(|_| path.display().to_string())
    }

    pub fn list_files(&self, path: &str, depth: usize, limit: usize) -> ToolOutcome {
        let target = match self.resolve(path) {
            Ok(target) => target,
            Err(error) => return ToolOutcome::fail(error),
        };
        if !target.exists() {
            return ToolOutcome::fail(t(self.language, "tool.err_dir_missing", &[("path", path)]));
        }
        if target.is_file() {
            return ToolOutcome::ok(self.relative(&target));
        }
        let depth = depth.clamp(1, 6);
        let limit = limit.clamp(10, 800);
        let mut rows: Vec<String> = Vec::new();
        walk(&target, 1, depth, limit, &mut rows);
        if rows.is_empty() {
            return ToolOutcome::ok(t(
                self.language,
                "tool.tree_empty",
                &[("path", &self.relative(&target))],
            ));
        }
        let suffix = if rows.len() >= limit {
            format!(
                "\n{}",
                t(
                    self.language,
                    "tool.tree_limit",
                    &[("limit", &limit.to_string())]
                )
            )
        } else {
            String::new()
        };
        ToolOutcome::ok(format!(
            "{}\n{}{}",
            t(
                self.language,
                "tool.tree",
                &[("path", &self.relative(&target))]
            ),
            rows.join("\n"),
            suffix
        ))
    }

    pub fn read_file(&self, path: &str, start: usize, end: usize) -> ToolOutcome {
        let target = match self.resolve(path) {
            Ok(target) => target,
            Err(error) => return ToolOutcome::fail(error),
        };
        if !target.is_file() {
            return ToolOutcome::fail(t(self.language, "tool.err_file_missing", &[("path", path)]));
        }
        let raw = match std::fs::read(&target) {
            Ok(raw) => raw,
            Err(error) => {
                return ToolOutcome::fail(t(
                    self.language,
                    "tool.err_read",
                    &[("error", &error.to_string())],
                ));
            }
        };
        if raw.iter().take(2048).any(|byte| *byte == 0) {
            return ToolOutcome::fail(t(self.language, "tool.err_binary", &[("path", path)]));
        }
        if raw.len() > MAX_READ_BYTES {
            return ToolOutcome::fail(t(
                self.language,
                "tool.err_too_large",
                &[
                    ("size", &raw.len().to_string()),
                    ("limit", &MAX_READ_BYTES.to_string()),
                ],
            ));
        }
        let text = String::from_utf8_lossy(&raw).to_string();
        let all_lines: Vec<&str> = text.lines().collect();
        let start = start.max(1);
        let (lines, header) = if end >= start && end > 0 {
            let end = end.min(all_lines.len());
            (
                &all_lines[start - 1..end],
                t(
                    self.language,
                    "tool.read_range",
                    &[
                        ("path", path),
                        ("start", &start.to_string()),
                        ("end", &end.to_string()),
                        ("total", &all_lines.len().to_string()),
                    ],
                ),
            )
        } else {
            (
                all_lines.as_slice(),
                t(
                    self.language,
                    "tool.read_lines",
                    &[("path", path), ("count", &all_lines.len().to_string())],
                ),
            )
        };
        let body = lines
            .iter()
            .enumerate()
            .map(|(index, line)| format!("{:>4} | {}", start + index, line))
            .collect::<Vec<_>>()
            .join("\n");
        ToolOutcome::ok(format!("{header}\n{body}"))
    }

    pub fn write_file(&mut self, path: &str, content: &str) -> ToolOutcome {
        let target = match self.resolve(path) {
            Ok(target) => target,
            Err(error) => return ToolOutcome::fail(error),
        };
        if content.len() > MAX_WRITE_BYTES {
            return ToolOutcome::fail(t(
                self.language,
                "tool.err_write_large",
                &[("limit", &MAX_WRITE_BYTES.to_string())],
            ));
        }
        if target.is_dir() {
            return ToolOutcome::fail(t(self.language, "tool.err_is_dir", &[("path", path)]));
        }
        let existed = target.exists();
        if let Some(parent) = target.parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return ToolOutcome::fail(t(
                    self.language,
                    "tool.err_write",
                    &[("error", &error.to_string())],
                ));
            }
        }
        if let Err(error) = std::fs::write(&target, content) {
            return ToolOutcome::fail(t(
                self.language,
                "tool.err_write",
                &[("error", &error.to_string())],
            ));
        }
        let rel = self.relative(&target);
        if !self.changed_files.contains(&rel) {
            self.changed_files.push(rel.clone());
        }
        let key = if existed {
            "tool.file_modified"
        } else {
            "tool.file_created"
        };
        let preview: String = content.chars().take(600).collect();
        let preview = if content.len() > 600 {
            format!("{preview}\n…")
        } else {
            preview
        };
        ToolOutcome {
            output: format!(
                "{}\n{preview}",
                t(
                    self.language,
                    key,
                    &[("path", &rel), ("size", &content.len().to_string())]
                )
            ),
            ok: true,
            changed_files: vec![rel],
        }
    }

    pub fn run_shell_command(&self, command: &str) -> ToolOutcome {
        let command = command.trim();
        if command.is_empty() {
            return ToolOutcome::fail(t(self.language, "tool.err_empty_command", &[]));
        }
        if is_dangerous(command) {
            return ToolOutcome::fail(t(
                self.language,
                "tool.err_blocked",
                &[("command", command)],
            ));
        }
        let mut child = match Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&self.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                return ToolOutcome::fail(t(
                    self.language,
                    "tool.err_spawn",
                    &[("error", &error.to_string())],
                ));
            }
        };
        let deadline = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return ToolOutcome::fail(t(
                            self.language,
                            "tool.err_timeout",
                            &[
                                ("seconds", &self.timeout.as_secs().to_string()),
                                ("command", command),
                            ],
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => {
                    return ToolOutcome::fail(t(
                        self.language,
                        "tool.err_spawn",
                        &[("error", &error.to_string())],
                    ));
                }
            }
        }
        let output = child.wait_with_output().ok();
        let mut text = output
            .as_ref()
            .map(|output| {
                let mut value = String::from_utf8_lossy(&output.stdout).to_string();
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stderr.trim().is_empty() {
                    value.push_str(&stderr);
                }
                value
            })
            .unwrap_or_default();
        if text.chars().count() > MAX_OUTPUT_CHARS {
            let total = text.chars().count();
            text = text.chars().take(MAX_OUTPUT_CHARS).collect();
            text.push_str(&format!(
                "\n{}",
                t(
                    self.language,
                    "tool.truncated",
                    &[("size", &total.to_string())]
                )
            ));
        }
        let code = output.and_then(|output| output.status.code()).unwrap_or(-1);
        let body = if text.trim().is_empty() {
            t(self.language, "tool.no_output", &[])
        } else {
            text
        };
        ToolOutcome {
            output: format!(
                "{}\n{body}",
                t(
                    self.language,
                    "tool.command_header",
                    &[("command", command), ("code", &code.to_string())]
                )
            ),
            ok: code == 0,
            changed_files: Vec::new(),
        }
    }

    pub fn file_tree(&self, max_entries: usize) -> String {
        self.list_files(".", 3, max_entries).output
    }

    /// Dispatch a tool call by name (arguments as a JSON object).
    pub fn dispatch(&mut self, name: &str, arguments: &serde_json::Value) -> ToolOutcome {
        let string = |key: &str| {
            arguments
                .get(key)
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string()
        };
        let number = |key: &str, default: usize| {
            arguments
                .get(key)
                .and_then(|value| value.as_u64())
                .map(|value| value as usize)
                .unwrap_or(default)
        };
        match name {
            "list_files" => {
                let path = if string("path").is_empty() {
                    ".".to_string()
                } else {
                    string("path")
                };
                self.list_files(&path, number("depth", 3), number("limit", 250))
            }
            "read_file" => self.read_file(&string("path"), number("start", 1), number("end", 0)),
            "write_file" => self.write_file(&string("path"), &string("content")),
            "run_shell_command" => self.run_shell_command(&string("command")),
            other => ToolOutcome::fail(t(self.language, "tool.err_unknown", &[("name", other)])),
        }
    }
}

fn walk(directory: &Path, level: usize, max_depth: usize, limit: usize, rows: &mut Vec<String>) {
    if rows.len() >= limit {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    entries.sort_by(|left, right| {
        let left_dir = left.is_dir();
        let right_dir = right.is_dir();
        right_dir.cmp(&left_dir).then_with(|| {
            left.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
                .cmp(
                    &right
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase(),
                )
        })
    });
    for entry in entries {
        if rows.len() >= limit {
            return;
        }
        let name = entry
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        let indent = "  ".repeat(level.saturating_sub(1));
        if entry.is_dir() {
            rows.push(format!("{indent}{name}/"));
            if level < max_depth {
                walk(&entry, level + 1, max_depth, limit, rows);
            }
        } else {
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            rows.push(format!("{indent}{name}  ({size} B)"));
        }
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// A small blocklist of destructive or privilege-escalating commands.
fn is_dangerous(command: &str) -> bool {
    let lowered = command.to_lowercase();
    let patterns: &[&str] = &[
        "sudo",
        "mkfs",
        "fdisk",
        "parted",
        "dd if=",
        "shutdown",
        "reboot",
        "> /dev/sd",
        "> /dev/hd",
        ":(){",
        "chmod -r 777 /",
    ];
    if patterns.iter().any(|pattern| lowered.contains(pattern)) {
        return true;
    }
    // `rm -rf`, `rm -fr`, `rm -r -f`, ...
    if lowered.split_whitespace().next() == Some("rm") {
        let flags: Vec<&str> = lowered
            .split_whitespace()
            .filter(|part| part.starts_with('-'))
            .collect();
        let recursive = flags
            .iter()
            .any(|flag| flag.contains('r') || flag.contains("recursive"));
        let force = flags
            .iter()
            .any(|flag| flag.contains('f') || flag.contains("force"));
        if recursive && force {
            return true;
        }
    }
    // `curl ... | sh`
    (lowered.contains("curl") || lowered.contains("wget"))
        && (lowered.contains("| sh") || lowered.contains("| bash") || lowered.contains("|sh"))
}

/// JSON schemas of the tools exposed to the model.
pub fn tool_schemas(names: &[&str]) -> serde_json::Value {
    let all = serde_json::json!([
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List the workspace tree (folders and files with an indicative size).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Path relative to the workspace", "default": "."},
                        "depth": {"type": "integer", "description": "Maximum depth (1-6)", "default": 3},
                        "limit": {"type": "integer", "description": "Maximum number of entries", "default": 250}
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a text file from the workspace with line numbers.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path relative to the workspace"},
                        "start": {"type": "integer", "description": "First line (1-indexed)", "default": 1},
                        "end": {"type": "integer", "description": "Last line (0 = end of file)", "default": 0}
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or replace a workspace file with the full content provided.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "File path relative to the workspace"},
                        "content": {"type": "string", "description": "Full file content"}
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_shell_command",
                "description": "Run a shell command inside the workspace (tests, build, grep…). Returns the output.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string", "description": "Command to run"}
                    },
                    "required": ["command"]
                }
            }
        }
    ]);
    let filtered: Vec<serde_json::Value> = all
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter(|tool| {
                    tool.pointer("/function/name")
                        .and_then(|name| name.as_str())
                        .map(|name| names.contains(&name))
                        .unwrap_or(false)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    serde_json::Value::Array(filtered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cascade-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("README.md"), "# Demo\n").unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        dir
    }

    #[test]
    fn lists_the_tree_and_reads_files() {
        let root = scratch();
        let tools = WorkspaceTools::new(&root, 10, Language::En);
        let tree = tools.list_files(".", 3, 50);
        assert!(tree.output.contains("README.md"));
        assert!(tree.output.contains("src/"));
        let content = tools.read_file("src/main.rs", 1, 0);
        assert!(content.output.contains("fn main()"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn refuses_paths_outside_the_workspace_and_git() {
        let root = scratch();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let tools = WorkspaceTools::new(&root, 10, Language::En);
        assert!(!tools.read_file("../etc/passwd", 1, 0).ok);
        assert!(!tools.list_files(".git", 1, 10).ok);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn writes_files_and_tracks_them() {
        let root = scratch();
        let mut tools = WorkspaceTools::new(&root, 10, Language::En);
        let outcome = tools.write_file("src/new.rs", "pub fn x() {}\n");
        assert!(outcome.ok);
        assert_eq!(tools.changed_files, vec!["src/new.rs".to_string()]);
        assert!(root.join("src/new.rs").is_file());
        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_escapes_out_of_the_workspace() {
        let root = scratch();
        let outside = std::env::temp_dir().join(format!("cascade-out-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let mut tools = WorkspaceTools::new(&root, 10, Language::En);
        assert!(!tools.read_file("escape/secret.txt", 1, 0).ok);
        assert!(!tools.write_file("escape/evil.txt", "nope").ok);
        assert!(!tools.list_files("escape", 1, 10).ok);
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(outside).ok();
    }

    #[test]
    fn blocks_dangerous_commands() {
        let root = scratch();
        let tools = WorkspaceTools::new(&root, 5, Language::En);
        assert!(!tools.run_shell_command("sudo rm -rf /").ok);
        assert!(!tools.run_shell_command("rm -rf src").ok);
        assert!(tools
            .run_shell_command("echo hello")
            .output
            .contains("hello"));
        std::fs::remove_dir_all(root).ok();
    }
}
