//! Persistent application configuration (`~/.cascade/config.json`).
//!
//! Settings editable from the Settings dialog live here: language, agent
//! harness and execution policy. Projects live in SQLite. The file is written
//! with `0600` permissions because a custom harness command may embed a token.
//!
//! The built-in LLM loop was removed: agents are always an external harness
//! (Claude Code, Hermes, Pi, OpenCode or a custom command). When none is
//! installed, Cascade falls back to a deterministic Dry-Run simulation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::models::Role;

/// External agent harness used to execute tickets.
///
/// `Auto` picks the first one found on `PATH`, in the order Claude Code,
/// OpenCode, Pi, Hermes. There is no built-in fallback any more: when nothing
/// is installed the app runs in Dry-Run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    #[default]
    Auto,
    Claude,
    Hermes,
    Pi,
    Opencode,
    Custom,
}

impl Harness {
    pub const ALL: [Harness; 6] = [
        Harness::Auto,
        Harness::Claude,
        Harness::Hermes,
        Harness::Pi,
        Harness::Opencode,
        Harness::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Auto => "auto",
            Harness::Claude => "claude",
            Harness::Hermes => "hermes",
            Harness::Pi => "pi",
            Harness::Opencode => "opencode",
            Harness::Custom => "custom",
        }
    }

    /// Unknown values (including the retired `builtin`) fall back to `Auto`.
    pub fn parse(value: &str) -> Harness {
        Harness::ALL
            .into_iter()
            .find(|harness| harness.as_str() == value)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Harness::Auto => "Auto (harness détecté)",
            Harness::Claude => "Claude Code",
            Harness::Hermes => "Hermes Agent",
            Harness::Pi => "Pi",
            Harness::Opencode => "OpenCode",
            Harness::Custom => "Commande personnalisée",
        }
    }

    /// Binary looked up on `PATH` (`None` for Auto and for a custom command,
    /// which is validated at run time).
    pub fn binary(self) -> Option<&'static str> {
        match self {
            Harness::Auto => None,
            Harness::Claude => Some("claude"),
            Harness::Hermes => Some("hermes"),
            Harness::Pi => Some("pi"),
            Harness::Opencode => Some("opencode"),
            Harness::Custom => None,
        }
    }

    /// Static fallback list of models for this harness.
    ///
    /// The Settings dialog asks the harness itself
    /// ([`crate::agents::model_catalog::list_models`]) and only uses this list
    /// when that listing is impossible (binary missing, timeout, unreadable or
    /// empty answer). Purely indicative: the value typed by the user is
    /// forwarded verbatim to the CLI and is never validated against any list.
    pub fn model_suggestions(self) -> &'static [&'static str] {
        match self {
            Harness::Claude => &["opus", "sonnet", "haiku"],
            Harness::Hermes => &["anthropic/claude-sonnet-4.6"],
            Harness::Opencode => &["anthropic/claude-sonnet-5-5"],
            Harness::Pi | Harness::Auto | Harness::Custom => &[],
        }
    }

    /// Order used by `Auto`.
    pub const AUTO_ORDER: [Harness; 4] = [
        Harness::Claude,
        Harness::Opencode,
        Harness::Pi,
        Harness::Hermes,
    ];
}

/// Model override per agent phase, persisted under `agent_models`.
///
/// An empty — or whitespace-only — entry means "use the harness default
/// model". Values are stored verbatim by [`AgentModels::set`] and cleaned up on
/// read ([`AgentModels::for_role`] callers trim through [`AppConfig::model_for`]).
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
    /// The four slots map onto the phase roles: `planning` for
    /// [`Role::Orchestrator`], `architecture` for [`Role::Architect`],
    /// `implementation` for [`Role::Implementer`] and `review` for
    /// [`Role::Reviewer`].
    pub fn for_role(&self, role: Role) -> &str {
        match role {
            Role::Orchestrator => &self.planning,
            Role::Architect => &self.architecture,
            Role::Implementer => &self.implementation,
            Role::Reviewer => &self.review,
        }
    }

    /// Store `model` verbatim for `role` (no trimming here: see
    /// [`AppConfig::model_for`]).
    pub fn set(&mut self, role: Role, model: impl Into<String>) {
        let slot = match role {
            Role::Orchestrator => &mut self.planning,
            Role::Architect => &mut self.architecture,
            Role::Implementer => &mut self.implementation,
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

/// Create a directory (recursively) readable only by the current user.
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

/// Tolerates harness values written by older builds (notably `builtin`).
fn deserialize_harness<'de, D>(deserializer: D) -> Result<Harness, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(Harness::parse(&value))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Legacy single-workspace path: only used to adopt old installations.
    pub workspace_path: String,
    pub language: Language,
    pub active_project_id: Option<i64>,
    /// External agent harness (Claude Code, Hermes, Pi, OpenCode, custom).
    #[serde(deserialize_with = "deserialize_harness")]
    pub harness: Harness,
    /// Command template used when `harness = custom`; `{prompt}` is replaced
    /// by the shell-quoted prompt.
    pub harness_command: String,
    /// Per-phase model overrides; empty slots use the harness default.
    pub agent_models: AgentModels,
    pub max_parallel: u32,
    /// Seconds before a harness run is killed (multiplied for agent runs).
    pub shell_timeout: u64,
    pub dry_run: bool,
    pub auto_validate: bool,
    /// Publish every finished implementation as a pull request.
    pub auto_pr: bool,
}

impl Default for AppConfig {
    fn default() -> AppConfig {
        AppConfig {
            workspace_path: dirs_home()
                .map(|home| home.join("dev").to_string_lossy().into_owned())
                .unwrap_or_default(),
            language: Language::Fr,
            active_project_id: None,
            // Auto: use an installed coding-agent harness when there is one.
            harness: Harness::Auto,
            harness_command: String::new(),
            agent_models: AgentModels::default(),
            max_parallel: 3,
            shell_timeout: 120,
            dry_run: false,
            auto_validate: true,
            auto_pr: true,
        }
    }
}

impl AppConfig {
    /// Dry-run is forced when the user asks for it, or when `Auto` finds no
    /// harness at all. An explicitly selected harness is never silently
    /// replaced by the simulation: a missing binary surfaces as an error.
    pub fn effective_dry_run(&self) -> bool {
        self.dry_run || self.resolved_harness().is_none()
    }

    /// Concrete harness this config will run.
    ///
    /// `Auto` resolves to the first installed CLI; `None` means no harness is
    /// available (Dry-Run). An explicit choice is always returned, so the run
    /// reports the missing binary instead of hiding it.
    pub fn resolved_harness(&self) -> Option<Harness> {
        match self.harness {
            Harness::Auto => Harness::AUTO_ORDER
                .into_iter()
                .find(|harness| harness.binary().map(binary_on_path).unwrap_or(false)),
            Harness::Custom => Some(Harness::Custom),
            other => Some(other),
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

/// True when `name` names an executable found in one of the `PATH` folders.
pub fn binary_on_path(name: &str) -> bool {
    if name.trim().is_empty() {
        return false;
    }
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|directory| {
                let candidate = directory.join(name);
                candidate.is_file()
            })
        })
        .unwrap_or(false)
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
    // Unknown keys from older builds (`provider`, `api_key`, `model`,
    // `config_version`…) are ignored by serde.
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_config(path: &Path, config: &AppConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let body = serde_json::to_string_pretty(config)?;
    let tmp = path.with_extension("json.tmp");
    // A custom harness command may embed a token: create the temp file with
    // 0600 so it is never briefly world-readable between write and rename.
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
    fn dry_run_can_be_forced() {
        let config = AppConfig {
            dry_run: true,
            ..AppConfig::default()
        };
        assert!(config.effective_dry_run());
    }

    #[test]
    fn an_explicit_harness_is_never_simulated() {
        let config = AppConfig {
            dry_run: false,
            harness: Harness::Custom,
            harness_command: "my-agent --prompt {prompt}".into(),
            ..AppConfig::default()
        };
        assert!(!config.effective_dry_run());
        assert_eq!(config.resolved_harness(), Some(Harness::Custom));
    }

    #[test]
    fn the_retired_builtin_value_falls_back_to_auto() {
        assert_eq!(Harness::parse("builtin"), Harness::Auto);
    }

    #[test]
    fn unknown_language_falls_back_to_french() {
        let config: AppConfig = serde_json::from_str(r#"{"language":"de"}"#).unwrap_or_default();
        assert_eq!(config.language, Language::Fr);
    }

    #[test]
    fn legacy_keys_are_ignored() {
        let config: AppConfig = serde_json::from_str(
            r#"{"language":"en","provider":"openai","api_key":"sk-old","model":"gpt-5.1","config_version":2,"harness":"builtin"}"#,
        )
        .unwrap();
        assert_eq!(config.language, Language::En);
        assert_eq!(config.harness, Harness::Auto);
    }

    #[test]
    fn auto_pr_defaults_to_true_for_legacy_configs() {
        assert!(AppConfig::default().auto_pr);
        let config: AppConfig = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert!(config.auto_pr);
    }

    #[test]
    fn config_round_trips_through_json() {
        let dir = std::env::temp_dir().join(format!("cascade-cfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let paths = AppPaths { home: dir.clone() };
        let manager = ConfigManager::load(&paths);
        manager.update(|config| {
            config.language = Language::En;
            config.harness = Harness::Pi;
            config.harness_command = "pi --prompt {prompt}".into();
        });
        let reloaded = ConfigManager::load(&paths);
        assert_eq!(reloaded.get().language, Language::En);
        assert_eq!(reloaded.get().harness, Harness::Pi);
        assert_eq!(reloaded.get().harness_command, "pi --prompt {prompt}");
        let _ = fs::remove_dir_all(dir);
    }

    /// Unique, empty scratch home so tests never read a leftover config.
    fn scratch_home(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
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
        assert_eq!(config.model_for(Role::Orchestrator), Some("opus"));
        assert_eq!(config.model_for(Role::Architect), Some("opus"));
        assert_eq!(config.model_for(Role::Implementer), Some("sonnet"));
        assert_eq!(config.model_for(Role::Reviewer), Some("haiku"));
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn whitespace_only_model_is_treated_as_absent() {
        let mut models = AgentModels::default();
        models.set(Role::Orchestrator, "   ");
        models.set(Role::Implementer, "\t\n");

        let config = AppConfig {
            agent_models: models,
            ..AppConfig::default()
        };
        assert_eq!(config.model_for(Role::Orchestrator), None);
        assert_eq!(config.model_for(Role::Implementer), None);
        assert!(config.agent_models.is_empty());
    }

    #[test]
    fn agent_models_are_isolated_per_role() {
        let mut models = AgentModels::default();
        models.set(Role::Orchestrator, "opus");
        assert_eq!(models.for_role(Role::Orchestrator), "opus");
        assert_eq!(models.for_role(Role::Architect), "");
        assert_eq!(models.for_role(Role::Implementer), "");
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
