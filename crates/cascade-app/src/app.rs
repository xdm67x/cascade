//! Cascade desktop application: shared state, header, layout and the polling
//! loop that keeps the views in sync with the SQLite database and the agent
//! orchestrator.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use cascade_core::agent_status::AgentBoard;
use cascade_core::config::{AppPaths, ConfigManager};
use cascade_core::db::{Database, TicketPatch};
use cascade_core::i18n;
use cascade_core::i18n::{t, Language};
use cascade_core::models::{Edge, FlowState, LogEntry, LogLevel, Project, Stats, Status, Ticket};
use cascade_core::orchestrator::{Orchestrator, TicketDeleteError};
use cascade_core::theme as th;

use crate::forms::{NewProjectForm, NewTaskForm, NewTicketForm, SettingsForm};
use crate::markdown_editor::MarkdownEditor;
use crate::widgets::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Spec,
    Console,
    Result,
}

#[derive(Clone, PartialEq)]
pub enum Modal {
    NewTask,
    NewTicket,
    NewProject,
    Settings,
    ConfirmDelete(i64),
    ConfirmDeleteProject(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Positive,
    Warning,
    Negative,
}

pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub serial: u64,
}

/// Outcome of comparing the spec stored in the database with the drawer's
/// textarea (see [`spec_sync_decision`]).
#[derive(Clone, Debug, PartialEq, Eq)]
enum SpecSync {
    /// `db_spec == snapshot`: nothing to do, even if the user edited the field.
    InSync,
    /// The database changed and the field still holds the snapshot: adopt it.
    Adopt(String),
    /// The database changed but the user edited the field: keep the edits and
    /// offer a manual reload.
    Conflict,
}

/// Decides whether the spec textarea must be refreshed from the database.
///
/// Pure (no GPUI): `db_spec` is the ticket's spec as loaded from SQLite,
/// `loaded` is the last value pushed into the textarea, and `current` is what
/// the textarea holds right now. Local edits are never overwritten.
fn spec_sync_decision(db_spec: &str, loaded: &str, current: &str) -> SpecSync {
    if db_spec == loaded {
        SpecSync::InSync
    } else if current == loaded {
        SpecSync::Adopt(db_spec.to_string())
    } else {
        SpecSync::Conflict
    }
}

/// Context menu opened by a right click on a board card.
///
/// Only one exists at a time (`Cascade::card_menu`); it is anchored at the
/// pointer position, in window coordinates, captured on the mouse down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardMenu {
    pub ticket_id: i64,
    pub position: Point<Pixels>,
}

pub struct Cascade {
    pub db: Arc<Database>,
    pub orchestrator: Arc<Orchestrator>,
    pub config: Arc<ConfigManager>,
    #[allow(dead_code)]
    pub paths: AppPaths,

    pub projects: Vec<Project>,
    pub active_project_id: Option<i64>,
    pub tickets: Vec<Ticket>,
    pub edges: Vec<Edge>,
    pub stats: Stats,
    pub signature: String,
    pub flow: FlowState,
    /// Last board computed off the UI thread; `render` only reads this.
    pub agents: AgentBoard,
    pub agents_panel_open: bool,
    /// A background `Orchestrator::agents` query is in flight.
    agents_pending: bool,

    pub selected: Option<i64>,
    /// Column highlighted under the pointer during a drag.
    pub drag_target: Option<Status>,
    /// Ticket being dragged, shown in the drop placeholder.
    pub drag_card: Option<(String, String)>,
    /// Right-click menu of a card, `None` when closed.
    pub card_menu: Option<CardMenu>,
    /// Focused while the card menu is open so that Escape reaches it (key
    /// events only travel along the focused element's dispatch path).
    pub card_menu_focus: FocusHandle,
    pub tab: DrawerTab,
    pub logs: Vec<LogEntry>,
    pub log_cursor: i64,

    #[allow(dead_code)]
    pub scroll_board: ScrollHandle,
    pub scroll_console: ScrollHandle,

    pub modal: Option<Modal>,
    pub toast: Option<Toast>,
    toast_serial: u64,

    pub drawer_title: Entity<InputState>,
    pub drawer_intent: Entity<TextareaState>,
    /// Tampon WYSIWYG de la spécification (Markdown brut en base).
    pub drawer_editor: Entity<MarkdownEditor>,
    pub drawer_form_ticket: Option<i64>,
    /// Instantané de la dernière valeur poussée dans `drawer_editor`
    /// (base de comparaison pour détecter « la base a changé » vs
    /// « l'utilisateur a édité »).
    drawer_loaded_spec: String,
    /// Vrai quand la base contient une spec différente mais que des éditions
    /// locales empêchent l'auto-remplacement.
    pub(crate) spec_refresh_pending: bool,

    pub new_task: NewTaskForm,
    pub new_ticket: NewTicketForm,
    pub new_project: NewProjectForm,
    pub settings: SettingsForm,
    settings_loaded: bool,

    /// Switch state of the "delete project" confirmation modal.
    pub delete_project_worktrees: bool,
    /// Tickets whose deletion runs on a background thread (`git worktree
    /// remove` may take seconds).
    pub deleting_tickets: BTreeSet<i64>,
    /// Last failed deletion `(ticket id, message)`, shown in the drawer until
    /// the selection or project changes, or a deletion succeeds.
    pub delete_error: Option<(i64, String)>,
}

impl Cascade {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = AppPaths::resolve();
        paths.ensure().ok();
        let config = ConfigManager::load(&paths);
        let seed = std::env::var("CASCADE_NO_SEED").is_err();
        let db = Database::open(paths.clone(), config.clone(), seed)
            .expect("failed to open the Cascade database");
        let orchestrator = Orchestrator::new(db.clone());

        let mut app = Cascade {
            db: db.clone(),
            orchestrator,
            config,
            paths,
            projects: Vec::new(),
            active_project_id: None,
            tickets: Vec::new(),
            edges: Vec::new(),
            stats: Stats::default(),
            signature: String::new(),
            flow: FlowState::default(),
            agents: AgentBoard::default(),
            agents_panel_open: false,
            agents_pending: false,
            selected: None,
            drag_target: None,
            drag_card: None,
            card_menu: None,
            card_menu_focus: cx.focus_handle(),
            tab: DrawerTab::Spec,
            logs: Vec::new(),
            log_cursor: 0,
            scroll_board: ScrollHandle::new(),
            scroll_console: ScrollHandle::new(),
            modal: None,
            toast: None,
            toast_serial: 0,
            drawer_title: cx.new(|cx| InputState::new(window, cx)),
            drawer_intent: cx.new(|cx| TextareaState::new(window, cx)),
            drawer_editor: cx.new(|cx| MarkdownEditor::new("", window, cx)),
            drawer_form_ticket: None,
            drawer_loaded_spec: String::new(),
            spec_refresh_pending: false,
            new_task: NewTaskForm::new(window, cx),
            new_ticket: NewTicketForm::new(window, cx),
            new_project: NewProjectForm::new(window, cx),
            settings: SettingsForm::new(window, cx),
            settings_loaded: false,
            delete_project_worktrees: false,
            deleting_tickets: BTreeSet::new(),
            delete_error: None,
        };
        app.reload();
        app.apply_debug_view();
        app.refresh_agents(cx);
        app.start_polling(cx);
        app
    }

    /// Open a modal or the drawer without clicking around:
    /// `CASCADE_DEBUG_VIEW=drawer`, `console`, `result`, `agents`, `new-task`,
    /// `new-ticket`, `new-project`, `settings`. Used for design review and
    /// screenshot harnesses.
    fn apply_debug_view(&mut self) {
        let Ok(view) = std::env::var("CASCADE_DEBUG_VIEW") else {
            return;
        };
        let first = self.tickets.first().map(|ticket| ticket.id);
        match view.as_str() {
            "drawer" => self.selected = first,
            "console" => {
                self.selected = first;
                self.tab = DrawerTab::Console;
            }
            "result" => {
                self.selected = first;
                self.tab = DrawerTab::Result;
            }
            "agents" => self.agents_panel_open = true,
            "new-task" => self.modal = Some(Modal::NewTask),
            "new-ticket" => self.modal = Some(Modal::NewTicket),
            "new-project" => self.modal = Some(Modal::NewProject),
            "settings" => self.modal = Some(Modal::Settings),
            _ => {}
        }
        if let Some(id) = self.selected {
            if let Ok(entries) = self.db.logs(id, 0, 600) {
                self.log_cursor = entries.last().map(|entry| entry.id).unwrap_or(0);
                self.logs = entries;
            }
        }
    }

    // ------------------------------------------------------------------ //
    // Data
    // ------------------------------------------------------------------ //

    pub fn language(&self) -> Language {
        self.config.language()
    }

    pub fn tr(&self, key: &str) -> String {
        t(self.language(), key, &[])
    }

    pub fn project(&self) -> Option<&Project> {
        let id = self.active_project_id?;
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn ticket(&self, id: i64) -> Option<&Ticket> {
        self.tickets.iter().find(|ticket| ticket.id == id)
    }

    pub fn selected_ticket(&self) -> Option<&Ticket> {
        self.selected.and_then(|id| self.ticket(id))
    }

    pub fn reload(&mut self) {
        self.projects = self.db.list_projects().unwrap_or_default();
        let configured = self.config.get().active_project_id;
        let ids: Vec<i64> = self.projects.iter().map(|project| project.id).collect();
        self.active_project_id = configured
            .filter(|id| ids.contains(id))
            .or_else(|| ids.first().copied());
        if let Some(id) = self.active_project_id {
            if configured != Some(id) {
                let _ = self.db.set_active_project(Some(id));
            }
        }
        self.reload_board();
        self.flow = self.orchestrator.snapshot();
    }

    pub fn reload_board(&mut self) {
        self.tickets = self
            .db
            .list_tickets(self.active_project_id)
            .unwrap_or_default();
        self.edges = self.db.edges(self.active_project_id).unwrap_or_default();
        self.stats = self.db.stats(self.active_project_id).unwrap_or_default();
        self.signature = self
            .db
            .signature(self.active_project_id)
            .unwrap_or_default();
        if let Some(id) = self.selected {
            if self.ticket(id).is_none() {
                self.selected = None;
            }
        }
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let alive = this.update(cx, |this, cx| this.poll(cx)).is_ok();
            if !alive {
                break;
            }
        })
        .detach();
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let signature = self
            .db
            .signature(self.active_project_id)
            .unwrap_or_default();
        let flow = self.orchestrator.snapshot();
        let flow_changed = flow.running != self.flow.running
            || flow.active != self.flow.active
            || flow.message != self.flow.message;
        if signature != self.signature {
            self.reload();
            cx.notify();
        } else if flow_changed {
            self.flow = flow;
            cx.notify();
        }
        self.refresh_agents(cx);
        self.poll_logs(cx);
    }

    /// Recompute the agents board on a worker thread: `Orchestrator::agents`
    /// queries SQLite and probes `PATH`, so it never runs on the UI thread.
    /// Does nothing while the panel is closed or a query is already in flight.
    pub fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        if !self.agents_panel_open || self.agents_pending {
            return;
        }
        self.agents_pending = true;
        let orchestrator = self.orchestrator.clone();
        let project_id = self.active_project_id;
        cx.spawn(async move |this, cx| {
            let board = cx
                .background_executor()
                .spawn(async move { orchestrator.agents(project_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.agents_pending = false;
                if this.active_project_id == project_id && board != this.agents {
                    this.agents = board;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_agents_panel(&mut self, cx: &mut Context<Self>) {
        self.agents_panel_open = !self.agents_panel_open;
        self.refresh_agents(cx);
        cx.notify();
    }

    fn poll_logs(&mut self, cx: &mut Context<Self>) {
        let Some(ticket_id) = self.selected else {
            return;
        };
        if let Ok(entries) = self.db.logs(ticket_id, self.log_cursor, 400) {
            if !entries.is_empty() {
                self.log_cursor = entries.last().map(|entry| entry.id).unwrap_or(0);
                self.logs.extend(entries);
                if self.logs.len() > 1200 {
                    let excess = self.logs.len() - 1200;
                    self.logs.drain(0..excess);
                }
                if self.tab == DrawerTab::Console {
                    self.scroll_console.scroll_to_bottom();
                    cx.notify();
                }
            }
        }
    }

    pub fn toast(&mut self, message: impl Into<String>, kind: ToastKind, cx: &mut Context<Self>) {
        self.toast_serial += 1;
        let serial = self.toast_serial;
        self.toast = Some(Toast {
            message: message.into(),
            kind,
            serial,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(4200))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().map(|toast| toast.serial) == Some(serial) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ //
    // Navigation
    // ------------------------------------------------------------------ //

    pub fn select(&mut self, ticket_id: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = ticket_id;
        self.delete_error = None;
        self.logs.clear();
        self.log_cursor = 0;
        self.tab = DrawerTab::Spec;
        self.drawer_form_ticket = None;
        if let Some(id) = ticket_id {
            self.load_drawer_form(id, window, cx);
            if let Ok(entries) = self.db.logs(id, 0, 600) {
                self.log_cursor = entries.last().map(|entry| entry.id).unwrap_or(0);
                self.logs = entries;
            }
        }
        cx.notify();
    }

    fn load_drawer_form(&mut self, ticket_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.ticket(ticket_id).cloned() else {
            return;
        };
        if self.drawer_form_ticket != Some(ticket_id) {
            // Selection changed: full load of the form.
            self.drawer_form_ticket = Some(ticket_id);
            let title = ticket.title.clone();
            let intent = ticket.intent.clone();
            let spec = ticket.spec.clone();
            self.drawer_title
                .update(cx, |state, cx| state.set_value(title, window, cx));
            self.drawer_intent
                .update(cx, |state, cx| state.set_value(intent, window, cx));
            self.push_spec_to_editor(&spec, window, cx);
            self.drawer_loaded_spec = ticket.spec;
            self.spec_refresh_pending = false;
        } else {
            // Same ticket: the agent (or any external write) may have stored a
            // new spec since the last frame.
            self.sync_spec_editor(&ticket, window, cx);
        }
    }

    /// Replace the editor content with `spec` and take it as the saved
    /// baseline (`set_source` alone leaves `is_dirty()` comparing to the old one).
    fn push_spec_to_editor(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.drawer_editor.update(cx, |editor, cx| {
            editor.set_source(spec, window, cx);
            editor.mark_saved(spec, cx);
        });
    }

    /// Refresh the spec editor when the database holds a newer spec. Called
    /// from the render path: it needs `&mut Window` for `set_value`, and the
    /// frame was already scheduled by the poller, so no extra `cx.notify()`.
    fn sync_spec_editor(&mut self, ticket: &Ticket, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.drawer_editor.read(cx).source(cx);
        match spec_sync_decision(&ticket.spec, &self.drawer_loaded_spec, &current) {
            SpecSync::InSync => {
                self.spec_refresh_pending = false;
            }
            SpecSync::Adopt(spec) => {
                self.push_spec_to_editor(&spec, window, cx);
                self.drawer_loaded_spec = spec;
                self.spec_refresh_pending = false;
            }
            SpecSync::Conflict => {
                self.spec_refresh_pending = true;
            }
        }
    }

    /// Push the ticket as stored in the database back into the drawer form,
    /// discarding local edits (target of the "Reload" button).
    pub fn reload_drawer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.selected_ticket().cloned() else {
            return;
        };
        self.drawer_form_ticket = Some(ticket.id);
        let title = ticket.title.clone();
        let intent = ticket.intent.clone();
        let spec = ticket.spec.clone();
        self.drawer_title
            .update(cx, |state, cx| state.set_value(title, window, cx));
        self.drawer_intent
            .update(cx, |state, cx| state.set_value(intent, window, cx));
        self.push_spec_to_editor(&spec, window, cx);
        self.drawer_loaded_spec = ticket.spec;
        self.spec_refresh_pending = false;
        let message = t(self.language(), "drawer.form_reloaded", &[]);
        self.toast(message, ToastKind::Info, cx);
    }

    pub fn switch_project(&mut self, project_id: i64, cx: &mut Context<Self>) {
        let _ = self.db.set_active_project(Some(project_id));
        self.active_project_id = Some(project_id);
        self.selected = None;
        self.drawer_form_ticket = None;
        self.delete_error = None;
        self.reload();
        cx.notify();
    }

    // ------------------------------------------------------------------ //
    // Mutations
    // ------------------------------------------------------------------ //

    pub fn move_ticket(&mut self, ticket_id: i64, status: Status, cx: &mut Context<Self>) {
        let language = self.language();
        self.drag_target = None;
        self.drag_card = None;
        let Some(ticket) = self.ticket(ticket_id).cloned() else {
            return;
        };
        if ticket.status == status {
            return;
        }
        if ticket.status == Status::Running {
            self.toast(
                t(language, "state.ticket_locked", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        if status == Status::Running {
            self.toast(
                t(language, "state.running_managed", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        let _ = self.db.set_status(ticket_id, status);
        let _ = self.db.add_log(
            ticket_id,
            LogLevel::Info,
            &t(
                language,
                "state.status_changed",
                &[
                    ("old", &i18n::status_label(language, ticket.status.as_str())),
                    ("new", &i18n::status_label(language, status.as_str())),
                ],
            ),
            "",
        );
        self.reload_board();
        cx.notify();
    }

    /// Delete a ticket on a worker thread: refused while an agent runs it, and
    /// the result of the core (worktree removal included) is what the UI shows.
    pub fn delete_ticket(&mut self, ticket_id: i64, cx: &mut Context<Self>) {
        let language = self.language();
        if self.flow.active.contains(&ticket_id) {
            self.toast(
                t(language, "state.ticket_locked", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        if !self.deleting_tickets.insert(ticket_id) {
            return;
        }
        let fallback_code = self
            .ticket(ticket_id)
            .map(|ticket| ticket.code.clone())
            .unwrap_or_else(|| t(language, "state.ticket", &[]));
        let orchestrator = self.orchestrator.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { orchestrator.delete_ticket(ticket_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let language = this.language();
                this.deleting_tickets.remove(&ticket_id);
                match result {
                    Ok(deletion) => {
                        if this.selected == Some(ticket_id) {
                            this.selected = None;
                        }
                        if this.drawer_form_ticket == Some(ticket_id) {
                            this.drawer_form_ticket = None;
                        }
                        this.delete_error = None;
                        this.reload_board();
                        let code = if deletion.code.is_empty() {
                            fallback_code
                        } else {
                            deletion.code
                        };
                        let key = if deletion.worktree_removed {
                            "state.ticket_deleted_worktree"
                        } else {
                            "state.ticket_deleted"
                        };
                        this.toast(t(language, key, &[("code", &code)]), ToastKind::Info, cx);
                    }
                    Err(TicketDeleteError::Busy) => {
                        this.toast(
                            t(language, "state.ticket_locked", &[]),
                            ToastKind::Warning,
                            cx,
                        );
                    }
                    Err(TicketDeleteError::Failed(message)) => {
                        this.delete_error = Some((ticket_id, message.clone()));
                        this.toast(message, ToastKind::Negative, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the delete-project confirmation, refusing when agents are busy on
    /// the project (flow running on it, or an individual run on one of its
    /// tickets).
    pub fn request_delete_project(&mut self, project_id: i64, cx: &mut Context<Self>) {
        let language = self.language();
        let flow = self.orchestrator.snapshot();
        let busy = self.orchestrator.is_planning()
            || (flow.running && self.orchestrator.flow_project_id() == Some(project_id))
            || self.tickets.iter().any(|ticket| {
                ticket.project_id == Some(project_id) && flow.active.contains(&ticket.id)
            });
        if busy {
            self.toast(
                t(language, "project.delete_running", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        self.delete_project_worktrees = false;
        self.open_modal(Modal::ConfirmDeleteProject(project_id), cx);
    }

    /// Delete the active project after confirmation: tickets, dependencies and
    /// logs go with it (SQL cascade), worktrees optionally, and the active
    /// project falls back to the first remaining one.
    pub fn delete_project(
        &mut self,
        project_id: i64,
        remove_worktrees: bool,
        cx: &mut Context<Self>,
    ) {
        let language = self.language();
        // Re-check the guard: the flow state may have changed since the modal
        // was opened.
        let flow = self.orchestrator.snapshot();
        let busy = self.orchestrator.is_planning()
            || (flow.running && self.orchestrator.flow_project_id() == Some(project_id))
            || self.tickets.iter().any(|ticket| {
                ticket.project_id == Some(project_id) && flow.active.contains(&ticket.id)
            });
        if busy {
            self.close_modal(cx);
            self.toast(
                t(language, "project.delete_running", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        let name = self
            .db
            .get_project(project_id)
            .ok()
            .flatten()
            .map(|project| project.name)
            .unwrap_or_default();
        match self.db.delete_project(project_id, remove_worktrees) {
            Ok(true) => {
                self.selected = None;
                self.drawer_form_ticket = None;
                self.reload();
                self.close_modal(cx);
                self.toast(
                    t(language, "project.deleted", &[("name", &name)]),
                    ToastKind::Positive,
                    cx,
                );
            }
            Ok(false) => self.close_modal(cx),
            Err(error) => self.toast(error.to_string(), ToastKind::Negative, cx),
        }
    }

    pub fn save_ticket(&mut self, cx: &mut Context<Self>) -> bool {
        let language = self.language();
        let Some(ticket_id) = self.selected else {
            return false;
        };
        let title = self.drawer_title.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.toast(
                t(language, "state.title_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return false;
        }
        let spec = self.drawer_editor.read(cx).source(cx);
        let patch = TicketPatch {
            title: Some(title),
            intent: Some(self.drawer_intent.read(cx).value().to_string()),
            spec: Some(spec.clone()),
            ..Default::default()
        };
        match self.db.update_ticket(ticket_id, &patch) {
            Ok(None) => {
                // Deleted since the drawer was opened: nothing was saved.
                self.toast(
                    t(language, "flow.ticket_missing", &[]),
                    ToastKind::Warning,
                    cx,
                );
                false
            }
            Ok(Some(_)) => {
                // The form now mirrors the database: keep the snapshot in step
                // so the next frames do not flag a spurious refresh.
                self.drawer_editor
                    .update(cx, |editor, cx| editor.mark_saved(&spec, cx));
                self.drawer_loaded_spec = spec;
                self.spec_refresh_pending = false;
                self.reload_board();
                self.toast(
                    t(language, "drawer.ticket_saved", &[]),
                    ToastKind::Positive,
                    cx,
                );
                true
            }
            Err(error) => {
                self.toast(error.to_string(), ToastKind::Negative, cx);
                false
            }
        }
    }

    pub fn validate_ticket(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let Some(ticket_id) = self.selected else {
            return;
        };
        let spec = self.drawer_editor.read(cx).source(cx);
        if spec.trim().is_empty() {
            self.toast(
                t(language, "drawer.spec_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        if !self.save_ticket(cx) {
            return;
        }
        let _ = self.db.set_status(ticket_id, Status::Architecture);
        let _ = self.db.add_log(
            ticket_id,
            LogLevel::Success,
            &t(language, "drawer.log_spec_validated", &[]),
            "",
        );
        let code = self
            .ticket(ticket_id)
            .map(|ticket| ticket.code.clone())
            .unwrap_or_default();
        self.reload_board();
        self.toast(
            t(language, "drawer.ticket_ready", &[("code", &code)]),
            ToastKind::Positive,
            cx,
        );
    }

    pub fn set_dependencies(&mut self, parents: Vec<i64>, cx: &mut Context<Self>) {
        let Some(ticket_id) = self.selected else {
            return;
        };
        match self.db.set_dependencies(ticket_id, &parents) {
            Ok((true, message)) => {
                self.reload_board();
                self.toast(message, ToastKind::Info, cx);
            }
            Ok((false, message)) => self.toast(message, ToastKind::Negative, cx),
            Err(error) => self.toast(error.to_string(), ToastKind::Negative, cx),
        }
    }

    pub fn start_flow(&mut self, cx: &mut Context<Self>) {
        let (ok, message) = self.orchestrator.start_flow(self.active_project_id);
        self.flow = self.orchestrator.snapshot();
        self.toast(
            message,
            if ok {
                ToastKind::Positive
            } else {
                ToastKind::Warning
            },
            cx,
        );
        self.reload_board();
        cx.notify();
    }

    pub fn stop_flow(&mut self, cx: &mut Context<Self>) {
        let (ok, message) = self.orchestrator.stop_flow();
        self.flow = self.orchestrator.snapshot();
        self.toast(
            message,
            if ok {
                ToastKind::Info
            } else {
                ToastKind::Warning
            },
            cx,
        );
        self.reload_board();
        cx.notify();
    }

    pub fn run_ticket(&mut self, ticket_id: i64, cx: &mut Context<Self>) {
        let (ok, message) = self.orchestrator.run_ticket(ticket_id);
        self.toast(
            message,
            if ok {
                ToastKind::Positive
            } else {
                ToastKind::Warning
            },
            cx,
        );
        self.reload_board();
        cx.notify();
    }

    /// Merge the PR of the selected ticket in `Review` on a worker thread
    /// (git/gh are blocking), then toast the outcome and reload the board.
    pub fn merge_pr(&mut self, ticket_id: i64, cx: &mut Context<Self>) {
        let orchestrator = self.orchestrator.clone();
        cx.spawn(async move |this, cx| {
            let (ok, message) = cx
                .background_executor()
                .spawn(async move { orchestrator.merge_ticket_pr(ticket_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.reload_board();
                this.toast(
                    message,
                    if ok {
                        ToastKind::Positive
                    } else {
                        ToastKind::Warning
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn accept_work(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let Some(ticket_id) = self.selected else {
            return;
        };
        let _ = self.db.set_status(ticket_id, Status::Done);
        let _ = self.db.add_log(
            ticket_id,
            LogLevel::Success,
            &t(language, "drawer.work_approved", &[]),
            "",
        );
        self.reload_board();
        self.toast(
            t(language, "drawer.ticket_done", &[]),
            ToastKind::Positive,
            cx,
        );
    }

    pub fn reject_work(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let Some(ticket_id) = self.selected else {
            return;
        };
        let _ = self.db.set_status(ticket_id, Status::Architecture);
        let _ = self.db.add_log(
            ticket_id,
            LogLevel::Warn,
            &t(language, "drawer.work_rejected", &[]),
            "",
        );
        self.reload_board();
        cx.notify();
    }

    pub fn clear_logs(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let Some(ticket_id) = self.selected else {
            return;
        };
        let _ = self.db.clear_logs(ticket_id);
        self.logs.clear();
        self.log_cursor = 0;
        self.toast(
            t(language, "drawer.console_cleared", &[]),
            ToastKind::Info,
            cx,
        );
    }

    // ------------------------------------------------------------------ //
    // Header
    // ------------------------------------------------------------------ //

    fn header(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let flow = self.flow.clone();
        let running = flow.running || flow.stopping;
        let planning = flow.planning;
        let busy = running || planning;
        let active_project = self.project().cloned();
        let project_label = active_project
            .as_ref()
            .map(|project| project.label())
            .unwrap_or_else(|| self.tr("header.no_project_hint"));
        let projects: Vec<Project> = self.projects.clone();
        let active_id = self.active_project_id;
        let message = if flow.message.is_empty() {
            if planning {
                self.tr("plan.launched")
            } else if running {
                self.tr("header.flow_running")
            } else {
                self.tr("header.idle")
            }
        } else {
            flow.message.clone()
        };
        let message = if flow.active.is_empty() {
            message
        } else {
            t(
                language,
                "header.active_agents",
                &[
                    ("count", &flow.active.len().to_string()),
                    ("message", &message),
                ],
            )
        };

        let project_button = select_field(
            "project-select",
            &self.tr("header.project"),
            &project_label,
            cx,
        )
        .w(px(240.0))
        .dropdown_menu({
            let projects = projects.clone();
            let view = cx.entity().downgrade();
            let manage_label = t(language, "header.manage_projects", &[]);
            let delete_label = t(language, "project.delete", &[]);
            move |menu, _window, _cx| {
                let mut menu = menu.min_w(px(260.0));
                for project in projects.iter() {
                    let id = project.id;
                    let label = project.label();
                    let checked = active_id == Some(id);
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                        move |_, _window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| this.switch_project(id, cx));
                        },
                    ));
                }
                menu = menu.separator();
                if let Some(id) = active_id {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(delete_label.clone()).on_click(
                        move |_, _window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| {
                                this.request_delete_project(id, cx);
                            });
                        },
                    ));
                }
                let view = view.clone();
                menu.item(PopupMenuItem::new(manage_label.clone()).on_click(
                    move |_, _window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| {
                            this.open_modal(Modal::NewProject, cx);
                        });
                    },
                ))
            }
        });

        let mut pill = div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .px(px(11.0))
            .py(px(5.0))
            .rounded_full()
            .border_1()
            .border_color(rgb(th::BORDER))
            .bg(rgb(th::SURFACE))
            .max_w(px(340.0))
            .child(if busy {
                dot_pulse()
            } else {
                dot(th::FAINT, 6.0)
            })
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(if busy {
                        rgb(th::WARNING_TEXT)
                    } else {
                        rgb(th::MUTED)
                    })
                    .truncate()
                    .child(message),
            );
        if busy {
            pill = pill
                .border_color(rgb(th::WARNING).opacity(0.35))
                .bg(rgb(th::WARNING).opacity(0.07));
        }

        let run_button = if running {
            danger_button(
                "stop-flow",
                self.tr("header.stop"),
                Some(IconName::Square),
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.stop_flow(cx)))
        } else if planning {
            primary_button(
                "run-flow",
                self.tr("plan.launched"),
                Some(IconName::Sparkles),
                cx,
            )
            .opacity(0.6)
        } else {
            primary_button(
                "run-flow",
                self.tr("header.run_flow"),
                Some(IconName::Play),
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.start_flow(cx)))
        };

        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .h(px(th::HEADER_HEIGHT))
            .flex_shrink_0()
            .px(px(20.0))
            .bg(rgb(0x0E1117))
            .border_b_1()
            .border_color(rgb(th::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.0))
                    .child(brand_mark())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            .child(strong("Cascade", 16.0, th::TEXT))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(rgb(th::FAINT))
                                    .child("AGENTIC FLOW"),
                            ),
                    ),
            )
            .child(project_button)
            .child(
                icon_button("add-project", IconName::FolderPlus, th::FAINT, cx).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.open_modal(Modal::NewProject, cx);
                    }),
                ),
            )
            .child(v_divider(26.0))
            .child(div().flex_1())
            .child(pill)
            .child(run_button)
            .child(self.agents_button(cx))
            .child(
                icon_button("settings", IconName::Settings, th::MUTED, cx).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.open_settings(window, cx);
                    },
                )),
            )
            .child(
                ghost_button(
                    "new-task",
                    self.tr("header.new_task"),
                    Some(IconName::Sparkles),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_modal(Modal::NewTask, cx);
                })),
            )
    }

    /// Header toggle of the agents panel, with a badge counting the active
    /// runs (from the polled `flow`, not from the agents board).
    fn agents_button(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.flow.active.len();
        let color = if self.agents_panel_open {
            th::ACCENT_SOFT
        } else {
            th::MUTED
        };
        let mut wrapper = div().relative().child(
            icon_button("agents-panel", IconName::Terminal, color, cx)
                .tooltip(self.tr("agents.open_tooltip"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_agents_panel(cx))),
        );
        if count > 0 {
            wrapper = wrapper.child(
                div()
                    .absolute()
                    .top(px(-2.0))
                    .right(px(-2.0))
                    .min_w(px(15.0))
                    .h(px(15.0))
                    .px(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(th::ACCENT))
                    .child(strong(count.to_string(), 9.5, 0xFFFFFF)),
            );
        }
        wrapper
    }

    // ------------------------------------------------------------------ //
    // Modals
    // ------------------------------------------------------------------ //

    pub fn open_modal(&mut self, modal: Modal, cx: &mut Context<Self>) {
        self.modal = Some(modal);
        cx.notify();
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        self.modal = None;
        self.settings_loaded = false;
        cx.notify();
    }

    fn modal_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.modal.clone()?;
        if modal == Modal::Settings && !self.settings_loaded {
            let config = self.config.get();
            self.settings.load(&config, window, cx);
            self.settings_loaded = true;
            self.ensure_catalog(cx);
        }
        let (title, subtitle, width) = match &modal {
            Modal::NewTask => (self.tr("task.title"), self.tr("task.subtitle"), 640.0),
            Modal::NewTicket => (self.tr("ticket.title"), self.tr("ticket.subtitle"), 560.0),
            Modal::NewProject => (self.tr("project.title"), self.tr("project.subtitle"), 560.0),
            Modal::Settings => (
                self.tr("settings.title"),
                self.tr("settings.subtitle"),
                640.0,
            ),
            Modal::ConfirmDelete(_) => (self.tr("drawer.delete_title"), String::new(), 430.0),
            Modal::ConfirmDeleteProject(_) => {
                (self.tr("project.delete_title"), String::new(), 460.0)
            }
        };
        let body: AnyElement = match modal {
            Modal::NewTask => self.new_task_body(cx),
            Modal::NewTicket => self.new_ticket_body(cx),
            Modal::NewProject => self.new_project_body(cx),
            Modal::Settings => self.settings_body(cx),
            Modal::ConfirmDelete(ticket_id) => {
                let code = self
                    .ticket(ticket_id)
                    .map(|ticket| ticket.code.clone())
                    .unwrap_or_default();
                crate::widgets::body(
                    t(self.language(), "drawer.delete_body", &[("code", &code)]),
                    12.5,
                    th::MUTED,
                )
                .into_any_element()
            }
            Modal::ConfirmDeleteProject(project_id) => {
                let language = self.language();
                // The project may have disappeared while the modal was open
                // (concurrent poll): close silently instead of showing zeros.
                let Some(project) = self.db.get_project(project_id).ok().flatten() else {
                    self.close_modal(cx);
                    return None;
                };
                let name = project.name.clone();
                let key = project.key.clone();
                let count = project.ticket_count.to_string();
                let worktrees = self.delete_project_worktrees;
                let body_text = t(
                    language,
                    "project.delete_body",
                    &[("name", &name), ("key", &key), ("count", &count)],
                );
                let hint = t(language, "project.delete_hint", &[("key", &key)]);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(crate::widgets::body(body_text, 12.5, th::MUTED))
                    .child(
                        Switch::new("delete-project-worktrees")
                            .checked(worktrees)
                            .label(t(language, "project.delete_worktrees", &[]))
                            .color(rgb(th::ACCENT))
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.delete_project_worktrees = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::FAINT))
                            .child(hint),
                    )
                    .into_any_element()
            }
        };

        let card = div()
            .flex()
            .flex_col()
            .w(px(width))
            .max_h(px(740.0))
            .rounded(px(th::RADIUS_XL))
            .bg(rgb(th::SURFACE))
            .border_1()
            .border_color(rgb(th::BORDER_STRONG))
            .shadow_2xl()
            .overflow_hidden()
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(20.0))
                    .py(px(16.0))
                    .border_b_1()
                    .border_color(rgb(th::BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(strong(title, 15.0, th::TEXT))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(th::MUTED))
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        icon_button("modal-close", IconName::X, th::MUTED, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                    ),
            )
            .child(
                div()
                    .id("modal-body")
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .px(px(20.0))
                    .py(px(18.0))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.modal_footer(&modal, cx));

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(0x000000).opacity(0.55))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.close_modal(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn modal_footer(&mut self, modal: &Modal, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language();
        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .px(px(20.0))
            .py(px(14.0))
            .border_t_1()
            .border_color(rgb(th::BORDER))
            .child(
                ghost_button("modal-cancel", t(language, "common.cancel", &[]), None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
            );
        match modal {
            Modal::NewTask => footer.child(
                primary_button(
                    "modal-start-task",
                    self.tr("task.submit"),
                    Some(IconName::Sparkles),
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.submit_new_task(window, cx))),
            ),
            Modal::NewTicket => footer.child(
                primary_button(
                    "modal-create-ticket",
                    self.tr("ticket.create"),
                    Some(IconName::Plus),
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.submit_new_ticket(window, cx))),
            ),
            Modal::NewProject => footer.child(
                primary_button(
                    "modal-create-project",
                    self.tr("project.submit"),
                    Some(IconName::FolderPlus),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit_new_project(cx))),
            ),
            Modal::Settings => footer.child(
                primary_button(
                    "modal-save",
                    self.tr("common.save"),
                    Some(IconName::Save),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit_settings(cx))),
            ),
            Modal::ConfirmDelete(ticket_id) => {
                let id = *ticket_id;
                footer.child(
                    danger_button(
                        "modal-delete",
                        t(language, "common.delete", &[]),
                        Some(IconName::Trash),
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_modal(cx);
                        this.delete_ticket(id, cx);
                    })),
                )
            }
            Modal::ConfirmDeleteProject(project_id) => {
                let id = *project_id;
                let remove_worktrees = self.delete_project_worktrees;
                footer.child(
                    danger_button(
                        "modal-delete-project",
                        t(language, "common.delete", &[]),
                        Some(IconName::Trash),
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delete_project(id, remove_worktrees, cx);
                    })),
                )
            }
        }
    }

    fn toast_layer(&self) -> Option<AnyElement> {
        let toast = self.toast.as_ref()?;
        let color = match toast.kind {
            ToastKind::Info => th::ACCENT_SOFT,
            ToastKind::Positive => th::SUCCESS_TEXT,
            ToastKind::Warning => th::WARNING_TEXT,
            ToastKind::Negative => th::DANGER_TEXT,
        };
        Some(
            div()
                .absolute()
                .bottom(px(18.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .px(px(14.0))
                        .py(px(9.0))
                        .rounded(px(th::RADIUS_MD))
                        .bg(rgb(th::SURFACE_3))
                        .border_1()
                        .border_color(rgb(th::BORDER_STRONG))
                        .shadow_lg()
                        .child(dot(color, 7.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(th::TEXT))
                                .max_w(px(620.0))
                                .child(toast.message.clone()),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn dot_pulse() -> Div {
    div()
        .w(px(6.0))
        .h(px(6.0))
        .rounded_full()
        .bg(rgb(th::WARNING))
        .flex_shrink_0()
}

impl Render for Cascade {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep the drawer form in sync when the selection changed elsewhere.
        if let Some(id) = self.selected {
            self.load_drawer_form(id, window, cx);
        }
        let header = self.header(window, cx);
        let content: AnyElement = self.board(window, cx);
        let agents_panel = self.agents_panel(cx);
        let drawer = self.selected.map(|_| self.drawer(window, cx));
        let card_menu = self.card_menu_overlay(window, cx);
        let modal = self.modal_layer(window, cx);
        let toast = self.toast_layer();

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(th::BG))
            .font_family(th::FONT_UI)
            .text_color(rgb(th::TEXT))
            .child(header)
            .child(
                // The board keeps the full width: the drawer floats above it
                // instead of pushing the columns around.
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(content)
                    // Panel before drawer: an open drawer covers it, and the
                    // modal layer (a child of the root) covers both.
                    .children(agents_panel)
                    .children(drawer),
            )
            // Deferred: painted above the board and the drawer, wherever it
            // sits in the tree.
            .children(card_menu);
        if let Some(modal) = modal {
            root = root.child(modal);
        }
        if let Some(toast) = toast {
            root = root.child(toast);
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::{spec_sync_decision, SpecSync};

    #[test]
    fn spec_sync_adopts_db_when_field_is_untouched() {
        assert_eq!(
            spec_sync_decision("new", "old", "old"),
            SpecSync::Adopt("new".to_string())
        );
    }

    #[test]
    fn spec_sync_keeps_local_edits() {
        assert_eq!(
            spec_sync_decision("new", "old", "édité"),
            SpecSync::Conflict
        );
    }

    #[test]
    fn spec_sync_is_noop_when_db_unchanged() {
        assert_eq!(spec_sync_decision("old", "old", "old"), SpecSync::InSync);
        assert_eq!(spec_sync_decision("old", "old", "édité"), SpecSync::InSync);
    }

    #[test]
    fn spec_sync_handles_empty_specs() {
        // Empty on both sides: nothing to do.
        assert_eq!(spec_sync_decision("", "", ""), SpecSync::InSync);
        // First generation: the field is still empty and untouched.
        assert_eq!(
            spec_sync_decision("generated", "", ""),
            SpecSync::Adopt("generated".to_string())
        );
        // Local draft while the database did not change: keep it silently.
        assert_eq!(spec_sync_decision("", "", "draft"), SpecSync::InSync);
    }
}
