//! Modal forms: new ticket, new project and settings.
//!
//! The Settings dialog is the only surface editing [`AppConfig`]. Besides the
//! harness and the execution policy it exposes one editable model field per
//! flow phase. The kit's `Combobox` is delegate-backed — it can only return
//! items its own list owns — while a model identifier must stay free text (the
//! harness owns the list of valid names and the value is forwarded verbatim).
//! Each field therefore composes an [`Input`] with a narrow dropdown trigger
//! built from [`select_field`], [`DropdownMenu`] and [`PopupMenuItem`]: the
//! same pieces as the harness and language pickers.

use std::collections::BTreeSet;

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use cascade_core::config::{AgentModels, AppConfig, Harness};
use cascade_core::i18n::{t, Language};
use cascade_core::models::{Role, Status};
use cascade_core::theme as th;

use crate::app::{Cascade, ToastKind};
use crate::widgets::*;

pub struct NewTaskForm {
    pub title: Entity<InputState>,
    pub intent: Entity<TextareaState>,
}

pub struct NewTicketForm {
    pub title: Entity<InputState>,
    pub intent: Entity<TextareaState>,
}

pub struct NewProjectForm {
    pub name: Entity<InputState>,
    pub key: Entity<InputState>,
    pub path: Entity<InputState>,
    pub worktree_root: Entity<InputState>,
    pub init_git: bool,
}

/// Phases whose model can be overridden, in the order of
/// [`SettingsForm::models`] and of the rows drawn in the dialog.
///
/// `Role` doubles as the [`AgentModels`] key (`for_role` / `set`), so neither
/// the form nor the submit path maps a slot by hand: the array index is the
/// only positional coupling and it is shared by both sides.
const MODEL_ROLES: [Role; 4] = [
    Role::Orchestrator,
    Role::Architect,
    Role::Implementer,
    Role::Reviewer,
];

pub struct SettingsForm {
    pub language: Language,
    pub harness: Harness,
    pub harness_command: Entity<InputState>,
    /// Editable model field per [`MODEL_ROLES`] entry, indexed alike.
    pub models: [Entity<InputState>; 4],
    pub parallel: Entity<InputState>,
    pub dry_run: bool,
    pub auto_validate: bool,
    pub auto_pr: bool,
}

impl NewTaskForm {
    pub fn new(window: &mut Window, cx: &mut Context<Cascade>) -> NewTaskForm {
        NewTaskForm {
            title: cx.new(|cx| InputState::new(window, cx)),
            intent: cx.new(|cx| TextareaState::new(window, cx)),
        }
    }
}

impl NewTicketForm {
    pub fn new(window: &mut Window, cx: &mut Context<Cascade>) -> NewTicketForm {
        NewTicketForm {
            title: cx.new(|cx| InputState::new(window, cx)),
            intent: cx.new(|cx| TextareaState::new(window, cx)),
        }
    }
}

impl NewProjectForm {
    pub fn new(window: &mut Window, cx: &mut Context<Cascade>) -> NewProjectForm {
        let default_path = std::env::var("HOME")
            .map(|home| format!("{home}/dev"))
            .unwrap_or_default();
        NewProjectForm {
            name: cx.new(|cx| InputState::new(window, cx)),
            key: cx.new(|cx| InputState::new(window, cx)),
            path: cx.new(|cx| InputState::new(window, cx).default_value(default_path)),
            worktree_root: cx.new(|cx| InputState::new(window, cx)),
            init_git: true,
        }
    }
}

impl SettingsForm {
    pub fn new(window: &mut Window, cx: &mut Context<Cascade>) -> SettingsForm {
        let config = AppConfig::default();
        SettingsForm {
            language: config.language,
            harness: config.harness,
            harness_command: cx.new(|cx| InputState::new(window, cx)),
            models: [
                cx.new(|cx| InputState::new(window, cx)),
                cx.new(|cx| InputState::new(window, cx)),
                cx.new(|cx| InputState::new(window, cx)),
                cx.new(|cx| InputState::new(window, cx)),
            ],
            parallel: cx.new(|cx| InputState::new(window, cx).default_value("3")),
            dry_run: config.dry_run,
            auto_validate: config.auto_validate,
            auto_pr: config.auto_pr,
        }
    }

    pub fn load(&mut self, config: &AppConfig, window: &mut Window, cx: &mut Context<Cascade>) {
        self.language = config.language;
        self.harness = config.harness;
        self.dry_run = config.dry_run;
        self.auto_validate = config.auto_validate;
        self.auto_pr = config.auto_pr;
        self.harness_command.update(cx, |state, cx| {
            state.set_value(config.harness_command.clone(), window, cx)
        });
        self.parallel.update(cx, |state, cx| {
            state.set_value(config.max_parallel.to_string(), window, cx)
        });
        // One pass for the four phases: the persisted override, or `""` when
        // the phase falls back to the harness default model.
        let placeholder = t(config.language, "settings.model_placeholder", &[]);
        for (role, input) in MODEL_ROLES.iter().zip(self.models.iter()) {
            let value = config.agent_models.for_role(*role).to_string();
            input.update(cx, |state, cx| {
                state.set_value(value, window, cx);
                state.set_placeholder(placeholder.clone(), window, cx);
            });
        }
    }
}

impl Cascade {
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.config.get();
        self.settings.load(&config, window, cx);
        self.modal = Some(crate::app::Modal::Settings);
        cx.notify();
    }

    // ------------------------------------------------------------------ //
    // New task (orchestrator)
    // ------------------------------------------------------------------ //

    /// One brief, no column picker: the orchestrator agent decides the split.
    pub fn new_task_body(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let title_input = self.new_task.title.clone();
        let intent_input = self.new_task.intent.clone();
        let config = self.config.get();
        let harness = config.resolved_harness();
        let mode = if config.effective_dry_run() {
            "Dry-Run".to_string()
        } else {
            harness
                .map(|harness| harness.label().to_string())
                .unwrap_or_else(|| "Dry-Run".to_string())
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_label(self.tr("task.name")))
            .child(Input::new(&title_input).h(px(36.0)))
            .child(section_label(self.tr("task.intent")))
            .child(Textarea::new(&intent_input).h(px(170.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(11.0))
                            .text_color(rgb(th::FAINT))
                            .child(self.tr("task.hint")),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(rgb(th::ACCENT_SOFT))
                            .child(mode),
                    ),
            )
            .into_any_element()
    }

    pub fn submit_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = self.language();
        let title = self.new_task.title.read(cx).value().trim().to_string();
        let intent = self.new_task.intent.read(cx).value().trim().to_string();
        if intent.is_empty() {
            self.toast(
                t(language, "task.intent_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        let Some(project_id) = self.active_project_id else {
            self.toast(
                t(language, "state.project_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        };
        let (ok, message) = self
            .orchestrator
            .launch_task(Some(project_id), &title, &intent);
        if !ok {
            self.toast(message, ToastKind::Warning, cx);
            return;
        }
        self.new_task
            .title
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.new_task
            .intent
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.close_modal(cx);
        self.flow = self.orchestrator.snapshot();
        self.toast(message, ToastKind::Positive, cx);
        cx.notify();
    }

    // ------------------------------------------------------------------ //
    // New ticket
    // ------------------------------------------------------------------ //

    pub fn new_ticket_body(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let title_input = self.new_ticket.title.clone();
        let intent_input = self.new_ticket.intent.clone();

        let config = self.config.get();
        let mode = if config.effective_dry_run() {
            "Dry-Run".to_string()
        } else {
            config
                .resolved_harness()
                .map(|harness| harness.label().to_string())
                .unwrap_or_else(|| "Dry-Run".to_string())
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_label(self.tr("ticket.title_label")))
            .child(Input::new(&title_input).h(px(36.0)))
            .child(section_label(self.tr("ticket.intent_label")))
            .child(Textarea::new(&intent_input).h(px(92.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::FAINT))
                            .child(self.tr("ticket.manual_hint")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(th::FAINT))
                            .child(mode),
                    ),
            )
            .into_any_element()
    }

    pub fn submit_new_ticket(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = self.language();
        let title = self.new_ticket.title.read(cx).value().trim().to_string();
        let intent = self.new_ticket.intent.read(cx).value().to_string();
        if title.is_empty() {
            self.toast(
                t(language, "ticket.title_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        }
        let Some(project_id) = self.active_project_id else {
            self.toast(
                t(language, "state.project_required", &[]),
                ToastKind::Warning,
                cx,
            );
            return;
        };
        match self
            .db
            .create_ticket(Some(project_id), &title, &intent, Status::Backlog, "")
        {
            Ok(ticket) => {
                let id = ticket.id;
                let code = ticket.code.clone();
                self.new_ticket
                    .title
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.new_ticket
                    .intent
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.reload_board();
                self.close_modal(cx);
                self.selected = Some(id);
                self.drawer_form_ticket = None;
                self.toast(
                    t(language, "state.ticket_created", &[("code", &code)]),
                    ToastKind::Positive,
                    cx,
                );
            }
            Err(error) => self.toast(error.to_string(), ToastKind::Negative, cx),
        }
    }

    // ------------------------------------------------------------------ //
    // New project
    // ------------------------------------------------------------------ //

    pub fn new_project_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let init_git = self.new_project.init_git;
        let name = self.new_project.name.clone();
        let key = self.new_project.key.clone();
        let path = self.new_project.path.clone();
        let worktree_root = self.new_project.worktree_root.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(section_label(self.tr("project.name")))
                            .child(Input::new(&name).h(px(36.0))),
                    )
                    .child(
                        div()
                            .w(px(150.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(section_label(self.tr("project.key")))
                            .child(Input::new(&key).h(px(36.0))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(self.tr("project.path")))
                    .child(Input::new(&path).h(px(36.0))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(self.tr("project.worktree_root")))
                    .child(Input::new(&worktree_root).h(px(36.0))),
            )
            .child(
                Switch::new("init-git")
                    .checked(init_git)
                    .label(self.tr("project.init_git"))
                    .color(rgb(th::ACCENT))
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.new_project.init_git = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("project.hint")),
            )
            .into_any_element()
    }

    pub fn submit_new_project(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let name = self.new_project.name.read(cx).value().trim().to_string();
        let path = self.new_project.path.read(cx).value().trim().to_string();
        let key = self.new_project.key.read(cx).value().trim().to_string();
        let worktree_root = self
            .new_project
            .worktree_root
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() || path.is_empty() {
            self.toast(t(language, "project.required", &[]), ToastKind::Warning, cx);
            return;
        }
        let key = if key.is_empty() {
            None
        } else {
            Some(key.as_str())
        };
        match self
            .db
            .create_project(&name, &path, key, self.new_project.init_git, &worktree_root)
        {
            Ok(project) => {
                let id = project.id;
                let label = project.name.clone();
                self.reload();
                self.active_project_id = Some(id);
                self.selected = None;
                self.close_modal(cx);
                self.toast(
                    t(language, "project.created", &[("name", &label)]),
                    ToastKind::Positive,
                    cx,
                );
            }
            Err(error) => self.toast(error.to_string(), ToastKind::Negative, cx),
        }
    }

    // ------------------------------------------------------------------ //
    // Settings
    // ------------------------------------------------------------------ //

    pub fn settings_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let language = self.settings.language;
        let dry_run = self.settings.dry_run;
        let auto_validate = self.settings.auto_validate;
        let auto_pr = self.settings.auto_pr;
        let parallel = self.settings.parallel.clone();
        let harness = self.settings.harness;
        let harness_command = self.settings.harness_command.clone();

        // Model rows. The four fields are cloned into each menu: the menu reads
        // their live text when it opens, so a value typed without leaving the
        // dialog is already offered to the other phases and the checked mark
        // reflects what the field shows right now.
        let models = self.settings.models.clone();
        // `Auto` is resolved against the saved config: choosing a model never
        // rewrites the harness of the session, it only picks the suggestion
        // list that Auto would run.
        let suggestion_harness = if harness == Harness::Auto {
            self.config
                .get()
                .resolved_harness()
                .unwrap_or(Harness::Auto)
        } else {
            harness
        };
        let suggestions = suggestion_harness.model_suggestions();
        let model_default = self.tr("settings.model_default");
        let model_choose = self.tr("settings.model_choose");

        let mut model_rows = Vec::with_capacity(MODEL_ROLES.len());
        for (index, role) in MODEL_ROLES.into_iter().enumerate() {
            let input = models[index].clone();
            let menu_input = input.clone();
            let phase_label = t(language, role.phase_label_key(), &[]);
            let default_label = model_default.clone();
            let fields = models.clone();
            let view = cx.entity().downgrade();

            let trigger = select_field(model_trigger_id(role), &model_choose, "", cx)
                .w(px(40.0))
                .h(px(36.0))
                // The trigger shows only a caret: the accessible name carries
                // the phase it belongs to for screen readers.
                .accessibility_label(format!("{phase_label} — {model_choose}"))
                .dropdown_menu(move |menu, _, cx| {
                    let typed: [String; 4] = std::array::from_fn(|slot| {
                        fields[slot].read(cx).value().trim().to_string()
                    });
                    let current = typed[index].clone();
                    let entries = model_menu_values(suggestions, &typed, index);
                    let mut menu = menu.min_w(px(260.0));

                    let clear_input = menu_input.clone();
                    let clear_view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(default_label.clone())
                            .checked(current.is_empty())
                            .on_click(move |_, window, cx: &mut App| {
                                set_model_value(
                                    &clear_view,
                                    &clear_input,
                                    String::new(),
                                    window,
                                    cx,
                                );
                            }),
                    );

                    for value in &entries {
                        let pick_input = menu_input.clone();
                        let pick_view = view.clone();
                        let pick = value.clone();
                        menu = menu.item(
                            PopupMenuItem::new(value.clone())
                                .checked(&current == value)
                                .on_click(move |_, window, cx: &mut App| {
                                    set_model_value(
                                        &pick_view,
                                        &pick_input,
                                        pick.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                        );
                    }
                    menu
                });

            model_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(96.0))
                            .flex_shrink_0()
                            .child(section_label(phase_label)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&input).h(px(36.0))),
                    )
                    .child(trigger),
            );
        }

        let view = cx.entity().downgrade();
        let harness_button = select_field(
            "settings-harness",
            &self.tr("settings.harness"),
            harness.label(),
            cx,
        )
        .w_full()
        .h(px(36.0))
        .dropdown_menu(move |menu, _, _cx| {
            let mut menu = menu.min_w(px(280.0));
            for option in Harness::ALL {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(option.label())
                        .checked(option == harness)
                        .on_click(move |_, _window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| {
                                this.settings.harness = option;
                                cx.notify();
                            });
                        }),
                );
            }
            menu
        });

        let view = cx.entity().downgrade();
        let language_button = select_field(
            "settings-language",
            &self.tr("settings.language"),
            language.label(),
            cx,
        )
        .w_full()
        .h(px(36.0))
        .dropdown_menu(move |menu, _, _cx| {
            let mut menu = menu.min_w(px(200.0));
            for option in Language::all() {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(option.label())
                        .checked(option == language)
                        .on_click(move |_, _window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| {
                                this.settings.language = option;
                                cx.notify();
                            });
                        }),
                );
            }
            menu
        });

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_label(self.tr("settings.language")))
            .child(language_button)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.language_hint")),
            )
            .child(divider())
            .child(section_label(self.tr("settings.harness")))
            .child(harness_button)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.harness_hint")),
            )
            .child(section_label(self.tr("settings.harness_command")))
            .child(Input::new(&harness_command).h(px(36.0)))
            .child(divider())
            .child(section_label(self.tr("settings.models")))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.models_hint")),
            )
            .children(model_rows)
            .child(divider())
            .child(section_label(self.tr("settings.execution")))
            .child(div().flex().gap(px(12.0)).child(field_with_label(
                self.tr("settings.parallel"),
                &parallel,
                cx,
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        Switch::new("settings-dry-run")
                            .checked(dry_run)
                            .label(self.tr("settings.dry_run"))
                            .color(rgb(th::ACCENT))
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.settings.dry_run = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-auto-pr")
                            .checked(auto_pr)
                            .label(self.tr("settings.auto_pr"))
                            .color(rgb(th::ACCENT))
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.settings.auto_pr = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("settings-auto-validate")
                            .checked(auto_validate)
                            .label(self.tr("settings.auto_validate"))
                            .color(rgb(th::ACCENT))
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.settings.auto_validate = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(divider())
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.stored")),
            )
            .into_any_element()
    }

    pub fn submit_settings(&mut self, cx: &mut Context<Self>) {
        let language = self.language();
        let parallel = self
            .settings
            .parallel
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(3)
            .clamp(1, 10);
        let language_choice = self.settings.language;
        let harness = self.settings.harness;
        let harness_command = self
            .settings
            .harness_command
            .read(cx)
            .value()
            .trim()
            .to_string();
        let mut agent_models = AgentModels::default();
        for (index, role) in MODEL_ROLES.into_iter().enumerate() {
            agent_models.set(
                role,
                self.settings.models[index]
                    .read(cx)
                    .value()
                    .trim()
                    .to_string(),
            );
        }
        let dry_run = self.settings.dry_run;
        let auto_validate = self.settings.auto_validate;
        let auto_pr = self.settings.auto_pr;

        self.config.update(|config| {
            config.language = language_choice;
            config.harness = harness;
            config.harness_command = harness_command;
            config.agent_models = agent_models;
            config.max_parallel = parallel;
            config.dry_run = dry_run;
            config.auto_validate = auto_validate;
            config.auto_pr = auto_pr;
        });
        self.close_modal(cx);
        let message = t(language_choice, "settings.saved", &[]);
        let _ = language;
        self.toast(message, ToastKind::Positive, cx);
    }
}

fn field_with_label(label: String, state: &Entity<InputState>, _cx: &mut Context<Cascade>) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(section_label(label))
        .child(Input::new(state).h(px(36.0)))
}

/// Stable element id of the dropdown trigger of `role`.
///
/// Separate ids keep the four popups anchored on their own row even though
/// they share one menu builder.
fn model_trigger_id(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => "settings-model-planning",
        Role::Architect => "settings-model-architecture",
        Role::Implementer => "settings-model-implementation",
        Role::Reviewer => "settings-model-review",
    }
}

/// Menu values proposed under "Default model" for one phase.
///
/// Harness suggestions come first, in the order declared by
/// [`Harness::model_suggestions`], then the models already typed for the other
/// phases so they can be reused in one click. Values are trimmed,
/// deduplicated and never include the edited phase's own text: an empty entry
/// is the "Default model" item, not a suggestion.
fn model_menu_values(suggestions: &[&str], current: &[String; 4], index: usize) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut values = Vec::new();
    let other_phases = current
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, value)| value.as_str());
    for candidate in suggestions.iter().copied().chain(other_phases) {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            continue;
        }
        if seen.insert(candidate.to_string()) {
            values.push(candidate.to_string());
        }
    }
    values
}

/// Write `value` into one model field and repaint the dialog.
///
/// The menu handler only has `&mut App`, so the write goes through the owning
/// view: the input repaints itself and Cascade re-evaluates the checked marks
/// of the menu it belongs to. `self.settings.harness` is deliberately left
/// untouched — picking a model never changes the harness.
fn set_model_value(
    view: &WeakEntity<Cascade>,
    input: &Entity<InputState>,
    value: String,
    window: &mut Window,
    cx: &mut App,
) {
    let input = input.clone();
    let _ = view.update(cx, |_, cx| {
        input.update(cx, |state, cx| state.set_value(value, window, cx));
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    // Only the pure helpers: a glob import of the GPUI prelude makes the
    // `#[test]` macro expansion hit the crate recursion limit.
    use super::{model_menu_values, MODEL_ROLES};
    use cascade_core::config::{AgentModels, AppPaths, ConfigManager, Harness};
    use cascade_core::models::Role;

    fn typed(values: [&str; 4]) -> [String; 4] {
        values.map(str::to_string)
    }

    #[test]
    fn suggestions_keep_the_harness_order() {
        let current = typed(["", "", "", ""]);
        assert_eq!(
            model_menu_values(Harness::Claude.model_suggestions(), &current, 0),
            vec!["opus", "sonnet", "haiku"]
        );
    }

    #[test]
    fn other_phase_models_are_reusable_and_deduplicated() {
        let current = typed(["", "opus", " custom/model ", "opus"]);
        assert_eq!(
            model_menu_values(&["opus"], &current, 0),
            vec!["opus", "custom/model"]
        );
    }

    #[test]
    fn a_phase_never_proposes_its_own_value() {
        let current = typed(["mine", "", "", ""]);
        assert!(model_menu_values(&[], &current, 0).is_empty());
        assert_eq!(
            model_menu_values(&[], &current, 1),
            vec!["mine"],
            "the other phases offer what they already hold"
        );
        assert_eq!(
            model_menu_values(&[], &typed(["", "", "", ""]), 2),
            Vec::<String>::new(),
            "empty slots add nothing"
        );
    }

    #[test]
    fn model_roles_follow_the_persisted_slot_order() {
        let mut models = AgentModels::default();
        for (index, role) in MODEL_ROLES.into_iter().enumerate() {
            models.set(role, format!("model-{index}"));
        }
        assert_eq!(models.planning, "model-0");
        assert_eq!(models.architecture, "model-1");
        assert_eq!(models.implementation, "model-2");
        assert_eq!(models.review, "model-3");
    }

    /// The save path: trim each field, store it in its `MODEL_ROLES` slot and
    /// let `config.json` carry it to the next open of the dialog.
    #[test]
    fn models_saved_from_the_dialog_reload_from_config_json() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static SERIAL: AtomicU64 = AtomicU64::new(0);

        let home = std::env::temp_dir().join(format!(
            "cascade-forms-models-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            SERIAL.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let paths = AppPaths { home: home.clone() };
        let manager = ConfigManager::load(&paths);

        let typed = ["  opus ", "", "sonnet", " haiku "];
        manager.update(|config| {
            config.harness = Harness::Claude;
            let mut models = AgentModels::default();
            for (index, role) in MODEL_ROLES.into_iter().enumerate() {
                models.set(role, typed[index].trim().to_string());
            }
            config.agent_models = models;
        });

        let written = std::fs::read_to_string(paths.config()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&written).unwrap();
        let section = json.get("agent_models").expect("agent_models is written");
        assert_eq!(section["planning"], "opus");
        assert_eq!(section["architecture"], "");
        assert_eq!(section["implementation"], "sonnet");
        assert_eq!(section["review"], "haiku");

        let reloaded = ConfigManager::load(&paths).get();
        assert_eq!(reloaded.model_for(Role::Orchestrator), Some("opus"));
        assert_eq!(
            reloaded.model_for(Role::Architect),
            None,
            "an empty field writes no override"
        );
        assert_eq!(reloaded.model_for(Role::Implementer), Some("sonnet"));
        assert_eq!(reloaded.model_for(Role::Reviewer), Some("haiku"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn auto_and_custom_harnesses_have_no_suggestion() {
        for harness in [Harness::Auto, Harness::Custom, Harness::Pi] {
            assert!(harness.model_suggestions().is_empty(), "{harness:?}");
        }
    }
}
