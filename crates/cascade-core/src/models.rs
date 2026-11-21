//! Domain model shared by the UI, the database and the orchestrator.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// --------------------------------------------------------------------------- //
// Vocabulary
// --------------------------------------------------------------------------- //

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Backlog,
    Spec,
    Ready,
    Running,
    Review,
    Done,
}

impl Status {
    pub const ALL: [Status; 6] = [
        Status::Backlog,
        Status::Spec,
        Status::Ready,
        Status::Running,
        Status::Review,
        Status::Done,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Backlog => "backlog",
            Status::Spec => "spec",
            Status::Ready => "ready",
            Status::Running => "running",
            Status::Review => "review",
            Status::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Option<Status> {
        Status::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    /// Colours only: labels and hints come from the i18n catalogs.
    pub fn color(self) -> u32 {
        match self {
            Status::Backlog => 0x8B93A7,
            Status::Spec => 0xA78BFA,
            Status::Ready => 0x60A5FA,
            Status::Running => 0xFBBF24,
            Status::Review => 0xF472B6,
            Status::Done => 0x34D399,
        }
    }

    pub fn dot(self) -> u32 {
        match self {
            Status::Backlog => 0x6B7280,
            Status::Spec => 0xA78BFA,
            Status::Ready => 0x3B82F6,
            Status::Running => 0xF59E0B,
            Status::Review => 0xEC4899,
            Status::Done => 0x10B981,
        }
    }
}

/// Lifecycle of the pull request attached to a ticket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrState {
    /// No pull request published yet.
    #[default]
    None,
    Open,
    Merged,
    Closed,
}

impl PrState {
    pub const ALL: [PrState; 4] = [
        PrState::None,
        PrState::Open,
        PrState::Merged,
        PrState::Closed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PrState::None => "none",
            PrState::Open => "open",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        }
    }

    pub fn parse(value: &str) -> PrState {
        PrState::ALL
            .into_iter()
            .find(|state| state.as_str() == value)
            .unwrap_or_default()
    }

    /// True while the pull request can still be merged.
    pub fn mergeable(self) -> bool {
        matches!(self, PrState::None | PrState::Open)
    }
}

/// Outcome of the Reviewer agent's pass over a published diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    /// No review ran yet.
    #[default]
    None,
    Approved,
    ChangesRequested,
}

impl ReviewVerdict {
    pub const ALL: [ReviewVerdict; 3] = [
        ReviewVerdict::None,
        ReviewVerdict::Approved,
        ReviewVerdict::ChangesRequested,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ReviewVerdict::None => "none",
            ReviewVerdict::Approved => "approved",
            ReviewVerdict::ChangesRequested => "changes_requested",
        }
    }

    pub fn parse(value: &str) -> ReviewVerdict {
        ReviewVerdict::ALL
            .into_iter()
            .find(|verdict| verdict.as_str() == value)
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Spec,
    Architect,
    #[default]
    Coder,
    Reviewer,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Spec, Role::Architect, Role::Coder, Role::Reviewer];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Spec => "spec",
            Role::Architect => "architect",
            Role::Coder => "coder",
            Role::Reviewer => "reviewer",
        }
    }

    pub fn parse(value: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Spec => "Spec",
            Role::Architect => "Architect",
            Role::Coder => "Coder",
            Role::Reviewer => "Reviewer",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Role::Spec => 0xA78BFA,
            Role::Architect => 0x38BDF8,
            Role::Coder => 0x818CF8,
            Role::Reviewer => 0xF472B6,
        }
    }

    /// Lucide icon name used by the GPUI icon set.
    pub fn icon(self) -> &'static str {
        match self {
            Role::Spec => "sparkles",
            Role::Architect => "git-fork",
            Role::Coder => "terminal",
            Role::Reviewer => "check-check",
        }
    }

    /// Type d'agent déterminé par la colonne où se trouve le ticket.
    ///
    /// `Backlog` maps to the Spec agent (the first one to work on a raw ticket)
    /// and `Done` to the Reviewer (the last one to run, with no functional
    /// effect since that column is never launched).
    pub fn for_status(status: Status) -> Role {
        match status {
            Status::Backlog | Status::Spec => Role::Spec,
            Status::Ready => Role::Architect,
            Status::Running => Role::Coder,
            Status::Review | Status::Done => Role::Reviewer,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    #[default]
    Info,
    Thinking,
    Step,
    Tool,
    Success,
    Error,
    Warn,
}

impl LogLevel {
    pub fn parse(value: &str) -> LogLevel {
        match value {
            "thinking" => LogLevel::Thinking,
            "step" => LogLevel::Step,
            "tool" => LogLevel::Tool,
            "success" => LogLevel::Success,
            "error" => LogLevel::Error,
            "warn" => LogLevel::Warn,
            _ => LogLevel::Info,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Info => "info",
            LogLevel::Thinking => "thinking",
            LogLevel::Step => "step",
            LogLevel::Tool => "tool",
            LogLevel::Success => "success",
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
        }
    }
}

// --------------------------------------------------------------------------- //
// Entities
// --------------------------------------------------------------------------- //

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub key: String,
    pub name: String,
    pub path: String,
    pub default_branch: String,
    pub worktree_root: String,
    pub description: String,
    pub ticket_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Project {
    /// `KEY · Name`, the label shown in the project picker.
    pub fn label(&self) -> String {
        format!("{} · {}", self.key, self.name)
    }
}

/// Lightweight reference used for parents / children badges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketRef {
    pub id: i64,
    pub code: String,
    pub title: String,
    pub status: Status,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ticket {
    pub id: i64,
    pub project_id: Option<i64>,
    pub code: String,
    pub title: String,
    pub intent: String,
    pub spec: String,
    pub status: Status,
    pub agent_role: Role,
    pub summary: String,
    pub worktree_path: String,
    pub worktree_branch: String,
    pub changed_files: Vec<String>,
    /// URL of the GitHub pull request (empty in local mode).
    pub pr_url: String,
    pub pr_number: Option<i64>,
    pub pr_state: PrState,
    pub review_verdict: ReviewVerdict,
    /// Reviewer summary: kept and re-injected on the next run after a rejection.
    pub review_notes: String,
    /// Branch the ticket branch was created from (diff base for the review).
    pub base_branch: String,
    pub position: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub parents: Vec<TicketRef>,
    pub children: Vec<TicketRef>,
}

impl Ticket {
    /// A parent that has not reached `done` still blocks execution.
    pub fn blocked(&self) -> bool {
        self.parents
            .iter()
            .any(|parent| parent.status != Status::Done)
    }

    pub fn pending_parents(&self) -> impl Iterator<Item = &TicketRef> {
        self.parents
            .iter()
            .filter(|parent| parent.status != Status::Done)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: i64,
    pub ticket_id: i64,
    pub level: LogLevel,
    pub message: String,
    pub run_id: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FlowState {
    pub running: bool,
    pub stopping: bool,
    pub active: Vec<i64>,
    /// Project the current flow targets (`None` when no flow is running).
    pub project_id: Option<i64>,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub backlog: i64,
    pub spec: i64,
    pub ready: i64,
    pub running: i64,
    pub review: i64,
    pub done: i64,
}

impl Stats {
    pub fn total(&self) -> i64 {
        self.backlog + self.spec + self.ready + self.running + self.review + self.done
    }

    pub fn get(&self, status: Status) -> i64 {
        match status {
            Status::Backlog => self.backlog,
            Status::Spec => self.spec,
            Status::Ready => self.ready,
            Status::Running => self.running,
            Status::Review => self.review,
            Status::Done => self.done,
        }
    }

    pub fn add(&mut self, status: Status) {
        match status {
            Status::Backlog => self.backlog += 1,
            Status::Spec => self.spec += 1,
            Status::Ready => self.ready += 1,
            Status::Running => self.running += 1,
            Status::Review => self.review += 1,
            Status::Done => self.done += 1,
        }
    }
}

/// Edge convention: `ticket_id` is blocked by `depends_on_id`.
pub type Edge = (i64, i64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_is_derived_from_the_status() {
        let expected = [
            (Status::Backlog, Role::Spec),
            (Status::Spec, Role::Spec),
            (Status::Ready, Role::Architect),
            (Status::Running, Role::Coder),
            (Status::Review, Role::Reviewer),
            (Status::Done, Role::Reviewer),
        ];
        assert_eq!(expected.len(), Status::ALL.len(), "every status is covered");
        for (status, role) in expected {
            assert_eq!(
                Role::for_status(status),
                role,
                "unexpected role for {}",
                status.as_str()
            );
        }
    }
}
