//! Persistent application configuration (`~/.cascade/config.json`).
//!
//! Settings editable from the Settings dialog live here: language, LLM
//! provider, credentials and execution policy. Projects live in SQLite.
//! The file is written with `0600` permissions because it can hold an API key.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;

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
    pub provider: Provider,
    pub model: String,
    pub api_key: String,
    pub api_base: String,
    pub temperature: f32,
    /// Steps allowed per agent run: `0` = no step limit (loop detection takes
    /// over), `>= 1` = hard limit for that many steps.
    pub max_steps: u32,
    pub max_parallel: u32,
    pub shell_timeout: u64,
    pub dry_run: bool,
    pub auto_validate: bool,
    /// Publish every finished implementation as a pull request.
    pub auto_pr: bool,
    /// Schema version of the persisted config. Missing on legacy files (1);
    /// `write_config` always stores 2.
    #[serde(default = "legacy_config_version")]
    pub config_version: u32,
}

/// Configs written before the versioned schema report 1 when the field is
/// absent, which triggers the one-shot migration in `read_config`.
fn legacy_config_version() -> u32 {
    1
}

impl Default for AppConfig {
    fn default() -> AppConfig {
        AppConfig {
            workspace_path: dirs_home()
                .map(|home| home.join("dev").to_string_lossy().into_owned())
                .unwrap_or_default(),
            language: Language::Fr,
            active_project_id: None,
            provider: Provider::Openrouter,
            model: Provider::Openrouter.default_model().to_string(),
            api_key: String::new(),
            api_base: String::new(),
            temperature: 0.2,
            // 0 = no step limit; the agent's loop guard stops runaway runs.
            max_steps: 0,
            max_parallel: 3,
            shell_timeout: 120,
            // Real LLM as soon as credentials exist; `effective_dry_run()`
            // keeps simulating keyless installs.
            dry_run: false,
            auto_validate: true,
            auto_pr: true,
            config_version: 2,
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
    if parsed.config_version < 2 {
        // One-shot migration (v1 -> v2): with credentials configured the real
        // provider is now the default; the historical `dry_run: true` default
        // only made sense for keyless installs. Later explicit re-enabling
        // persists because the version is bumped.
        let has_credentials =
            parsed.provider == Provider::Ollama || !parsed.api_key.trim().is_empty();
        if parsed.dry_run && has_credentials {
            parsed.dry_run = false;
        }
        parsed.config_version = 2;
    }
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
    fn legacy_keyed_config_migrates_out_of_dry_run() {
        let dir = std::env::temp_dir().join(format!("cascade-mig-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        // v1 file: dry_run was the historical default even with a key set.
        let home = AppPaths { home: dir.clone() };
        fs::write(
            home.config(),
            r#"{"language":"en","provider":"openrouter","api_key":"sk-x","dry_run":true}"#,
        )
        .unwrap();
        let manager = ConfigManager::load(&home);
        assert!(
            !manager.get().dry_run,
            "a configured key must use the real LLM"
        );
        // Re-saving persists v2, so an explicit re-enable survives a reload.
        manager.update(|config| config.dry_run = true);
        let reloaded = ConfigManager::load(&home);
        assert!(reloaded.get().dry_run);
        // Keyless legacy installs keep the forced simulation default.
        let keyless_home = AppPaths {
            home: dir.join("keyless"),
        };
        fs::create_dir_all(&keyless_home.home).unwrap();
        fs::write(keyless_home.config(), r#"{"language":"en","dry_run":true}"#).unwrap();
        let keyless = ConfigManager::load(&keyless_home);
        assert!(keyless.get().dry_run);
        assert!(keyless.get().effective_dry_run());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn step_limit_defaults_to_unlimited() {
        assert_eq!(AppConfig::default().max_steps, 0);
        // A legacy file that predates the field keeps the unlimited default.
        let config: AppConfig = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(config.max_steps, 0);
    }

    #[test]
    fn auto_pr_defaults_to_true_for_legacy_configs() {
        assert!(AppConfig::default().auto_pr);
        // config.json v2 written before the field existed still loads.
        let config: AppConfig =
            serde_json::from_str(r#"{"language":"en","config_version":2}"#).unwrap();
        assert!(config.auto_pr);
    }

    #[test]
    fn legacy_step_limit_is_kept() {
        let dir = std::env::temp_dir().join(format!("cascade-steps-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let home = AppPaths { home: dir.clone() };
        fs::write(home.config(), r#"{"language":"en","max_steps":14}"#).unwrap();
        let manager = ConfigManager::load(&home);
        assert_eq!(manager.get().max_steps, 14);
        let _ = fs::remove_dir_all(dir);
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
}
