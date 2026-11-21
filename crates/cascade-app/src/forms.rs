//! Modal forms: new ticket, new project and settings.

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use cascade_core::config::{AppConfig, Provider};
use cascade_core::i18n::{status_label as translated_status, t, Language};
use cascade_core::models::{Role, Status};
use cascade_core::theme as th;

use crate::app::{Cascade, ToastKind};
use crate::widgets::*;

pub struct NewTicketForm {
    pub title: Entity<InputState>,
    pub intent: Entity<TextareaState>,
    pub role: Role,
    pub status: Status,
    pub auto_spec: bool,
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
    pub provider: Provider,
    pub model: Entity<InputState>,
    pub api_key: Entity<InputState>,
    pub api_base: Entity<InputState>,
    pub parallel: Entity<InputState>,
    pub steps: Entity<InputState>,
    pub temperature: Entity<InputState>,
    pub dry_run: bool,
    pub auto_validate: bool,
    pub auto_pr: bool,
}

impl NewTicketForm {
    pub fn new(window: &mut Window, cx: &mut Context<Cascade>) -> NewTicketForm {
        NewTicketForm {
            title: cx.new(|cx| InputState::new(window, cx)),
            intent: cx.new(|cx| TextareaState::new(window, cx)),
            role: Role::Coder,
            status: Status::Backlog,
            auto_spec: false,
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
            provider: config.provider,
            model: cx.new(|cx| InputState::new(window, cx)),
            api_key: cx.new(|cx| InputState::new(window, cx)),
            api_base: cx.new(|cx| InputState::new(window, cx)),
            parallel: cx.new(|cx| InputState::new(window, cx).default_value("3")),
            steps: cx.new(|cx| InputState::new(window, cx).default_value("0")),
            temperature: cx.new(|cx| InputState::new(window, cx).default_value("0.2")),
            dry_run: config.dry_run,
            auto_validate: config.auto_validate,
            auto_pr: config.auto_pr,
        }
    }

    pub fn load(&mut self, config: &AppConfig, window: &mut Window, cx: &mut Context<Cascade>) {
        self.language = config.language;
        self.provider = config.provider;
        self.dry_run = config.dry_run;
        self.auto_validate = config.auto_validate;
        self.auto_pr = config.auto_pr;
        self.model.update(cx, |state, cx| {
            state.set_value(config.model.clone(), window, cx)
        });
        self.api_key.update(cx, |state, cx| {
            state.set_value(config.api_key.clone(), window, cx)
        });
        self.api_base.update(cx, |state, cx| {
            state.set_value(config.api_base.clone(), window, cx)
        });
        self.parallel.update(cx, |state, cx| {
            state.set_value(config.max_parallel.to_string(), window, cx)
        });
        self.steps.update(cx, |state, cx| {
            state.set_value(config.max_steps.to_string(), window, cx)
        });
        self.temperature.update(cx, |state, cx| {
            state.set_value(format!("{:.2}", config.temperature), window, cx)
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
    // New ticket
    // ------------------------------------------------------------------ //

    pub fn new_ticket_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let language = self.language();
        let role = self.new_ticket.role;
        let status = self.new_ticket.status;
        let auto_spec = self.new_ticket.auto_spec;
        let title_input = self.new_ticket.title.clone();
        let intent_input = self.new_ticket.intent.clone();

        let view = cx.entity().downgrade();
        let role_button = select_field(
            "new-ticket-role",
            &self.tr("ticket.role_label"),
            role.label(),
            cx,
        )
        .w_full()
        .dropdown_menu(move |menu, _, _cx| {
            let mut menu = menu.min_w(px(220.0));
            for option in Role::ALL {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(option.label())
                        .checked(option == role)
                        .on_click(move |_, _window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| {
                                this.new_ticket.role = option;
                                cx.notify();
                            });
                        }),
                );
            }
            menu
        });

        let status_button = select_field(
            "new-ticket-status",
            &self.tr("ticket.column_label"),
            &translated_status(language, status.as_str()),
            cx,
        )
        .w_full()
        .dropdown_menu({
            let view = cx.entity().downgrade();
            move |menu, _, _cx| {
                let mut menu = menu.min_w(px(220.0));
                for option in Status::ALL {
                    let label = translated_status(Language::Fr, option.as_str());
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(option == status)
                            .on_click(move |_, _window, cx: &mut App| {
                                let _ = view.update(cx, |this, cx| {
                                    this.new_ticket.status = option;
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            }
        });

        let config = self.config.get();
        let mode = if config.effective_dry_run() {
            "Dry-Run".to_string()
        } else {
            config.model.clone()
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
                    .gap(px(12.0))
                    .child(div().flex_1().child(role_button))
                    .child(div().flex_1().child(status_button)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        Switch::new("new-ticket-auto-spec")
                            .checked(auto_spec)
                            .label(self.tr("ticket.auto_spec"))
                            .color(rgb(th::ACCENT))
                            .on_click(cx.listener(|this, checked, _, cx| {
                                this.new_ticket.auto_spec = *checked;
                                cx.notify();
                            })),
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
        match self.db.create_ticket(
            Some(project_id),
            &title,
            &intent,
            self.new_ticket.role,
            self.new_ticket.status,
            "",
        ) {
            Ok(ticket) => {
                let id = ticket.id;
                let code = ticket.code.clone();
                let wants_spec = self.new_ticket.auto_spec;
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
                if wants_spec {
                    self.orchestrator.spawn_spec(id);
                }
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
        let provider = self.settings.provider;
        let dry_run = self.settings.dry_run;
        let auto_validate = self.settings.auto_validate;
        let auto_pr = self.settings.auto_pr;
        let model = self.settings.model.clone();
        let api_key = self.settings.api_key.clone();
        let api_base = self.settings.api_base.clone();
        let parallel = self.settings.parallel.clone();
        let steps = self.settings.steps.clone();
        let temperature = self.settings.temperature.clone();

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

        let view = cx.entity().downgrade();
        let provider_button = select_field(
            "settings-provider",
            &self.tr("settings.provider"),
            provider.label(),
            cx,
        )
        .w_full()
        .h(px(36.0))
        .dropdown_menu(move |menu, _, _cx| {
            let mut menu = menu.min_w(px(240.0));
            for option in Provider::ALL {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(option.label())
                        .checked(option == provider)
                        .on_click(move |_, window, cx: &mut App| {
                            let _ = view.update(cx, |this, cx| {
                                this.settings.provider = option;
                                let default_model = option.default_model().to_string();
                                let current = this.settings.model.read(cx).value().to_string();
                                let is_default = Provider::ALL
                                    .iter()
                                    .any(|provider| provider.default_model() == current);
                                if current.trim().is_empty() || is_default {
                                    this.settings.model.update(cx, |state, cx| {
                                        state.set_value(default_model, window, cx)
                                    });
                                }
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
            .child(section_label(self.tr("settings.model")))
            .child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(section_label(self.tr("settings.provider")))
                            .child(provider_button),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(section_label(self.tr("settings.model_label")))
                            .child(Input::new(&model).h(px(36.0))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(self.tr("settings.api_key")))
                    .child(Input::new(&api_key).h(px(36.0))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label(self.tr("settings.api_base")))
                    .child(Input::new(&api_base).h(px(36.0))),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.api_hint")),
            )
            .child(divider())
            .child(section_label(self.tr("settings.execution")))
            .child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(field_with_label(
                        self.tr("settings.parallel"),
                        &parallel,
                        cx,
                    ))
                    .child(field_with_label(self.tr("settings.steps"), &steps, cx))
                    .child(field_with_label(
                        self.tr("settings.temperature"),
                        &temperature,
                        cx,
                    )),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(self.tr("settings.steps_hint")),
            )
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
        let model = self.settings.model.read(cx).value().trim().to_string();
        let api_key = self.settings.api_key.read(cx).value().trim().to_string();
        let api_base = self.settings.api_base.read(cx).value().trim().to_string();
        let parallel = self
            .settings
            .parallel
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(3)
            .clamp(1, 10);
        let steps = self
            .settings
            .steps
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(0)
            .clamp(0, 1_000);
        let temperature = self
            .settings
            .temperature
            .read(cx)
            .value()
            .trim()
            .replace(',', ".")
            .parse::<f32>()
            .unwrap_or(0.2)
            .clamp(0.0, 2.0);
        let language_choice = self.settings.language;
        let provider = self.settings.provider;
        let dry_run = self.settings.dry_run;
        let auto_validate = self.settings.auto_validate;
        let auto_pr = self.settings.auto_pr;

        self.config.update(|config| {
            config.language = language_choice;
            config.provider = provider;
            config.model = if model.is_empty() {
                provider.default_model().to_string()
            } else {
                model
            };
            config.api_key = api_key;
            config.api_base = api_base;
            config.max_parallel = parallel;
            config.max_steps = steps;
            config.temperature = temperature;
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
