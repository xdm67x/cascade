//! End-to-end contract of the per-phase agent models.
//!
//! [`cascade_core::config::AgentModels`] is only useful if its value actually
//! reaches the harness command line. The unit tests in `agents/harness.rs`
//! cover the private command builder; this suite exercises the public path
//! `AgentModels` → `AppConfig::model_for` → `run_prompt` → real process.
//!
//! A `Custom` harness running `echo` is the only executable involved, so the
//! suite passes on a machine where Claude Code, Hermes, Pi and OpenCode are
//! not installed: the behaviour under test is Cascade's, not an agent CLI's.
//!
//! Every test owns its workspace through [`TempDir`], which removes the
//! directory on drop — including when an assertion panics.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cascade_core::agents::harness::{run_prompt, HarnessMode, HarnessRun};
use cascade_core::config::{AgentModels, AppConfig, AppPaths, ConfigManager, Harness};
use cascade_core::i18n::Language;
use cascade_core::models::Role;

// --------------------------------------------------------------------------- //
// Fixtures
// --------------------------------------------------------------------------- //

/// Unique, self-cleaning temporary directory.
///
/// `std::process::id` and the nanosecond clock keep concurrent test binaries
/// apart; the atomic counter keeps the tests of this binary apart even when
/// two of them start within the same clock tick.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "cascade-agent-models-{label}-{}-{stamp}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create the temporary workspace");
        TempDir { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Config that runs a shell one-liner instead of a coding agent.
///
/// `dry_run: false` is required for a real process to be spawned, and
/// `shell_timeout` is the documented minimum so a stuck process dies fast.
fn echo_config(template: &str) -> AppConfig {
    AppConfig {
        harness: Harness::Custom,
        harness_command: template.to_string(),
        dry_run: false,
        shell_timeout: 5,
        language: Language::En,
        ..AppConfig::default()
    }
}

/// Run `config`'s custom command for `role`, collecting the emitted lines.
fn run_for_role(
    config: &AppConfig,
    workspace: &Path,
    role: Role,
) -> (HarnessRun, Vec<(String, String)>) {
    let emitted = RefCell::new(Vec::new());
    let run = run_prompt(
        config,
        workspace,
        "ignored by the echo template",
        HarnessMode::Execute,
        role,
        Language::En,
        &|level, message| {
            emitted
                .borrow_mut()
                .push((level.to_string(), message.to_string()))
        },
    );
    (run, emitted.into_inner())
}

// --------------------------------------------------------------------------- //
// Persistence contract
// --------------------------------------------------------------------------- //

#[test]
fn legacy_config_has_no_models() {
    // A file written before CASC-1: no `agent_models` key at all.
    let config: AppConfig =
        serde_json::from_str(r#"{"language":"en","harness":"claude"}"#).expect("legacy config");
    assert!(
        config.model_for(Role::Implementer).is_none(),
        "a legacy config must fall back to the harness default model"
    );
    assert!(
        config.agent_models.is_empty(),
        "no phase may report a model: {:?}",
        config.agent_models
    );
}

#[test]
fn models_round_trip_through_config_manager() {
    let home = TempDir::new("roundtrip");
    let paths = AppPaths {
        home: home.path().to_path_buf(),
    };
    // Four distinct values: swapping two slots would be caught here.
    let expected = AgentModels {
        planning: "opus".to_string(),
        architecture: "sonnet".to_string(),
        implementation: "openai/gpt-5".to_string(),
        review: "haiku".to_string(),
    };

    let manager = ConfigManager::load(&paths);
    manager.update(|config| {
        config
            .agent_models
            .set(Role::Orchestrator, expected.planning.clone());
        config
            .agent_models
            .set(Role::Architect, expected.architecture.clone());
        config
            .agent_models
            .set(Role::Implementer, expected.implementation.clone());
        config
            .agent_models
            .set(Role::Reviewer, expected.review.clone());
    });

    let reloaded = ConfigManager::load(&paths).get();
    assert_eq!(reloaded.agent_models, expected);
    for (role, model) in [
        (Role::Orchestrator, "opus"),
        (Role::Architect, "sonnet"),
        (Role::Implementer, "openai/gpt-5"),
        (Role::Reviewer, "haiku"),
    ] {
        assert_eq!(
            reloaded.model_for(role),
            Some(model),
            "{} lost its model across a reload",
            role.as_str()
        );
    }
}

#[test]
fn blank_model_is_treated_as_absent() {
    let mut config = AppConfig::default();
    config.agent_models.set(Role::Reviewer, "   ");
    assert!(
        config.model_for(Role::Reviewer).is_none(),
        "whitespace must mean \"no override\", not a model named \"   \""
    );
    assert!(config.agent_models.is_empty());
}

// --------------------------------------------------------------------------- //
// Execution contract (real process, no agent CLI)
// --------------------------------------------------------------------------- //

#[test]
fn custom_harness_receives_the_model_of_its_phase() {
    let workspace = TempDir::new("phase-model");
    let mut config = echo_config("echo MODEL={model}");
    config.agent_models.set(Role::Implementer, "openai/gpt-5");

    let (result, _) = run_for_role(&config, workspace.path(), Role::Implementer);
    assert!(result.ok, "harness failed: {:?}", result.error);
    assert!(
        result.output.contains("MODEL=openai/gpt-5"),
        "the implementation model never reached the command: {}",
        result.output
    );
}

#[test]
fn another_phase_does_not_reuse_the_model() {
    let workspace = TempDir::new("phase-isolation");
    let mut config = echo_config("echo MODEL={model}");
    // Only the implementation phase has a model.
    config.agent_models.set(Role::Implementer, "openai/gpt-5");

    let (result, emitted) = run_for_role(&config, workspace.path(), Role::Reviewer);
    assert!(!result.ok, "the review phase must not run without a model");
    let error = result.error.clone().unwrap_or_default();
    assert!(
        error.contains("Review"),
        "the error must name the review phase: {error}"
    );
    assert!(
        result.output.trim().is_empty(),
        "no command may be launched, got: {}",
        result.output
    );
    // One event only, the error: no "step" line means nothing was spawned.
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    assert_eq!(emitted[0].0, "error");
}

#[test]
fn model_with_spaces_is_shell_quoted() {
    let workspace = TempDir::new("quoting");
    let mut config = echo_config("echo MODEL={model}");
    config.agent_models.set(Role::Architect, "my model");

    let (result, _) = run_for_role(&config, workspace.path(), Role::Architect);
    assert!(
        result.ok,
        "a model with a space must be quoted, not split: {:?}",
        result.error
    );
    assert!(
        result.output.contains("MODEL=my model"),
        "the model was mangled by the shell: {}",
        result.output
    );
    assert!(
        result
            .output
            .lines()
            .any(|line| line.trim() == "MODEL=my model"),
        "the value was split on the space: {}",
        result.output
    );
}
