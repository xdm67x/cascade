//! Ticket context handed to an agent, plus the small tree helper the Dry-Run
//! simulation uses.
//!
//! The built-in tool loop was removed: real agents are external harnesses
//! (Claude Code, Hermes, Pi, OpenCode), which bring their own tools. Cascade
//! only needs to describe the ticket and, in simulation mode, list the
//! workspace.

use std::path::{Path, PathBuf};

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

/// Compact tree of the workspace, used by the Dry-Run simulation.
pub fn file_tree(root: &Path, language: Language, max_entries: usize) -> String {
    let limit = max_entries.clamp(10, 800);
    let mut rows: Vec<String> = Vec::new();
    walk(root, 1, 3, limit, &mut rows);
    if rows.is_empty() {
        return t(
            language,
            "tool.tree_empty",
            &[("path", &root.display().to_string())],
        );
    }
    let suffix = if rows.len() >= limit {
        format!(
            "\n{}",
            t(
                language,
                "tool.tree_limit",
                &[("limit", &limit.to_string())]
            )
        )
    } else {
        String::new()
    };
    format!(
        "{}\n{}{}",
        t(
            language,
            "tool.tree",
            &[("path", &root.display().to_string())]
        ),
        rows.join("\n"),
        suffix
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_a_tree_and_skips_noise_folders() {
        let root = std::env::temp_dir().join(format!("cascade-tree-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("README.md"), "# demo\n").unwrap();
        let tree = file_tree(&root, Language::En, 50);
        assert!(tree.contains("src/"), "{tree}");
        assert!(tree.contains("main.rs"), "{tree}");
        assert!(!tree.contains("target/"), "{tree}");
        std::fs::remove_dir_all(root).ok();
    }
}
