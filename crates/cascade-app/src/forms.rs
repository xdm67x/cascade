//! Modal forms: new ticket, new project and settings.

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use cascade_core::config::{AppConfig, Harness};
use cascade_core::i18n::{t, Language};
use cascade_core::models::Status;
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

pub struct SettingsForm {
    pub language: Language,
    pub harness: Harness,
    pub harness_command: Entity<InputState>,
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
            .child(section_label(self.tr("settings.projects")))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.projects_hint")),
            )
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
        let dry_run = self.settings.dry_run;
        let auto_validate = self.settings.auto_validate;
        let auto_pr = self.settings.auto_pr;

        self.config.update(|config| {
            config.language = language_choice;
            config.harness = harness;
            config.harness_command = harness_command;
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
