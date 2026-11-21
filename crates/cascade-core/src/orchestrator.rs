//! Cascade flow orchestrator: DAG scheduling, parallel agent runs, live logs.
//!
//! The orchestrator is thread-based: each ticket executes on its own worker
//! thread, state transitions are persisted in SQLite, and the UI polls
//! `db.signature()` + `orchestrator.snapshot()`. No UI handle is ever touched
//! from here, which keeps the agent workers independent from the render loop.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::agents::{self, AgentContext, AgentResult, ParentContext};
use crate::config::ConfigManager;
use crate::dag;
use crate::db::Database;
use crate::i18n::{status_label, t, Language};
use crate::models::{FlowState, LogLevel, Project, Status, Ticket};
use crate::worktrees;

pub struct Orchestrator {
    db: Arc<Database>,
    state: Mutex<FlowState>,
    active: Mutex<BTreeSet<i64>>,
    stop: Arc<AtomicBool>,
    flow: Mutex<Option<JoinHandle<()>>>,
    run_id: Mutex<String>,
    started_at: Mutex<Instant>,
}

impl Orchestrator {
    pub fn new(db: Arc<Database>) -> Arc<Orchestrator> {
        Arc::new(Orchestrator {
            db,
            state: Mutex::new(FlowState::default()),
            active: Mutex::new(BTreeSet::new()),
            stop: Arc::new(AtomicBool::new(false)),
            flow: Mutex::new(None),
            run_id: Mutex::new(String::new()),
            started_at: Mutex::new(Instant::now()),
        })
    }

    fn language(&self) -> Language {
        self.db.language()
    }

    fn config(&self) -> Arc<ConfigManager> {
        self.db.config()
    }

    /// Immutable snapshot for the UI (the state is mutated by worker threads).
    pub fn snapshot(&self) -> FlowState {
        let mut state = self.state.lock().expect("flow state poisoned").clone();
        state.running = self.running();
        state.active = self
            .active
            .lock()
            .expect("active set poisoned")
            .iter()
            .copied()
            .collect();
        state
    }

    /// Project targeted by the current flow, `None` when no flow is running.
    pub fn flow_project_id(&self) -> Option<i64> {
        self.state
            .lock()
            .expect("flow state poisoned")
            .project_id
    }

    pub fn running(&self) -> bool {
        self.flow
            .lock()
            .expect("flow handle poisoned")
            .as_ref()
            .map(|handle| !handle.is_finished())
            .unwrap_or(false)
    }

    fn set_message(&self, message: impl Into<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.message = message.into();
        }
    }

    // ------------------------------------------------------------------ //
    // Flow control
    // ------------------------------------------------------------------ //

    pub fn start_flow(self: &Arc<Self>, project_id: Option<i64>) -> (bool, String) {
        let language = self.language();
        if self.running() {
            return (false, t(language, "flow.already_running", &[]));
        }
        let project = match project_id {
            Some(id) => self.db.get_project(id).ok().flatten(),
            None => self.db.active_project().ok().flatten(),
        };
        let Some(project) = project else {
            return (false, t(language, "flow.no_project", &[]));
        };
        let tickets = match self.db.list_tickets(Some(project.id)) {
            Ok(tickets) => tickets,
            Err(error) => return (false, error.to_string()),
        };
        if tickets.is_empty() {
            return (false, t(language, "flow.no_tickets", &[]));
        }
        let edges = self.db.edges(Some(project.id)).unwrap_or_default();
        let ids: Vec<i64> = tickets.iter().map(|ticket| ticket.id).collect();
        if let Some(cycle) = dag::detect_cycle(&ids, &edges) {
            let path = cycle
                .iter()
                .map(|node| node.to_string())
                .collect::<Vec<_>>()
                .join(" → ");
            let message = t(language, "flow.cycle", &[("path", &path)]);
            *self.state.lock().expect("flow state poisoned") = FlowState {
                running: false,
                message: message.clone(),
                ..Default::default()
            };
            return (false, message);
        }
        if !crate::config::expand_tilde(&project.path).is_dir() {
            let message = t(language, "flow.project_missing", &[("path", &project.path)]);
            *self.state.lock().expect("flow state poisoned") = FlowState {
                running: false,
                message: message.clone(),
                ..Default::default()
            };
            return (false, message);
        }

        self.stop.store(false, Ordering::SeqCst);
        *self.run_id.lock().expect("run id poisoned") = Uuid::new_v4().to_string();
        *self.started_at.lock().expect("start time poisoned") = Instant::now();
        *self.state.lock().expect("flow state poisoned") = FlowState {
            running: true,
            stopping: false,
            active: Vec::new(),
            project_id: Some(project.id),
            message: t(language, "flow.running_for", &[("key", &project.key)]),
        };

        let orchestrator = self.clone();
        let project = project.clone();
        let handle = std::thread::Builder::new()
            .name("cascade-flow".into())
            .spawn(move || orchestrator.flow_loop(project))
            .expect("failed to spawn the flow thread");
        *self.flow.lock().expect("flow handle poisoned") = Some(handle);
        (true, t(language, "flow.launched", &[]))
    }

    pub fn stop_flow(&self) -> (bool, String) {
        let language = self.language();
        if !self.running() {
            return (false, t(language, "flow.none", &[]));
        }
        if let Ok(mut state) = self.state.lock() {
            state.stopping = true;
            state.message = t(language, "flow.stopping", &[]);
        }
        self.stop.store(true, Ordering::SeqCst);
        // Workers check the flag between steps and at completion; give them a
        // moment to unwind, then detach (their DB writes are idempotent).
        if let Some(handle) = self.flow.lock().expect("flow handle poisoned").take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(30));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        *self.state.lock().expect("flow state poisoned") = FlowState {
            running: false,
            stopping: false,
            active: Vec::new(),
            project_id: None,
            message: t(language, "flow.stopped", &[]),
        };
        (true, t(language, "flow.stopped", &[]))
    }

    pub fn run_ticket(self: &Arc<Self>, ticket_id: i64) -> (bool, String) {
        let language = self.language();
        let ticket = match self.db.get_ticket(ticket_id) {
            Ok(Some(ticket)) => ticket,
            _ => return (false, t(language, "flow.ticket_missing", &[])),
        };
        if self
            .active
            .lock()
            .map(|active| active.contains(&ticket_id))
            .unwrap_or(false)
        {
            return (false, t(language, "flow.ticket_busy", &[]));
        }
        let Some(project) = self
            .db
            .get_project(ticket.project_id.unwrap_or_default())
            .ok()
            .flatten()
        else {
            return (false, t(language, "flow.ticket_no_project", &[]));
        };
        if !crate::config::expand_tilde(&project.path).is_dir() {
            return (
                false,
                t(language, "flow.project_missing", &[("path", &project.path)]),
            );
        }
        if self
            .run_id
            .lock()
            .map(|value| value.is_empty())
            .unwrap_or(true)
        {
            if let Ok(mut run_id) = self.run_id.lock() {
                *run_id = Uuid::new_v4().to_string();
            }
        }
        let run_id = self
            .run_id
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
        self.launch(ticket_id, run_id, project);
        (
            true,
            t(language, "flow.ticket_launched", &[("code", &ticket.code)]),
        )
    }

    fn launch(self: &Arc<Self>, ticket_id: i64, run_id: String, project: Project) {
        {
            let mut active = self.active.lock().expect("active set poisoned");
            if !active.insert(ticket_id) {
                return;
            }
        }
        let orchestrator = self.clone();
        std::thread::Builder::new()
            .name(format!("cascade-ticket-{ticket_id}"))
            .spawn(move || {
                orchestrator.execute_ticket(ticket_id, run_id, project);
                if let Ok(mut active) = orchestrator.active.lock() {
                    active.remove(&ticket_id);
                }
            })
            .expect("failed to spawn a ticket worker");
    }

    // ------------------------------------------------------------------ //
    // Flow loop
    // ------------------------------------------------------------------ //

    fn flow_loop(self: Arc<Self>, project: Project) {
        let language = self.language();
        let mut launched = 0usize;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            let (tickets, edges) = match (
                self.db.list_tickets(Some(project.id)),
                self.db.edges(Some(project.id)),
            ) {
                (Ok(tickets), Ok(edges)) => (tickets, edges),
                _ => break,
            };
            let config = self.config().get();
            let max_parallel = config.max_parallel.max(1) as usize;
            let active_count = self.active.lock().map(|active| active.len()).unwrap_or(0);
            let mut free = max_parallel.saturating_sub(active_count);
            for ticket_id in dag::ready_ticket_ids(&tickets, &edges) {
                if free == 0 || self.stop.load(Ordering::SeqCst) {
                    break;
                }
                if self
                    .active
                    .lock()
                    .map(|active| active.contains(&ticket_id))
                    .unwrap_or(true)
                {
                    continue;
                }
                let run_id = self
                    .run_id
                    .lock()
                    .map(|value| value.clone())
                    .unwrap_or_default();
                self.launch(ticket_id, run_id, project.clone());
                launched += 1;
                free -= 1;
            }
            let active_count = self.active.lock().map(|active| active.len()).unwrap_or(0);
            if active_count == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(60));
        }

        if self.stop.load(Ordering::SeqCst) {
            self.set_message(t(language, "flow.stopped", &[]));
        } else {
            let tickets = self.db.list_tickets(Some(project.id)).unwrap_or_default();
            let remaining = tickets
                .iter()
                .filter(|ticket| ticket.status == Status::Ready)
                .count();
            let review = tickets
                .iter()
                .filter(|ticket| ticket.status == Status::Review)
                .count();
            if remaining > 0 {
                self.set_message(t(
                    language,
                    "flow.finished_blocked",
                    &[("count", &remaining.to_string())],
                ));
            } else if review > 0 {
                self.set_message(t(
                    language,
                    "flow.finished_review",
                    &[("count", &review.to_string())],
                ));
            } else {
                let elapsed = self
                    .started_at
                    .lock()
                    .map(|value| value.elapsed().as_secs())
                    .unwrap_or(0);
                self.set_message(t(
                    language,
                    "flow.finished_time",
                    &[
                        ("seconds", &elapsed.to_string()),
                        ("count", &launched.to_string()),
                    ],
                ));
            }
        }
        if let Ok(mut state) = self.state.lock() {
            state.stopping = false;
            state.running = false;
            state.project_id = None;
        }
    }

    // ------------------------------------------------------------------ //
    // Ticket execution
    // ------------------------------------------------------------------ //

    fn parent_context(&self, ticket: &Ticket, language: Language) -> Vec<ParentContext> {
        ticket
            .parents
            .iter()
            .filter_map(|reference| {
                let parent = self.db.get_ticket(reference.id).ok().flatten()?;
                Some(ParentContext {
                    code: parent.code,
                    title: parent.title,
                    summary: parent.summary,
                    changed_files: parent.changed_files,
                    status: status_label(language, parent.status.as_str()),
                })
            })
            .collect()
    }

    fn context(&self, ticket: &Ticket, workspace: PathBuf) -> AgentContext {
        let language = self.language();
        AgentContext {
            ticket_id: ticket.id,
            ticket_code: ticket.code.clone(),
            title: ticket.title.clone(),
            intent: ticket.intent.clone(),
            spec: ticket.spec.clone(),
            workspace,
            agent_role: ticket.agent_role.as_str().to_string(),
            parents: self.parent_context(ticket, language),
            changed_files: ticket.changed_files.clone(),
            language,
        }
    }

    /// Ensure the ticket checkout, returning `(path, log message, level)`.
    fn ticket_workspace(
        &self,
        ticket: &Ticket,
        project: &Project,
        language: Language,
    ) -> (PathBuf, String, &'static str) {
        let root = crate::config::expand_tilde(&project.path);
        let base_branch = ticket
            .parents
            .iter()
            .filter_map(|reference| self.db.get_ticket(reference.id).ok().flatten())
            .find(|parent| !parent.worktree_branch.is_empty())
            .map(|parent| parent.worktree_branch);
        match worktrees::ensure_worktree(
            project,
            self.db.paths(),
            &ticket.code,
            base_branch.as_deref(),
            language,
        ) {
            Ok(info) => {
                let _ = self.db.update_ticket(
                    ticket.id,
                    &crate::db::TicketPatch {
                        worktree_path: Some(info.path.display().to_string()),
                        worktree_branch: Some(info.branch.clone()),
                        ..Default::default()
                    },
                );
                let message = if info.created {
                    match &base_branch {
                        Some(base) => t(
                            language,
                            "log.worktree_created",
                            &[
                                ("branch", &info.branch),
                                ("base", base),
                                ("path", &info.path.display().to_string()),
                            ],
                        ),
                        None => t(
                            language,
                            "log.worktree_created_new",
                            &[
                                ("branch", &info.branch),
                                ("path", &info.path.display().to_string()),
                            ],
                        ),
                    }
                } else {
                    t(
                        language,
                        "log.worktree_reused",
                        &[
                            ("branch", &info.branch),
                            ("path", &info.path.display().to_string()),
                        ],
                    )
                };
                (info.path, message, "info")
            }
            Err(error) => (
                root.clone(),
                t(
                    language,
                    "flow.worktree_unavailable",
                    &[("error", &error.0), ("path", &root.display().to_string())],
                ),
                "warn",
            ),
        }
    }

    fn execute_ticket(&self, ticket_id: i64, run_id: String, project: Project) {
        let language = self.language();
        let Ok(Some(ticket)) = self.db.get_ticket(ticket_id) else {
            return;
        };
        if ticket.status == Status::Running {
            return;
        }
        let config = self.config().get();
        let emit = |level: &str, message: &str| {
            let level = match level {
                "thinking" => LogLevel::Thinking,
                "step" => LogLevel::Step,
                "tool" => LogLevel::Tool,
                "success" => LogLevel::Success,
                "error" => LogLevel::Error,
                "warn" => LogLevel::Warn,
                _ => LogLevel::Info,
            };
            let _ = self.db.add_log(ticket_id, level, message, &run_id);
        };

        let _ = self.db.set_status(ticket_id, Status::Running);
        emit(
            "step",
            &t(
                language,
                "log.run_header",
                &[("code", &ticket.code), ("title", &ticket.title)],
            ),
        );
        if config.effective_dry_run() {
            emit("info", &t(language, "log.dry_run", &[]));
        }
        let (workspace, note, level) = self.ticket_workspace(&ticket, &project, language);
        emit(level, &note);
        if !config.effective_dry_run() && !config.has_credentials() {
            emit("error", &t(language, "log.no_credentials", &[]));
        }
        let context = self.context(&ticket, workspace);
        for parent in &context.parents {
            let files = if parent.changed_files.is_empty() {
                t(language, "log.no_files", &[])
            } else {
                parent.changed_files.join(", ")
            };
            emit(
                "info",
                &t(
                    language,
                    "log.parent_context",
                    &[("code", &parent.code), ("files", &files)],
                ),
            );
        }

        let result: AgentResult = agents::run_agent(ticket.agent_role, &config, &context, &emit);

        if self.stop.load(Ordering::SeqCst) {
            let _ = self.db.set_status(ticket_id, Status::Ready);
            emit(
                "warn",
                &t(language, "log.ticket_cancelled", &[("code", &ticket.code)]),
            );
            return;
        }

        let changed = result.changed_files.clone();
        if result.success {
            let _ = self.db.update_ticket(
                ticket_id,
                &crate::db::TicketPatch {
                    summary: Some(result.summary.clone()),
                    changed_files: Some(changed.clone()),
                    ..Default::default()
                },
            );
            let target = if config.auto_validate {
                Status::Done
            } else {
                Status::Review
            };
            let _ = self.db.set_status(ticket_id, target);
            let mut message = t(
                language,
                "log.ticket_done",
                &[
                    ("code", &ticket.code),
                    ("status", &status_label(language, target.as_str())),
                ],
            );
            if !changed.is_empty() {
                message.push_str(&t(
                    language,
                    "log.files_changed",
                    &[("count", &changed.len().to_string())],
                ));
            }
            emit("success", &message);
        } else {
            let _ = self.db.update_ticket(
                ticket_id,
                &crate::db::TicketPatch {
                    summary: Some(if result.summary.trim().is_empty() {
                        t(language, "log.agent_failed", &[])
                    } else {
                        result.summary.clone()
                    }),
                    changed_files: Some(changed),
                    ..Default::default()
                },
            );
            let _ = self.db.set_status(ticket_id, Status::Review);
            emit(
                "error",
                t(
                    language,
                    "log.ticket_failed",
                    &[
                        ("code", &ticket.code),
                        ("error", result.error.as_deref().unwrap_or("").trim()),
                    ],
                )
                .trim(),
            );
        }
    }

    // ------------------------------------------------------------------ //
    // Spec generation
    // ------------------------------------------------------------------ //

    /// Blocking: call from a worker thread (the UI wraps it in `spawn_spec`).
    pub fn generate_spec(self: &Arc<Self>, ticket_id: i64) -> Option<AgentResult> {
        let language = self.language();
        let ticket = self.db.get_ticket(ticket_id).ok().flatten()?;
        if self
            .active
            .lock()
            .map(|active| active.contains(&ticket_id))
            .unwrap_or(false)
        {
            return Some(AgentResult::failed(t(language, "flow.spec_busy", &[])));
        }
        {
            let mut active = self.active.lock().expect("active set poisoned");
            active.insert(ticket_id);
        }
        let config = self.config().get();
        let run_id = Uuid::new_v4().to_string();
        let emit = |level: &str, message: &str| {
            let level = match level {
                "thinking" => LogLevel::Thinking,
                "step" => LogLevel::Step,
                "tool" => LogLevel::Tool,
                "success" => LogLevel::Success,
                "error" => LogLevel::Error,
                "warn" => LogLevel::Warn,
                _ => LogLevel::Info,
            };
            let _ = self.db.add_log(ticket_id, level, message, &run_id);
        };
        if ticket.status == Status::Backlog {
            let _ = self.db.set_status(ticket_id, Status::Spec);
        }
        emit(
            "step",
            &t(language, "log.spec_start", &[("code", &ticket.code)]),
        );
        let workspace = match ticket
            .project_id
            .and_then(|id| self.db.get_project(id).ok().flatten())
        {
            Some(project) => crate::config::expand_tilde(&project.path),
            None => config.workspace(),
        };
        let result = if !workspace.is_dir() {
            let message = t(
                language,
                "flow.project_missing",
                &[("path", &workspace.display().to_string())],
            );
            emit("error", &message);
            AgentResult::failed(message)
        } else {
            let context = self.context(&ticket, workspace);
            agents::run_spec(&config, &context, &emit)
        };
        if result.success && !result.summary.trim().is_empty() {
            let _ = self.db.update_ticket(
                ticket_id,
                &crate::db::TicketPatch {
                    spec: Some(result.summary.clone()),
                    ..Default::default()
                },
            );
            emit(
                "success",
                &t(
                    language,
                    "log.spec_saved",
                    &[("count", &result.summary.chars().count().to_string())],
                ),
            );
        } else {
            emit(
                "error",
                &t(
                    language,
                    "log.spec_failed",
                    &[(
                        "error",
                        result
                            .error
                            .as_deref()
                            .filter(|value| !value.trim().is_empty())
                            .unwrap_or(&t(language, "log.spec_empty", &[])),
                    )],
                ),
            );
        }
        if let Ok(mut active) = self.active.lock() {
            active.remove(&ticket_id);
        }
        Some(result)
    }

    /// Fire-and-forget spec generation for the UI (a background thread).
    pub fn spawn_spec(self: &Arc<Self>, ticket_id: i64) {
        let orchestrator = self.clone();
        std::thread::Builder::new()
            .name(format!("cascade-spec-{ticket_id}"))
            .spawn(move || {
                let _ = orchestrator.generate_spec(ticket_id);
            })
            .ok();
    }

    pub fn is_active(&self, ticket_id: i64) -> bool {
        self.active
            .lock()
            .map(|active| active.contains(&ticket_id))
            .unwrap_or(false)
    }
}
