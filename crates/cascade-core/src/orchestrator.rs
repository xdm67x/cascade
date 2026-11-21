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

use crate::agents::{self, planner, AgentContext, AgentResult, ParentContext};
use crate::config::{AppConfig, ConfigManager};
use crate::dag;
use crate::db::{Database, TicketPatch};
use crate::i18n::{status_label, t, Language};
use crate::models::{FlowState, LogLevel, PrState, Project, ReviewVerdict, Role, Status, Ticket};
use crate::pull_requests::{self, PublishOutcome};
use crate::worktrees;

pub struct Orchestrator {
    db: Arc<Database>,
    state: Mutex<FlowState>,
    active: Mutex<BTreeSet<i64>>,
    stop: Arc<AtomicBool>,
    /// True while the orchestrator agent is planning a feature.
    planning: Arc<AtomicBool>,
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
            planning: Arc::new(AtomicBool::new(false)),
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
        state.planning = self.planning.load(Ordering::SeqCst);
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
        self.state.lock().expect("flow state poisoned").project_id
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
            planning: false,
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
            planning: false,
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
            // The orchestrator files new tickets in the backlog: the flow
            // promotes the unblocked ones to Architecture so a freshly planned
            // feature runs without dragging every card by hand.
            let mut promoted = false;
            for ticket in &tickets {
                if self.stop.load(Ordering::SeqCst) {
                    break;
                }
                if ticket.status == Status::Backlog && !ticket.blocked() {
                    let _ = self.db.set_status(ticket.id, Status::Architecture);
                    let _ = self.db.add_log(
                        ticket.id,
                        LogLevel::Info,
                        &t(language, "log.promoted", &[("code", &ticket.code)]),
                        "",
                    );
                    promoted = true;
                }
            }
            if promoted {
                // Re-read the board next iteration so the promoted tickets are
                // scheduled instead of the empty backlog snapshot.
                continue;
            }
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
                .filter(|ticket| ticket.status == Status::Architecture)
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
            diff: String::new(),
            pr_url: ticket.pr_url.clone(),
            review_notes: ticket.review_notes.clone(),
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
                let resolved_base = base_branch
                    .clone()
                    .unwrap_or_else(|| project.default_branch.trim().to_string());
                let _ = self.db.update_ticket(
                    ticket.id,
                    &crate::db::TicketPatch {
                        worktree_path: Some(info.path.display().to_string()),
                        worktree_branch: Some(info.branch.clone()),
                        base_branch: Some(resolved_base),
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
        // The agent type is read here, *before* the ticket moves to Running: the
        // column it comes from decides who executes it (Ready → Architect,
        // Review → Reviewer, Spec → Spec). `set_status` below rewrites the
        // derived role, so re-reading the ticket after it would silently turn
        // every run into a Coder run — never call `get_ticket` in between.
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
        } else if let Some(harness) = config.resolved_harness() {
            emit(
                "info",
                &t(language, "log.harness", &[("harness", harness.label())]),
            );
        } else {
            emit("warn", &t(language, "flow.no_harness", &[]));
        }
        let (workspace, note, level) = self.ticket_workspace(&ticket, &project, language);
        emit(level, &note);
        let context = self.context(&ticket, workspace.clone());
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
            let _ = self.db.set_status(ticket_id, Status::Architecture);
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
                &TicketPatch {
                    summary: Some(result.summary.clone()),
                    changed_files: Some(changed.clone()),
                    ..Default::default()
                },
            );
            // The worktree patch above (branch, base) is now persisted: reload
            // so the publication step sees the real branch.
            let ticket = self
                .db
                .get_ticket(ticket_id)
                .ok()
                .flatten()
                .unwrap_or_else(|| ticket.clone());

            // 1. Publication — commit, push and open (or reuse) the PR.
            self.publish_ticket(&ticket, &project, &config, &emit);
            if self.stopped(Status::Architecture, &ticket, &emit) {
                return;
            }

            // 2. Review — the Reviewer agent gets the bounded diff.
            let verdict = self.review_ticket(&ticket, &project, workspace, &config, &emit);
            if self.stopped(Status::Architecture, &ticket, &emit) {
                return;
            }

            // 3. Decision — merge an approved PR, otherwise bounce to Ready.
            let mut target = Status::Review;
            if verdict == ReviewVerdict::Approved && config.auto_validate {
                let fresh = self
                    .db
                    .get_ticket(ticket_id)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| ticket.clone());
                target = match self.merge_and_finish(&fresh, &project, &config, &emit) {
                    Ok(()) => Status::Done,
                    Err(_) => Status::Review,
                };
            } else if verdict == ReviewVerdict::ChangesRequested {
                let _ = self.db.set_status(ticket_id, Status::Architecture);
                target = Status::Architecture;
            } else {
                let _ = self.db.set_status(ticket_id, Status::Review);
            }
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
    // Pull request phases: publish → review → merge
    // ------------------------------------------------------------------ //

    /// Stop requested between two phases: the ticket goes back to Ready (the
    /// next run republishes onto the same branch, idempotently).
    fn stopped(&self, status: Status, ticket: &Ticket, emit: &dyn Fn(&str, &str)) -> bool {
        if !self.stop.load(Ordering::SeqCst) {
            return false;
        }
        let _ = self.db.set_status(ticket.id, status);
        emit(
            "warn",
            &t(
                self.language(),
                "log.ticket_cancelled",
                &[("code", &ticket.code)],
            ),
        );
        true
    }

    /// Phase 1 — commit the worktree, push and open (or reuse) the PR.
    ///
    /// `None` means nothing was published: automatic PRs are disabled, or the
    /// agent ran in the main repository because no worktree was available.
    fn publish_ticket(
        &self,
        ticket: &Ticket,
        project: &Project,
        config: &AppConfig,
        emit: &dyn Fn(&str, &str),
    ) -> Option<PublishOutcome> {
        let language = self.language();
        if !config.auto_pr {
            emit("info", &t(language, "log.pr_disabled", &[]));
            return None;
        }
        let worktree = crate::config::expand_tilde(&ticket.worktree_path);
        if ticket.worktree_path.trim().is_empty() || !worktree.is_dir() {
            emit(
                "warn",
                &t(language, "log.pr_no_worktree", &[("code", &ticket.code)]),
            );
            return None;
        }
        let base_branch = if ticket.base_branch.trim().is_empty() {
            project.default_branch.trim().to_string()
        } else {
            ticket.base_branch.trim().to_string()
        };
        let branch = if ticket.worktree_branch.trim().is_empty() {
            worktrees::branch_for(&ticket.code)
        } else {
            ticket.worktree_branch.trim().to_string()
        };

        // Dry-run never touches git or the network: the PR is simulated so the
        // whole lifecycle (open → reviewed → merged) stays observable.
        if config.effective_dry_run() {
            let outcome = PublishOutcome {
                commit_sha: None,
                pushed: false,
                pr: Some(pull_requests::PullRequest {
                    url: String::new(),
                    number: None,
                    state: PrState::Open,
                }),
                mode: pull_requests::PrMode::Local,
                skipped_reason: Some("dry-run".to_string()),
                reused: false,
            };
            self.persist_publication(ticket, &outcome, &base_branch);
            emit(
                "info",
                &t(language, "log.pr_simulated", &[("branch", &branch)]),
            );
            return Some(outcome);
        }

        let title = ticket.title.clone();
        let body: String = if ticket.spec.trim().is_empty() {
            ticket.intent.trim().to_string()
        } else {
            ticket.spec.trim().chars().take(4_000).collect()
        };
        match pull_requests::publish(
            project,
            self.db.paths(),
            &ticket.code,
            &branch,
            &base_branch,
            &title,
            &body,
        ) {
            Ok(outcome) => {
                self.log_publication(&outcome, &branch, language, emit);
                self.persist_publication(ticket, &outcome, &base_branch);
                Some(outcome)
            }
            Err(error) => {
                emit(
                    "warn",
                    &t(language, "log.pr_local_mode", &[("reason", &error.0)]),
                );
                None
            }
        }
    }

    fn persist_publication(&self, ticket: &Ticket, outcome: &PublishOutcome, base_branch: &str) {
        let (url, number, state) = match &outcome.pr {
            Some(pr) => (Some(pr.url.clone()), pr.number, Some(pr.state)),
            None => (None, None, None),
        };
        let _ = self.db.update_ticket(
            ticket.id,
            &TicketPatch {
                pr_url: url,
                pr_number: number,
                pr_state: state,
                base_branch: Some(base_branch.to_string()),
                ..Default::default()
            },
        );
    }

    fn log_publication(
        &self,
        outcome: &PublishOutcome,
        branch: &str,
        language: Language,
        emit: &dyn Fn(&str, &str),
    ) {
        if let Some(sha) = &outcome.commit_sha {
            let short: String = sha.chars().take(8).collect();
            emit(
                "success",
                &t(
                    language,
                    "log.pr_commit",
                    &[("sha", &short), ("branch", branch)],
                ),
            );
        }
        if outcome.pushed {
            emit("info", &t(language, "log.pr_push", &[("branch", branch)]));
        }
        match outcome.skipped_reason.as_deref() {
            Some("no-changes") => {
                emit("info", &t(language, "log.pr_no_changes", &[]));
                return;
            }
            // Dry-run already logged its simulation line.
            Some("dry-run") => {}
            Some(reason) => emit(
                "warn",
                &t(language, "log.pr_local_mode", &[("reason", reason)]),
            ),
            None => {}
        }
        if let Some(pr) = &outcome.pr {
            let key = if outcome.reused {
                "log.pr_reused"
            } else {
                "log.pr_created"
            };
            let target = if pr.url.trim().is_empty() {
                branch.to_string()
            } else {
                pr.url.clone()
            };
            emit("info", &t(language, key, &[("url", &target)]));
        }
    }

    /// Phase 2 — Reviewer pass over the bounded diff; persists verdict + notes.
    fn review_ticket(
        &self,
        ticket: &Ticket,
        project: &Project,
        workspace: PathBuf,
        config: &AppConfig,
        emit: &dyn Fn(&str, &str),
    ) -> ReviewVerdict {
        let language = self.language();
        let _ = self.db.set_status(ticket.id, Status::Review);
        emit(
            "step",
            &t(language, "log.review_start", &[("code", &ticket.code)]),
        );
        let diff = if config.effective_dry_run() {
            // Offline: the dry Reviewer works from the changed-file list.
            String::new()
        } else {
            let base = if ticket.base_branch.trim().is_empty() {
                project.default_branch.as_str()
            } else {
                ticket.base_branch.trim()
            };
            pull_requests::review_diff(&workspace, base)
        };
        let mut context = self.context(ticket, workspace);
        context.diff = diff;
        let result = agents::run_agent(Role::Reviewer, config, &context, emit);
        let verdict = agents::parse_verdict(&result.summary);
        let notes = if result.summary.trim().is_empty() {
            result.error.unwrap_or_default()
        } else {
            result.summary
        };
        let _ = self.db.update_ticket(
            ticket.id,
            &TicketPatch {
                review_verdict: Some(verdict),
                review_notes: Some(notes),
                ..Default::default()
            },
        );
        match verdict {
            ReviewVerdict::Approved => emit("success", &t(language, "log.review_approved", &[])),
            ReviewVerdict::ChangesRequested => emit(
                "warn",
                &t(language, "log.review_changes", &[("code", &ticket.code)]),
            ),
            ReviewVerdict::None => {}
        }
        verdict
    }

    /// Phase 3 — merge the approved PR and finish the ticket.
    ///
    /// On conflict the repository is aborted and the ticket stays in `Review`
    /// so the human can retry.
    fn merge_and_finish(
        &self,
        ticket: &Ticket,
        project: &Project,
        config: &AppConfig,
        emit: &dyn Fn(&str, &str),
    ) -> Result<(), String> {
        let language = self.language();
        let branch = if ticket.worktree_branch.trim().is_empty() {
            worktrees::branch_for(&ticket.code)
        } else {
            ticket.worktree_branch.trim().to_string()
        };
        // Local merges always land in the project's default branch; the ticket
        // base branch is only the review diff base (stacked PRs are out of scope).
        let merge_target = project.default_branch.trim().to_string();
        let target = if ticket.pr_url.trim().is_empty() {
            branch.clone()
        } else {
            ticket.pr_url.clone()
        };
        let has_pr = ticket.pr_state != PrState::None;

        // Without a PR (automatic PRs disabled) there is nothing to merge: the
        // approved work simply finishes, as before. An already merged PR (found
        // by `gh pr list` on a relaunch) only needs the ticket to be finished.
        if ticket.pr_state == PrState::Open && !config.effective_dry_run() {
            let repo = crate::config::expand_tilde(&project.path);
            let result = match ticket.pr_number {
                Some(number) if pull_requests::gh_available() => pull_requests::merge_pr(
                    &repo,
                    &pull_requests::PullRequest {
                        url: ticket.pr_url.clone(),
                        number: Some(number),
                        state: PrState::Open,
                    },
                ),
                _ => pull_requests::merge_local(&repo, &branch, &merge_target),
            };
            if let Err(error) = result {
                emit(
                    "error",
                    &t(language, "log.pr_merge_failed", &[("error", &error.0)]),
                );
                let _ = self.db.set_status(ticket.id, Status::Review);
                return Err(error.0);
            }
        }

        if has_pr {
            let _ = self.db.update_ticket(
                ticket.id,
                &TicketPatch {
                    pr_state: Some(PrState::Merged),
                    ..Default::default()
                },
            );
        }
        let _ = self.db.set_status(ticket.id, Status::Done);
        if has_pr {
            emit(
                "success",
                &t(language, "log.pr_merged", &[("target", &target)]),
            );
        }
        Ok(())
    }

    /// Public UI entry point: merge the PR of a ticket in `Review` and finish it.
    ///
    /// Blocking (git/gh): the UI calls it from a worker thread.
    pub fn merge_ticket_pr(&self, ticket_id: i64) -> (bool, String) {
        let language = self.language();
        let Some(ticket) = self.db.get_ticket(ticket_id).ok().flatten() else {
            return (false, t(language, "error.pr_ticket_missing", &[]));
        };
        if ticket.status != Status::Review {
            return (false, t(language, "error.pr_not_review", &[]));
        }
        if !ticket.pr_state.mergeable() {
            return (false, t(language, "error.pr_already_merged", &[]));
        }
        let Some(project) = ticket
            .project_id
            .and_then(|id| self.db.get_project(id).ok().flatten())
        else {
            return (false, t(language, "flow.ticket_no_project", &[]));
        };
        let run_id = self
            .run_id
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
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
        let config = self.config().get();
        match self.merge_and_finish(&ticket, &project, &config, &emit) {
            Ok(()) => (true, t(language, "state.pr_merged", &[])),
            Err(error) => (
                false,
                t(language, "log.pr_merge_failed", &[("error", &error)]),
            ),
        }
    }

    // ------------------------------------------------------------------ //
    // Feature planning (orchestrator agent)
    // ------------------------------------------------------------------ //

    /// Decompose a feature brief into backlog tickets, asynchronously.
    ///
    /// The orchestrator agent runs in the project workspace (read-only
    /// exploration), then the tickets and their dependencies are persisted in
    /// one pass. Returns immediately; the UI polls the flow state and the
    /// database signature to show the new backlog.
    pub fn launch_task(
        self: &Arc<Self>,
        project_id: Option<i64>,
        title: &str,
        intent: &str,
    ) -> (bool, String) {
        let language = self.language();
        if self.planning.load(Ordering::SeqCst) {
            return (false, t(language, "plan.already_running", &[]));
        }
        if intent.trim().is_empty() {
            return (false, t(language, "plan.intent_required", &[]));
        }
        let project = match project_id {
            Some(id) => self.db.get_project(id).ok().flatten(),
            None => self.db.active_project().ok().flatten(),
        };
        let Some(project) = project else {
            return (false, t(language, "flow.no_project", &[]));
        };
        if !crate::config::expand_tilde(&project.path).is_dir() {
            let message = t(language, "flow.project_missing", &[("path", &project.path)]);
            return (false, message);
        }

        self.planning.store(true, Ordering::SeqCst);
        if let Ok(mut state) = self.state.lock() {
            state.planning = true;
            state.project_id = Some(project.id);
            state.message = t(language, "plan.running", &[("title", title.trim())]);
        }

        let orchestrator = self.clone();
        let title = title.trim().to_string();
        let intent = intent.trim().to_string();
        std::thread::Builder::new()
            .name("cascade-orchestrator".into())
            .spawn(move || {
                orchestrator.plan_feature(project, title, intent);
                orchestrator.planning.store(false, Ordering::SeqCst);
                if let Ok(mut state) = orchestrator.state.lock() {
                    state.planning = false;
                    state.project_id = None;
                }
            })
            .ok();

        (true, t(language, "plan.launched", &[]))
    }

    pub fn is_planning(&self) -> bool {
        self.planning.load(Ordering::SeqCst)
    }

    /// Blocking body of [`launch_task`]: plan, create tickets, link them.
    fn plan_feature(&self, project: Project, title: String, intent: String) {
        let language = self.language();
        let config = self.config().get();
        let workspace = crate::config::expand_tilde(&project.path);
        let run_id = Uuid::new_v4().to_string();
        let lines = std::sync::Mutex::new(Vec::new());
        {
            let mut trail = lines.lock().expect("plan trail poisoned");
            trail.push((
                LogLevel::Step,
                t(
                    language,
                    "plan.log_header",
                    &[("title", if title.is_empty() { &intent } else { &title })],
                ),
            ));
            if config.effective_dry_run() {
                trail.push((LogLevel::Info, t(language, "log.dry_run", &[])));
            }
        }

        let outcome = {
            let record = |level: &str, message: &str| {
                let level = match level {
                    "thinking" => LogLevel::Thinking,
                    "step" => LogLevel::Step,
                    "tool" => LogLevel::Tool,
                    "success" => LogLevel::Success,
                    "error" => LogLevel::Error,
                    "warn" => LogLevel::Warn,
                    _ => LogLevel::Info,
                };
                lines
                    .lock()
                    .expect("plan trail poisoned")
                    .push((level, message.to_string()));
            };
            planner::plan(&config, &workspace, &title, &intent, language, &record)
        };
        let mut lines = lines.into_inner().expect("plan trail poisoned");

        if outcome.tickets.is_empty() {
            let message = outcome
                .error
                .clone()
                .unwrap_or_else(|| t(language, "plan.empty", &[]));
            self.set_message(message);
            return;
        }

        // Index in the plan -> created ticket id (`None` when creation failed),
        // so a failed insert never shifts the dependencies of its neighbours.
        let mut by_index: Vec<Option<i64>> = Vec::with_capacity(outcome.tickets.len());
        let mut created = 0usize;
        for planned in &outcome.tickets {
            match self.db.create_ticket(
                Some(project.id),
                &planned.title,
                &planned.intent,
                Status::Backlog,
                &planned.spec,
            ) {
                Ok(ticket) => {
                    lines.push((
                        LogLevel::Success,
                        t(
                            language,
                            "plan.log_created",
                            &[("code", &ticket.code), ("title", &ticket.title)],
                        ),
                    ));
                    by_index.push(Some(ticket.id));
                    created += 1;
                }
                Err(error) => {
                    lines.push((
                        LogLevel::Error,
                        t(
                            language,
                            "plan.log_failed",
                            &[("title", &planned.title), ("error", &error.to_string())],
                        ),
                    ));
                    by_index.push(None);
                }
            }
        }

        for (index, planned) in outcome.tickets.iter().enumerate() {
            let Some(Some(ticket_id)) = by_index.get(index) else {
                continue;
            };
            let parents: Vec<i64> = planned
                .depends_on
                .iter()
                .filter_map(|parent| by_index.get(*parent).copied().flatten())
                .collect();
            if parents.is_empty() {
                continue;
            }
            match self.db.set_dependencies(*ticket_id, &parents) {
                Ok((true, _)) => lines.push((
                    LogLevel::Info,
                    t(
                        language,
                        "plan.log_deps",
                        &[
                            ("count", &parents.len().to_string()),
                            (
                                "ids",
                                &parents
                                    .iter()
                                    .map(|id| id.to_string())
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            ),
                        ],
                    ),
                )),
                Ok((false, message)) | Err(crate::db::DbError::Message(message)) => {
                    lines.push((LogLevel::Warn, message))
                }
                Err(error) => lines.push((
                    LogLevel::Warn,
                    t(
                        language,
                        "plan.log_failed",
                        &[("title", &planned.title), ("error", &error.to_string())],
                    ),
                )),
            }
        }

        // The plan itself lives in the log of its first ticket: that is where
        // the user looks when the decomposition needs a second pass.
        if let Some(Some(first)) = by_index.first() {
            for (level, message) in &lines {
                let _ = self.db.add_log(*first, *level, message, &run_id);
            }
        }
        self.set_message(t(
            language,
            "plan.done",
            &[
                ("count", &created.to_string()),
                ("title", if title.is_empty() { &intent } else { &title }),
            ],
        ));
    }

    pub fn is_active(&self, ticket_id: i64) -> bool {
        self.active
            .lock()
            .map(|active| active.contains(&ticket_id))
            .unwrap_or(false)
    }
}
