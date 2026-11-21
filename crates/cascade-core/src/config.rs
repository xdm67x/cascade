//! Persistent application configuration (`~/.cascade/config.json`).
//!
//! Settings editable from the Settings dialog live here: language, execution
//! harness, LLM provider, credentials, per-phase model overrides and execution
//! policy. Projects live in SQLite.
//! The file is written with `0600` permissions because it can hold an API key.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::models::Role;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Openrouter,
    Openai,
    Anthropic,
    Ollama,
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 5] = [
        Provider::Openrouter,
        Provider::Openai,
        Provider::Anthropic,
        Provider::Ollama,
        Provider::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Openrouter => "openrouter",
            Provider::Openai => "openai",
            Provider::Anthropic => "anthropic",
            Provider::Ollama => "ollama",
            Provider::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Provider {
        Provider::ALL
            .into_iter()
            .find(|provider| provider.as_str() == value)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Openrouter => "OpenRouter",
            Provider::Openai => "OpenAI",
            Provider::Anthropic => "Anthropic",
            Provider::Ollama => "Ollama (local)",
            Provider::Custom => "OpenAI-compatible (custom)",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Provider::Openrouter => "anthropic/claude-sonnet-4.5",
            Provider::Openai => "gpt-5.1",
            Provider::Anthropic => "claude-sonnet-4-5",
            Provider::Ollama => "qwen3-coder:30b",
            Provider::Custom => "local-model",
        }
    }

    /// Base URL used by the OpenAI-compatible chat client.
    pub fn default_api_base(self) -> &'static str {
        match self {
            Provider::Openrouter => "https://openrouter.ai/api/v1",
            Provider::Openai => "https://api.openai.com/v1",
            Provider::Anthropic => "https://api.anthropic.com/v1",
            Provider::Ollama => "http://localhost:11434/v1",
            Provider::Custom => "",
        }
    }
}

/// Agent CLI used to run the phases.
///
/// Persisted as a lowercase string; `Auto` keeps the historical behaviour
/// (whatever model the CLI picks by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Hermes,
    Opencode,
    Pi,
    #[default]
    Auto,
    Custom,
}

impl Harness {
    pub const ALL: [Harness; 6] = [
        Harness::Claude,
        Harness::Hermes,
        Harness::Opencode,
        Harness::Pi,
        Harness::Auto,
        Harness::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Hermes => "hermes",
            Harness::Opencode => "opencode",
            Harness::Pi => "pi",
            Harness::Auto => "auto",
            Harness::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Harness {
        Harness::ALL
            .into_iter()
            .find(|harness| harness.as_str() == value)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Harness::Claude => "Claude Code",
            Harness::Hermes => "Hermes",
            Harness::Opencode => "OpenCode",
            Harness::Pi => "Pi",
            Harness::Auto => "Auto",
            Harness::Custom => "Custom",
        }
    }

    /// Models proposed by the Settings combobox for this harness.
    ///
    /// Purely indicative: the value typed by the user is forwarded verbatim to
    /// the CLI and is never validated against this list.
    pub fn model_suggestions(self) -> &'static [&'static str] {
        match self {
            Harness::Claude => &["opus", "sonnet", "haiku"],
            Harness::Hermes => &["anthropic/claude-sonnet-4.6"],
            Harness::Opencode => &["anthropic/claude-sonnet-5-5"],
            Harness::Pi | Harness::Auto | Harness::Custom => &[],
        }
    }
}

/// Model override per agent phase, persisted under `agent_models`.
///
/// An empty — or whitespace-only — entry means "use the harness default
/// model". Values are stored verbatim by [`AgentModels::set`] and cleaned up
/// on read ([`AgentModels::for_role`] callers trim through
/// [`AppConfig::model_for`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentModels {
    pub planning: String,
    pub architecture: String,
    pub implementation: String,
    pub review: String,
}

impl AgentModels {
    /// Model configured for `role`; `""` when the phase has no override.
    ///
    /// The four slots map onto the phase roles: `planning` for [`Role::Spec`]
    /// (planning/orchestration), `architecture` for [`Role::Architect`],
    /// `implementation` for [`Role::Coder`] and `review` for
    /// [`Role::Reviewer`].
    pub fn for_role(&self, role: Role) -> &str {
        match role {
            Role::Spec => &self.planning,
            Role::Architect => &self.architecture,
            Role::Coder => &self.implementation,
            Role::Reviewer => &self.review,
        }
    }

    /// Store `model` verbatim for `role` (no trimming here: see
    /// [`AppConfig::model_for`]).
    pub fn set(&mut self, role: Role, model: impl Into<String>) {
        let slot = match role {
            Role::Spec => &mut self.planning,
            Role::Architect => &mut self.architecture,
            Role::Coder => &mut self.implementation,
            Role::Reviewer => &mut self.review,
        };
        *slot = model.into();
    }

    /// True when every phase falls back to the harness default model.
    pub fn is_empty(&self) -> bool {
        [
            &self.planning,
            &self.architecture,
            &self.implementation,
            &self.review,
        ]
        .into_iter()
        .all(|model| model.trim().is_empty())
    }
}

/// Data locations, resolved once at start-up (`CASCADE_HOME` overrides).
#[derive(Clone, Debug)]
pub struct AppPaths {
    pub home: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> AppPaths {
        let home = std::env::var("CASCADE_HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs_home().map(|home| home.join(".cascade")))
            .unwrap_or_else(|| PathBuf::from(".cascade"));
        AppPaths { home }
    }

    pub fn config(&self) -> PathBuf {
        self.home.join("config.json")
    }

    pub fn database(&self) -> PathBuf {
        self.home.join("cascade.db")
    }

    pub fn worktrees(&self) -> PathBuf {
        self.home.join("worktrees")
    }

    pub fn demo_project(&self) -> PathBuf {
        self.home.join("demo-project")
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        ensure_private_dir(&self.home)
    }
}

/// Create a directory (recursively) readable only by the current user:
/// it holds the database, worktrees and a config that can contain an API key.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
    }
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Legacy single-workspace path: only used to adopt old installations.
    pub workspace_path: String,
    pub language: Language,
    pub active_project_id: Option<i64>,
    /// Agent CLI used to run the phases (`auto`: the CLI's own default).
    pub harness: Harness,
    /// Per-phase model overrides; empty slots use the harness default.
    pub agent_models: AgentModels,
    pub provider: Provider,
    pub model: String,
    pub api_key: String,
    pub api_base: String,
    pub temperature: f32,
    pub max_steps: u32,
    pub max_parallel: u32,
    pub shell_timeout: u64,
    pub dry_run: bool,
    pub auto_validate: bool,
}

impl Default for AppConfig {
    fn default() -> AppConfig {
        AppConfig {
            workspace_path: dirs_home()
                .map(|home| home.join("dev").to_string_lossy().into_owned())
                .unwrap_or_default(),
            language: Language::Fr,
            active_project_id: None,
            harness: Harness::Auto,
            agent_models: AgentModels::default(),
            provider: Provider::Openrouter,
            model: Provider::Openrouter.default_model().to_string(),
            api_key: String::new(),
            api_base: String::new(),
            temperature: 0.2,
            max_steps: 14,
            max_parallel: 3,
            shell_timeout: 120,
            dry_run: true,
            auto_validate: true,
        }
    }
}

impl AppConfig {
    pub fn has_credentials(&self) -> bool {
        if self.provider == Provider::Ollama {
            return true;
        }
        !self.api_key.trim().is_empty()
    }

    /// Dry-run is forced while no credentials are available.
    pub fn effective_dry_run(&self) -> bool {
        self.dry_run || !self.has_credentials()
    }

    /// Model identifier sent to the provider (provider-prefixed when needed).
    pub fn qualified_model(&self) -> String {
        let model = self.model.trim();
        let model = if model.is_empty() {
            self.provider.default_model()
        } else {
            model
        };
        if model.contains('/') || self.provider == Provider::Custom {
            return model.to_string();
        }
        match self.provider {
            Provider::Openrouter => format!("openrouter/{model}"),
            Provider::Openai => format!("openai/{model}"),
            Provider::Anthropic => format!("anthropic/{model}"),
            Provider::Ollama => model.to_string(),
            Provider::Custom => model.to_string(),
        }
    }

    /// Chat-completions base URL (explicit setting wins).
    pub fn resolved_api_base(&self) -> String {
        let base = self.api_base.trim();
        if base.is_empty() {
            self.provider.default_api_base().to_string()
        } else {
            base.trim_end_matches('/').to_string()
        }
    }

    pub fn workspace(&self) -> PathBuf {
        expand_tilde(&self.workspace_path)
    }

    /// Model explicitly chosen for `role`, or `None` when the phase should use
    /// the harness default. Whitespace-only values count as absent.
    pub fn model_for(&self, role: Role) -> Option<&str> {
        let model = self.agent_models.for_role(role).trim();
        if model.is_empty() {
            None
        } else {
            Some(model)
        }
    }
}

pub fn expand_tilde(value: &str) -> PathBuf {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs_home() {
            return home.join(rest);
        }
    }
    if trimmed == "~" {
        if let Some(home) = dirs_home() {
            return home;
        }
    }
    PathBuf::from(trimmed)
}

/// Thread-safe, atomically-written JSON config store.
#[derive(Debug)]
pub struct ConfigManager {
    path: PathBuf,
    inner: RwLock<AppConfig>,
}

impl ConfigManager {
    pub fn load(paths: &AppPaths) -> Arc<ConfigManager> {
        let path = paths.config();
        let config = read_config(&path).unwrap_or_default();
        Arc::new(ConfigManager {
            path,
            inner: RwLock::new(config),
        })
    }

    pub fn in_memory(config: AppConfig) -> Arc<ConfigManager> {
        let mut config = config;
        if config.model.trim().is_empty() {
            config.model = config.provider.default_model().to_string();
        }
        Arc::new(ConfigManager {
            path: PathBuf::new(),
            inner: RwLock::new(config),
        })
    }

    pub fn get(&self) -> AppConfig {
        self.inner.read().expect("config lock poisoned").clone()
    }

    pub fn language(&self) -> Language {
        self.inner.read().expect("config lock poisoned").language
    }

    /// Apply `changes` on top of the current config and persist it.
    pub fn update(&self, changes: impl FnOnce(&mut AppConfig)) -> AppConfig {
        let mut guard = self.inner.write().expect("config lock poisoned");
        changes(&mut guard);
        if guard.model.trim().is_empty() {
            guard.model = guard.provider.default_model().to_string();
        }
        let snapshot = guard.clone();
        drop(guard);
        if !self.path.as_os_str().is_empty() {
            let _ = write_config(&self.path, &snapshot);
        }
        snapshot
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn read_config(path: &Path) -> Option<AppConfig> {
    let text = fs::read_to_string(path).ok()?;
    let mut parsed: AppConfig = serde_json::from_str(&text).ok()?;
    if parsed.model.trim().is_empty() {
        parsed.model = parsed.provider.default_model().to_string();
    }
    Some(parsed)
}

fn write_config(path: &Path, config: &AppConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let body = serde_json::to_string_pretty(config)?;
    let tmp = path.with_extension("json.tmp");
    // The temp file holds the API key too: create it with 0600 so the secret
    // is never briefly world-readable between write and rename.
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(body.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, body)?;
    }
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn dry_run_is_forced_without_credentials() {
        let mut config = AppConfig {
            dry_run: false,
            ..AppConfig::default()
        };
        assert!(config.effective_dry_run());
        config.api_key = "sk-test".into();
        assert!(!config.effective_dry_run());
        config.provider = Provider::Ollama;
        config.api_key.clear();
        assert!(!config.effective_dry_run());
    }

    #[test]
    fn model_is_prefixed_once() {
        let mut config = AppConfig {
            model: "gpt-5.1".into(),
            provider: Provider::Openai,
            ..AppConfig::default()
        };
        assert_eq!(config.qualified_model(), "openai/gpt-5.1");
        config.model = "openrouter/anthropic/claude".into();
        assert_eq!(config.qualified_model(), "openrouter/anthropic/claude");
    }

    #[test]
    fn unknown_language_falls_back_to_french() {
        let config: AppConfig = serde_json::from_str(r#"{"language":"de"}"#).unwrap_or_default();
        assert_eq!(config.language, Language::Fr);
    }

    #[test]
    fn config_round_trips_through_json() {
        let dir = std::env::temp_dir().join(format!("cascade-cfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let paths = AppPaths { home: dir.clone() };
        let manager = ConfigManager::load(&paths);
        manager.update(|config| {
            config.api_key = "secret".into();
            config.language = Language::En;
        });
        let reloaded = ConfigManager::load(&paths);
        assert_eq!(reloaded.get().language, Language::En);
        assert_eq!(reloaded.get().api_key, "secret");
        let _ = fs::remove_dir_all(dir);
    }

    /// Unique, empty scratch home so tests never read a leftover config.
    fn scratch_home(tag: &str) -> PathBuf {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let unique = format!(
            "cascade-cfg-{tag}-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            SERIAL.fetch_add(1, Ordering::Relaxed),
        );
        let dir = std::env::temp_dir().join(unique);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn legacy_config_without_agent_models_reads_defaults() {
        let config: AppConfig =
            serde_json::from_str(r#"{"language":"en","harness":"claude"}"#).unwrap();
        assert_eq!(config.harness, Harness::Claude);
        assert_eq!(config.agent_models, AgentModels::default());
        assert!(config.agent_models.is_empty());
        for role in Role::ALL {
            assert_eq!(config.model_for(role), None, "role {role:?}");
        }
    }

    #[test]
    fn agent_models_round_trip_through_config_manager() {
        let home = scratch_home("agent-models");
        let paths = AppPaths { home: home.clone() };
        let manager = ConfigManager::load(&paths);
        manager.update(|config| {
            config.harness = Harness::Claude;
            config.agent_models.planning = "opus".into();
            config.agent_models.architecture = "opus".into();
            config.agent_models.implementation = "sonnet".into();
            config.agent_models.review = "haiku".into();
        });

        let written = fs::read_to_string(paths.config()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&written).unwrap();
        let section = json
            .get("agent_models")
            .and_then(|value| value.as_object())
            .expect("agent_models section is written");
        assert_eq!(section.len(), 4);
        assert_eq!(section["planning"], "opus");
        assert_eq!(section["architecture"], "opus");
        assert_eq!(section["implementation"], "sonnet");
        assert_eq!(section["review"], "haiku");

        let reloaded = ConfigManager::load(&paths);
        let config = reloaded.get();
        assert_eq!(config.harness, Harness::Claude);
        assert_eq!(config.model_for(Role::Spec), Some("opus"));
        assert_eq!(config.model_for(Role::Architect), Some("opus"));
        assert_eq!(config.model_for(Role::Coder), Some("sonnet"));
        assert_eq!(config.model_for(Role::Reviewer), Some("haiku"));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn whitespace_only_model_is_treated_as_absent() {
        let mut models = AgentModels::default();
        models.set(Role::Spec, "   ");
        models.set(Role::Coder, "\t\n");

        let config = AppConfig {
            agent_models: models,
            ..AppConfig::default()
        };
        assert_eq!(config.model_for(Role::Spec), None);
        assert_eq!(config.model_for(Role::Coder), None);
        assert!(config.agent_models.is_empty());
    }

    #[test]
    fn agent_models_are_isolated_per_role() {
        let mut models = AgentModels::default();
        models.set(Role::Spec, "opus");
        assert_eq!(models.for_role(Role::Spec), "opus");
        assert_eq!(models.for_role(Role::Architect), "");
        assert_eq!(models.for_role(Role::Coder), "");
        assert_eq!(models.for_role(Role::Reviewer), "");
        assert!(!models.is_empty());

        models.set(Role::Reviewer, "haiku");
        assert_eq!(models.planning, "opus");
        assert_eq!(models.review, "haiku");
        assert_eq!(models.architecture, "");
        assert_eq!(models.implementation, "");
    }

    #[test]
    fn harness_suggestions_are_informative_only() {
        assert!(Harness::Claude.model_suggestions().contains(&"sonnet"));
        for harness in Harness::ALL {
            // Never panics, and every harness round-trips through its name.
            let _ = harness.model_suggestions();
            assert_eq!(Harness::parse(harness.as_str()), harness);
        }
        assert!(Harness::Auto.model_suggestions().is_empty());
        assert!(Harness::Hermes
            .model_suggestions()
            .contains(&"anthropic/claude-sonnet-4.6"));
        assert!(Harness::Opencode
            .model_suggestions()
            .contains(&"anthropic/claude-sonnet-5-5"));
    }
}
