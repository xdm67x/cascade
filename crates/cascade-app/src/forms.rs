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

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::*;

use cascade_core::agents::model_catalog::{list_models, CatalogSource, ModelCatalog, ModelOption};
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

/// Above this many models the menu is narrowed by the text of the phase field.
const FILTER_THRESHOLD: usize = 15;
/// Upper bound of model rows drawn in one menu (the filter reveals the rest).
const MAX_MENU_MODELS: usize = 200;

/// Models of one harness for this session.
#[derive(Clone)]
pub enum CatalogState {
    Loading,
    Ready(Arc<ModelCatalog>),
}

pub struct SettingsForm {
    /// Per-harness model lists, kept for the whole session (cleared by the
    /// "Refresh" menu item). A result for a harness that is no longer selected
    /// only fills this cache: the display is derived from the current harness.
    pub catalogs: HashMap<Harness, CatalogState>,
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
            catalogs: HashMap::new(),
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
        self.ensure_catalog(cx);
        cx.notify();
    }

    /// Concrete harness whose models the dialog lists: the selected one, or
    /// the one `Auto` would run. `None` for a custom command (free text) and
    /// when `Auto` finds nothing installed. Choosing a model never rewrites
    /// the harness of the session.
    fn catalog_harness(&self) -> Option<Harness> {
        match self.settings.harness {
            Harness::Auto => self.config.get().resolved_harness(),
            Harness::Custom => None,
            other => Some(other),
        }
        .filter(|harness| !matches!(harness, Harness::Auto | Harness::Custom))
    }

    /// Start loading the models of the current harness unless they are cached
    /// or already loading. Cheap: called on every dialog open and harness change.
    pub fn ensure_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(harness) = self.catalog_harness() else {
            return;
        };
        if self.settings.catalogs.contains_key(&harness) {
            return;
        }
        self.settings.catalogs.insert(harness, CatalogState::Loading);
        let language = self.language();
        cx.spawn(async move |this, cx| {
            let catalog = cx
                .background_executor()
                .spawn(async move { list_models(harness, language) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings
                    .catalogs
                    .insert(harness, CatalogState::Ready(Arc::new(catalog)));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// "Refresh": forget the cached list of `harness` and ask it again.
    pub fn refresh_catalog(&mut self, harness: Harness, cx: &mut Context<Self>) {
        self.settings.catalogs.remove(&harness);
        self.ensure_catalog(cx);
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
        // The list comes from the harness itself (see `ensure_catalog`).
        let catalog_harness = self.catalog_harness();
        let catalog: Option<Arc<ModelCatalog>> = catalog_harness
            .and_then(|harness| self.settings.catalogs.get(&harness))
            .and_then(|state| match state {
                CatalogState::Ready(catalog) => Some(catalog.clone()),
                CatalogState::Loading => None,
            });
        let loading = catalog_harness.is_some() && catalog.is_none();
        let ui_language = self.language();
        let models_loading = self.tr("settings.models_loading");
        let models_refresh = self.tr("settings.models_refresh");
        let models_source = match (&catalog, catalog_harness) {
            (Some(catalog), Some(harness)) if catalog.source == CatalogSource::Live => Some(t(
                ui_language,
                "settings.models_source",
                &[("harness", harness.label())],
            )),
            _ => None,
        };
        let unavailable = catalog.as_ref().and_then(|catalog| {
            catalog.error.as_ref().map(|error| {
                t(
                    ui_language,
                    "settings.models_unavailable",
                    &[("error", error.as_str())],
                )
            })
        });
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
            let catalog = catalog.clone();
            let models_loading = models_loading.clone();
            let models_refresh = models_refresh.clone();
            let unavailable = unavailable.clone();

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
                    let listed: &[ModelOption] = catalog
                        .as_ref()
                        .map(|catalog| catalog.models.as_slice())
                        .unwrap_or(&[]);
                    let entries = model_menu_values(listed, &typed, index);
                    let mut menu = menu.min_w(px(260.0)).max_h(px(360.0)).scrollable(true);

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

                    if loading {
                        menu = menu
                            .item(PopupMenuItem::new(models_loading.clone()).disabled(true));
                    } else if let Some(message) = &unavailable {
                        menu = menu.item(PopupMenuItem::new(message.clone()).disabled(true));
                    }

                    for entry in &entries {
                        let pick_input = menu_input.clone();
                        let pick_view = view.clone();
                        let pick = entry.value.clone();
                        menu = menu.item(
                            PopupMenuItem::new(entry.label.clone())
                                .checked(current == entry.value)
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
                    if let Some(harness) = catalog_harness {
                        let refresh_view = view.clone();
                        menu = menu.item(PopupMenuItem::separator()).item(
                            PopupMenuItem::new(models_refresh.clone()).on_click(
                                move |_, _window, cx: &mut App| {
                                    let _ = refresh_view.update(cx, |this, cx| {
                                        this.refresh_catalog(harness, cx);
                                    });
                                },
                            ),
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
                                this.ensure_catalog(cx);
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
            .children(models_source.map(|source| {
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(th::FAINT))
                    .child(source)
            }))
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

/// One selectable row of a phase menu.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MenuModel {
    /// Value written into the field (and forwarded to `--model`).
    value: String,
    /// Text shown: the model's label when it differs from its id, else the id.
    label: String,
}

/// Menu rows proposed under "Default model" for one phase.
///
/// The models listed by the harness come first, in its order, then the models
/// already typed for the other phases so they can be reused in one click.
/// Values are trimmed and deduplicated, and never include the edited phase's
/// own text: an empty entry is the "Default model" item, not a suggestion.
///
/// Past [`FILTER_THRESHOLD`] models, the text of the edited field narrows the
/// list (case-insensitive substring of the id or label), unless that text is
/// itself a listed id (a value already chosen must not hide the alternatives).
/// At most [`MAX_MENU_MODELS`] harness rows are produced.
fn model_menu_values(
    models: &[ModelOption],
    current: &[String; 4],
    index: usize,
) -> Vec<MenuModel> {
    let query = current[index].trim().to_lowercase();
    let narrow = models.len() > FILTER_THRESHOLD
        && !query.is_empty()
        && !models.iter().any(|model| model.id.to_lowercase() == query);

    let mut seen = BTreeSet::new();
    let mut values = Vec::new();
    for model in models {
        let id = model.id.trim();
        if id.is_empty() || values.len() >= MAX_MENU_MODELS {
            continue;
        }
        if narrow
            && !id.to_lowercase().contains(&query)
            && !model.label.to_lowercase().contains(&query)
        {
            continue;
        }
        if seen.insert(id.to_string()) {
            let label = if model.label.trim().is_empty() || model.label == model.id {
                id.to_string()
            } else {
                model.label.trim().to_string()
            };
            values.push(MenuModel {
                value: id.to_string(),
                label,
            });
        }
    }
    let other_phases = current
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, value)| value.trim());
    for candidate in other_phases {
        if !candidate.is_empty() && seen.insert(candidate.to_string()) {
            values.push(MenuModel {
                value: candidate.to_string(),
                label: candidate.to_string(),
            });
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
    use super::{model_menu_values, MenuModel, MODEL_ROLES};
    use cascade_core::agents::model_catalog::ModelOption;
    use cascade_core::config::{AgentModels, AppPaths, ConfigManager, Harness};
    use cascade_core::models::Role;

    fn typed(values: [&str; 4]) -> [String; 4] {
        values.map(str::to_string)
    }

    fn option(id: &str, label: &str) -> ModelOption {
        ModelOption {
            id: id.to_string(),
            label: label.to_string(),
            description: String::new(),
        }
    }

    fn values(rows: &[MenuModel]) -> Vec<&str> {
        rows.iter().map(|row| row.value.as_str()).collect()
    }

    #[test]
    fn listed_models_keep_the_harness_order_and_show_their_label() {
        let current = typed(["", "", "", ""]);
        let models = [option("opus", "Opus"), option("sonnet", "sonnet")];
        let rows = model_menu_values(&models, &current, 0);
        assert_eq!(values(&rows), ["opus", "sonnet"]);
        assert_eq!(rows[0].label, "Opus", "label differs from the id");
        assert_eq!(rows[1].label, "sonnet", "same label: the id");
    }

    #[test]
    fn other_phase_models_are_reusable_and_deduplicated() {
        let current = typed(["", "opus", " custom/model ", "opus"]);
        let rows = model_menu_values(&[option("opus", "opus")], &current, 0);
        assert_eq!(values(&rows), ["opus", "custom/model"]);
    }

    #[test]
    fn a_phase_never_proposes_its_own_value() {
        let current = typed(["mine", "", "", ""]);
        assert!(model_menu_values(&[], &current, 0).is_empty());
        assert_eq!(
            values(&model_menu_values(&[], &current, 1)),
            ["mine"],
            "the other phases offer what they already hold"
        );
        assert!(model_menu_values(&[], &typed(["", "", "", ""]), 2).is_empty());
    }

    #[test]
    fn a_long_list_is_filtered_by_the_typed_text() {
        let models: Vec<ModelOption> = (0..30)
            .map(|n| option(&format!("prov/model-{n}"), &format!("Model {n}")))
            .chain([option("prov/Sonnet-X", "Sonnet X")])
            .collect();
        let rows = model_menu_values(&models, &typed(["SONNET", "", "", ""]), 0);
        assert_eq!(values(&rows), ["prov/Sonnet-X"], "case-insensitive");
        // An exact listed id is a chosen value: nothing is hidden.
        let all = model_menu_values(&models, &typed(["prov/model-3", "", "", ""]), 0);
        assert_eq!(all.len(), 31);
        // A short list is never filtered.
        let short = [option("a/one", "a/one"), option("b/two", "b/two")];
        assert_eq!(model_menu_values(&short, &typed(["zzz", "", "", ""]), 0).len(), 2);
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
}
