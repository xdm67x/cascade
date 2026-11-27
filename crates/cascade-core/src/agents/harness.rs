//! External coding-agent harnesses.
//!
//! Cascade delegates a ticket to an already-installed agent CLI instead of
//! running its own tool loop: Claude Code, Hermes, Pi, OpenCode, or any
//! custom command. Each harness runs non-interactively inside the ticket
//! workspace (its git worktree), so it sees exactly the files and branch of
//! the ticket and never the main checkout.
//!
//! The harness only ever receives one prompt string and prints its final
//! answer on stdout; `changed_files` is read back from `git status`, which
//! keeps this module independent from each CLI's output format.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{AppConfig, Harness};
use crate::i18n::{t, Language};
use crate::models::Role;

/// Whether the harness may modify the workspace.
///
/// The feature planner runs in `Plan` mode: it explores the repository but
/// never writes, so a hallucinated edit cannot land in the main checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HarnessMode {
    Plan,
    Execute,
}

/// Live progress of one harness run, reported while the process is alive.
///
/// A `HarnessRun` only describes the *outcome* of a run; the UI needs to draw
/// a card while the CLI is still working. [`run_prompt_observed`] therefore
/// publishes this small value on a timer: how long the process has been
/// running, how much it said, and which files it already touched.
///
/// Everything here is derived from cheap, non-blocking reads (`Instant`,
/// an atomic counter, one `git status`), never from the pipes the harness is
/// still writing to, so observing a run cannot slow it down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HarnessTick {
    /// Time since the process was spawned.
    pub elapsed: Duration,
    /// Non-empty lines received on stdout and stderr so far.
    pub lines: usize,
    /// Files `git status` reports in the workspace at tick time.
    ///
    /// Empty when the workspace is not a usable repository (or `git` is
    /// missing): a tick is a status report, never an error.
    pub changed_files: Vec<String>,
}

/// Minimum delay between two [`HarnessTick`] notifications.
///
/// 400 ms is fast enough for a live card and slow enough that the `git status`
/// probe stays negligible compared to the agent run itself.
pub const TICK_INTERVAL: Duration = Duration::from_millis(400);

pub struct HarnessRun {
    pub ok: bool,
    pub output: String,
    pub error: Option<String>,
}

/// Concrete harness that will be used for this configuration.
pub fn selected(config: &AppConfig) -> Option<Harness> {
    config.resolved_harness()
}

/// Why a harness command could not be built. Every variant maps to one
/// translated message in [`run_prompt`]; nothing is launched on error.
#[derive(Debug, PartialEq, Eq)]
enum CommandError {
    /// No harness is installed and none was configured explicitly.
    NoHarness,
    /// `harness = custom` with a blank `harness_command`.
    EmptyCustomCommand,
    /// The custom template uses `{model}` but the phase has no model.
    ModelRequired,
}

/// Program and arguments for one non-interactive run.
///
/// The per-phase model from [`AppConfig::model_for`] is appended to each CLI
/// with its native `--model` flag. Custom commands are expanded with
/// `{prompt}` and `{model}` and executed through `sh -c`, so a user can chain
/// flags or wrap an agent in a script.
fn command_for(
    config: &AppConfig,
    prompt: &str,
    mode: HarnessMode,
    role: Role,
) -> Result<(String, Vec<String>), CommandError> {
    let harness = selected(config).ok_or(CommandError::NoHarness)?;
    let model = config.model_for(role);
    match harness {
        Harness::Auto => Err(CommandError::NoHarness),
        Harness::Claude => {
            let mut args = vec![
                "-p".to_string(),
                prompt.to_string(),
                "--output-format".to_string(),
                "text".to_string(),
            ];
            match mode {
                // Read-only exploration: writes are simply not allowed.
                HarnessMode::Plan => args.push("--allowedTools".to_string()),
                // Non-interactive runs cannot answer permission prompts.
                HarnessMode::Execute => args.push("--dangerously-skip-permissions".to_string()),
            }
            if mode == HarnessMode::Plan {
                args.push("Read,Glob,Grep".to_string());
            }
            push_model(&mut args, model);
            Ok(("claude".to_string(), args))
        }
        Harness::Hermes => {
            let mut args = vec!["-z".to_string(), prompt.to_string()];
            if mode == HarnessMode::Execute {
                args.push("--yolo".to_string());
            }
            push_model(&mut args, model);
            Ok(("hermes".to_string(), args))
        }
        Harness::Pi => {
            let mut args = vec![
                "-p".to_string(),
                prompt.to_string(),
                "--mode".to_string(),
                "text".to_string(),
                "--no-session".to_string(),
            ];
            push_model(&mut args, model);
            Ok(("pi".to_string(), args))
        }
        Harness::Opencode => {
            // `opencode run` takes the prompt as a positional argument after
            // its flags: `--model` must come first.
            let mut args = vec!["run".to_string()];
            push_model(&mut args, model);
            args.push(prompt.to_string());
            Ok(("opencode".to_string(), args))
        }
        Harness::Custom => {
            let template = config.harness_command.trim();
            if template.is_empty() {
                return Err(CommandError::EmptyCustomCommand);
            }
            let command = expand_custom(template, prompt, model)?;
            Ok(("sh".to_string(), vec!["-c".to_string(), command]))
        }
    }
}

/// Append `--model <model>` when the phase defines a model.
///
/// A blank or whitespace-only entry never reaches this point:
/// [`AppConfig::model_for`] already trims it to `None`, so the command line is
/// byte-for-byte the same as before per-phase models existed.
fn push_model(args: &mut Vec<String>, model: Option<&str>) {
    if let Some(model) = model {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
}

/// Expand `{prompt}` and `{model}` in a custom command template in one pass.
///
/// A single left-to-right scan (instead of two `str::replace` calls) keeps a
/// prompt that mentions `{model}` — or a model name containing `{prompt}` —
/// from being expanded a second time.
fn expand_custom(
    template: &str,
    prompt: &str,
    model: Option<&str>,
) -> Result<String, CommandError> {
    let mut expanded = String::with_capacity(template.len() + prompt.len() + 16);
    let mut rest = template;
    while let Some(index) = rest.find('{') {
        expanded.push_str(&rest[..index]);
        let tail = &rest[index..];
        if let Some(after) = tail.strip_prefix("{prompt}") {
            expanded.push_str(&shell_quote(prompt));
            rest = after;
        } else if let Some(after) = tail.strip_prefix("{model}") {
            let Some(model) = model else {
                return Err(CommandError::ModelRequired);
            };
            expanded.push_str(&shell_quote(model));
            rest = after;
        } else {
            expanded.push('{');
            rest = &tail[1..];
        }
    }
    expanded.push_str(rest);
    Ok(expanded)
}

/// Model actually forwarded to the command, if any.
///
/// A custom template that does not reference `{model}` ignores the phase
/// model, so the run must not advertise a model it never passes.
fn model_in_use(config: &AppConfig, harness: Harness, role: Role) -> Option<&str> {
    let model = config.model_for(role)?;
    if harness == Harness::Custom && !config.harness_command.contains("{model}") {
        return None;
    }
    Some(model)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Run the configured harness on `prompt` inside `workspace`.
///
/// Output is streamed line by line through `emit` (`info` for stdout, `warn`
/// for stderr) and also collected for the caller. The process is killed when
/// `shell_timeout * 5` seconds elapse (bounded to 30 minutes).
///
/// Without an observer this is a plain run: [`run_prompt_observed`] with
/// `None`, kept as the historical entry point so the planner and the tests
/// never have to know about instrumentation.
pub fn run_prompt(
    config: &AppConfig,
    workspace: &Path,
    prompt: &str,
    mode: HarnessMode,
    role: Role,
    language: Language,
    emit: &dyn Fn(&str, &str),
) -> HarnessRun {
    run_prompt_observed(config, workspace, prompt, mode, role, language, emit, None)
}

/// Same run, with live progress published to `observe`.
///
/// `observe` is called at most every [`TICK_INTERVAL`] while `try_wait` polls
/// the child, plus once before the function returns — so the caller always
/// gets a last tick carrying [`changed_files`] of the finished run. The tick
/// is produced on this thread, between two `try_wait` calls: the pipes keep
/// being drained by their own readers, so a slow observer cannot deadlock the
/// child on a full pipe buffer.
#[allow(clippy::too_many_arguments)] // lint de la toolchain 1.100, code antérieur à CASC-22
pub fn run_prompt_observed(
    config: &AppConfig,
    workspace: &Path,
    prompt: &str,
    mode: HarnessMode,
    role: Role,
    language: Language,
    emit: &dyn Fn(&str, &str),
    observe: Option<&dyn Fn(&HarnessTick)>,
) -> HarnessRun {
    let Some(harness) = selected(config) else {
        let message = t(language, "harness.not_found", &[("harness", "Auto")]);
        emit("error", &message);
        return HarnessRun {
            ok: false,
            output: String::new(),
            error: Some(message),
        };
    };
    let (program, args) = match command_for(config, prompt, mode, role) {
        Ok(command) => command,
        Err(error) => {
            let message = match error {
                CommandError::EmptyCustomCommand => t(language, "harness.no_command", &[]),
                CommandError::ModelRequired => {
                    let phase = t(language, role.phase_label_key(), &[]);
                    t(
                        language,
                        "harness.model_required",
                        &[("phase", &phase), ("model", "{model}")],
                    )
                }
                CommandError::NoHarness => t(
                    language,
                    "harness.not_found",
                    &[("harness", harness.label())],
                ),
            };
            emit("error", &message);
            return HarnessRun {
                ok: false,
                output: String::new(),
                error: Some(message),
            };
        }
    };

    let model = model_in_use(config, harness, role);
    let running = match model {
        Some(model) => t(
            language,
            "harness.running_model",
            &[
                ("harness", harness.label()),
                ("model", model),
                ("program", &program),
            ],
        ),
        None => t(
            language,
            "harness.running",
            &[("harness", harness.label()), ("program", &program)],
        ),
    };
    emit("step", &running);
    let mut command = Command::new(&program);
    command
        .args(&args)
        .current_dir(workspace)
        // A coding agent must never wait on an interactive prompt.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("CI", "1")
        .env("NO_COLOR", "1");
    // Declared before the spawn so the elapsed time of the first tick already
    // includes the CLI startup.
    let started = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let message = t(
                language,
                "harness.failed",
                &[("harness", harness.label()), ("error", &error.to_string())],
            );
            emit("error", &message);
            return HarnessRun {
                ok: false,
                output: String::new(),
                error: Some(message),
            };
        }
    };

    let stdout = Arc::new(Mutex::new(String::new()));
    let stderr = Arc::new(Mutex::new(String::new()));
    // Counted by the readers instead of re-scanned by every tick: an agent can
    // produce megabytes of output and a tick must stay O(1).
    let line_count = Arc::new(AtomicUsize::new(0));
    let readers = [
        (
            child
                .stdout
                .take()
                .map(|pipe| Box::new(BufReader::new(pipe)) as Box<dyn BufRead + Send>),
            stdout.clone(),
        ),
        (
            child
                .stderr
                .take()
                .map(|pipe| Box::new(BufReader::new(pipe)) as Box<dyn BufRead + Send>),
            stderr.clone(),
        ),
    ];
    let mut handles = Vec::new();
    for (reader, sink) in readers {
        let Some(reader) = reader else {
            continue;
        };
        let counter = line_count.clone();
        handles.push(std::thread::spawn(move || {
            let mut line = String::new();
            let mut reader = reader;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = line.trim_end_matches(['\n', '\r']).to_string();
                        if text.trim().is_empty() {
                            continue;
                        }
                        if let Ok(mut sink) = sink.lock() {
                            sink.push_str(&text);
                            sink.push('\n');
                        }
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }

    let timeout = Duration::from_secs(config.shell_timeout.max(120).saturating_mul(5).min(1_800));
    let deadline = Instant::now() + timeout;
    // First tick immediately after the spawn: the card appears as soon as the
    // CLI exists, even if it stays silent for a while.
    let mut last_tick: Option<Instant> = None;
    notify_tick(
        observe,
        started,
        workspace,
        &line_count,
        &mut last_tick,
        true,
    );
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                notify_tick(
                    observe,
                    started,
                    workspace,
                    &line_count,
                    &mut last_tick,
                    false,
                );
                std::thread::sleep(Duration::from_millis(60));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(error) => {
                notify_tick(
                    observe,
                    started,
                    workspace,
                    &line_count,
                    &mut last_tick,
                    true,
                );
                let message = t(
                    language,
                    "harness.failed",
                    &[("harness", harness.label()), ("error", &error.to_string())],
                );
                emit("error", &message);
                return HarnessRun {
                    ok: false,
                    output: String::new(),
                    error: Some(message),
                };
            }
        }
    };
    for handle in handles {
        let _ = handle.join();
    }
    // Last tick once the pipes are drained: it is the authoritative
    // `changed_files` of the run (the one the orchestrator keeps) and the final
    // line count. It runs on every exit path below, success, failure or
    // timeout.
    notify_tick(
        observe,
        started,
        workspace,
        &line_count,
        &mut last_tick,
        true,
    );
    let output = stdout.lock().map(|value| value.clone()).unwrap_or_default();
    let diagnostics = stderr.lock().map(|value| value.clone()).unwrap_or_default();
    // Replayed after the readers joined: `emit` is not `Sync`, so it stays on
    // this thread while the pipes are drained in parallel.
    for line in output.lines() {
        emit("info", line);
    }
    for line in diagnostics.lines() {
        emit("warn", line);
    }

    let Some(status) = status else {
        let message = t(
            language,
            "harness.timeout",
            &[
                ("harness", harness.label()),
                ("seconds", &timeout.as_secs().to_string()),
            ],
        );
        emit("error", &message);
        return HarnessRun {
            ok: false,
            output,
            error: Some(message),
        };
    };
    if status.success() && output.trim().is_empty() {
        // A CLI that exits 0 without any answer (lost auth, silent crash) must
        // not be reported as a successful agent run.
        let message = t(
            language,
            "harness.failed",
            &[
                ("harness", harness.label()),
                ("error", &t(language, "harness.empty", &[])),
            ],
        );
        emit("error", &message);
        return HarnessRun {
            ok: false,
            output,
            error: Some(message),
        };
    }
    if !status.success() {
        let detail = if diagnostics.trim().is_empty() {
            output.trim().to_string()
        } else {
            diagnostics.trim().to_string()
        };
        let detail = detail.chars().take(1_500).collect::<String>();
        let message = t(
            language,
            "harness.failed",
            &[("harness", harness.label()), ("error", &detail)],
        );
        emit("error", &message);
        return HarnessRun {
            ok: false,
            output,
            error: Some(message),
        };
    }

    emit(
        "success",
        &t(
            language,
            "harness.finished",
            &[("harness", harness.label())],
        ),
    );
    HarnessRun {
        ok: true,
        output,
        error: None,
    }
}

/// Publish one [`HarnessTick`], rate limited unless `force` is set.
///
/// Does nothing when there is no observer, so an uninstrumented run pays
/// neither the clock read nor the `git status` probe.
fn notify_tick(
    observe: Option<&dyn Fn(&HarnessTick)>,
    started: Instant,
    workspace: &Path,
    lines: &AtomicUsize,
    last: &mut Option<Instant>,
    force: bool,
) {
    let Some(observe) = observe else {
        return;
    };
    let now = Instant::now();
    if !force {
        if let Some(previous) = *last {
            if now.duration_since(previous) < TICK_INTERVAL {
                return;
            }
        }
    }
    *last = Some(now);
    observe(&HarnessTick {
        elapsed: now.duration_since(started),
        lines: lines.load(Ordering::Relaxed),
        changed_files: changed_files(workspace),
    });
}

/// Files the harness touched, read from `git status --porcelain` in the
/// workspace. Kept after the run so results survive the process exiting.
pub fn changed_files(workspace: &Path) -> Vec<String> {
    let output = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .current_dir(workspace)
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut files = Vec::new();
    for line in text.lines() {
        let path = line.get(3..).unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        // Renames are reported as `old -> new`.
        let path = path.rsplit(" -> ").next().unwrap_or(path);
        let path = path.trim_matches('"').to_string();
        if !files.contains(&path) {
            files.push(path);
        }
    }
    files.sort();
    files.dedup();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, Harness};
    use crate::models::Role;

    fn config_with_model(harness: Harness, role: Role, model: &str) -> AppConfig {
        let mut config = AppConfig {
            harness,
            ..AppConfig::default()
        };
        config.agent_models.set(role, model);
        config
    }

    /// `["--model", value]` must appear as two consecutive, single arguments.
    fn assert_model_flag(args: &[String], model: &str) {
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--model" && pair[1] == model),
            "missing --model {model} in {args:?}"
        );
    }

    #[test]
    fn custom_command_prompt_is_shell_quoted() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn claude_planning_is_read_only_and_execution_may_write() {
        let config = AppConfig {
            harness: Harness::Claude,
            ..AppConfig::default()
        };
        let (_, plan) =
            command_for(&config, "plan", HarnessMode::Plan, Role::Orchestrator).unwrap();
        assert!(plan.contains(&"--allowedTools".to_string()));
        assert!(!plan.contains(&"--dangerously-skip-permissions".to_string()));

        let (_, execute) =
            command_for(&config, "go", HarnessMode::Execute, Role::Implementer).unwrap();
        assert!(execute.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!execute.contains(&"--allowedTools".to_string()));
    }

    #[test]
    fn observed_ticks_publish_the_lines_and_files_of_the_running_harness() {
        let dir = std::env::temp_dir().join(format!("cascade-tick-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // No commit is needed: `git status --porcelain` already reports the
        // untracked files of a fresh repository.
        let init = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&dir)
            .status();
        assert!(
            init.map(|status| status.success()).unwrap_or(false),
            "git is required to test changed_files"
        );
        let config = AppConfig {
            harness: Harness::Custom,
            // Writes first, then keeps running: the file must show up in a
            // tick emitted while the process is still alive.
            harness_command: "printf 'x' > touched.txt; sleep 0.9; echo 'SUMMARY: tick'".into(),
            dry_run: false,
            shell_timeout: 5,
            ..AppConfig::default()
        };
        let ticks = Mutex::new(Vec::new());
        let run = run_prompt_observed(
            &config,
            &dir,
            "ignored",
            HarnessMode::Execute,
            Role::Implementer,
            crate::i18n::Language::En,
            &|_, _| {},
            Some(&|tick: &HarnessTick| {
                ticks.lock().expect("tick sink poisoned").push(tick.clone())
            }),
        );
        assert!(run.ok, "harness failed: {:?}", run.error);
        let ticks = ticks.into_inner().expect("tick sink poisoned");
        assert!(
            ticks.len() >= 3,
            "expected live ticks during the run, got {}",
            ticks.len()
        );
        assert!(
            ticks
                .windows(2)
                .all(|pair| pair[0].elapsed <= pair[1].elapsed),
            "elapsed time must never go backwards"
        );
        for tick in &ticks {
            assert!(
                tick.changed_files
                    .iter()
                    .all(|path| !path.trim().is_empty()),
                "blank path in {:?}",
                tick.changed_files
            );
            let mut sorted = tick.changed_files.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted, tick.changed_files, "unsorted or duplicated list");
        }
        let with_file = ticks
            .iter()
            .filter(|tick| tick.changed_files.contains(&"touched.txt".to_string()))
            .count();
        assert!(
            with_file >= 2,
            "the file must be visible before the process ends"
        );
        let last = ticks.last().unwrap();
        assert_eq!(last.changed_files, vec!["touched.txt".to_string()]);
        assert!(
            last.lines >= 1,
            "the final tick must count the output lines"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_native_cli_receives_the_phase_model() {
        // A value with a space must stay a single argument: the flag is passed
        // through `Command::args`, never through a shell.
        let cases = [
            (Harness::Claude, "sonnet 4.5"),
            (Harness::Hermes, "anthropic/claude-sonnet-4.6"),
            (Harness::Pi, "pi-model"),
            (Harness::Opencode, "anthropic/claude-sonnet-5-5"),
        ];
        for (harness, model) in cases {
            let config = config_with_model(harness, Role::Implementer, model);
            let (program, args) = command_for(
                &config,
                "do the work",
                HarnessMode::Execute,
                Role::Implementer,
            )
            .unwrap();
            assert_model_flag(&args, model);
            assert!(
                args.contains(&"do the work".to_string()),
                "{program}: prompt lost in {args:?}"
            );
        }

        // `opencode run` takes the prompt positionally: the flag comes first.
        let config = config_with_model(Harness::Opencode, Role::Implementer, "m");
        let (_, args) = command_for(
            &config,
            "do the work",
            HarnessMode::Execute,
            Role::Implementer,
        )
        .unwrap();
        let flag = args.iter().position(|arg| arg == "--model").unwrap();
        let prompt = args.iter().position(|arg| arg == "do the work").unwrap();
        assert!(flag < prompt, "{args:?}");
    }

    #[test]
    fn a_model_is_only_read_from_the_role_phase() {
        let mut config = config_with_model(Harness::Claude, Role::Implementer, "sonnet");
        config.agent_models.set(Role::Reviewer, "haiku");

        let (_, implementer) =
            command_for(&config, "p", HarnessMode::Execute, Role::Implementer).unwrap();
        assert_model_flag(&implementer, "sonnet");

        let (_, reviewer) =
            command_for(&config, "p", HarnessMode::Execute, Role::Reviewer).unwrap();
        assert_model_flag(&reviewer, "haiku");
    }

    #[test]
    fn plan_mode_forwards_the_planning_model() {
        let config = config_with_model(Harness::Claude, Role::Orchestrator, "opus");
        let (_, args) = command_for(&config, "p", HarnessMode::Plan, Role::Orchestrator).unwrap();
        assert_model_flag(&args, "opus");
        // The model flag is appended last, after the read-only allow-list.
        assert_eq!(args[args.len() - 2..], ["--model", "opus"]);
    }

    #[test]
    fn without_a_model_the_command_line_is_unchanged() {
        let prompt = "as is";
        let expected: [(Harness, HarnessMode, Role, Vec<&str>); 5] = [
            (
                Harness::Claude,
                HarnessMode::Execute,
                Role::Implementer,
                vec![
                    "-p",
                    prompt,
                    "--output-format",
                    "text",
                    "--dangerously-skip-permissions",
                ],
            ),
            (
                Harness::Claude,
                HarnessMode::Plan,
                Role::Orchestrator,
                vec![
                    "-p",
                    prompt,
                    "--output-format",
                    "text",
                    "--allowedTools",
                    "Read,Glob,Grep",
                ],
            ),
            (
                Harness::Hermes,
                HarnessMode::Execute,
                Role::Implementer,
                vec!["-z", prompt, "--yolo"],
            ),
            (
                Harness::Pi,
                HarnessMode::Execute,
                Role::Implementer,
                vec!["-p", prompt, "--mode", "text", "--no-session"],
            ),
            (
                Harness::Opencode,
                HarnessMode::Execute,
                Role::Implementer,
                vec!["run", prompt],
            ),
        ];
        for (harness, mode, role, expected) in expected {
            let config = AppConfig {
                harness,
                ..AppConfig::default()
            };
            let (_, args) = command_for(&config, prompt, mode, role).unwrap();
            assert_eq!(args, expected, "{harness:?}");
            assert!(!args.contains(&"--model".to_string()));
        }

        // Whitespace-only entries are "use the harness default", not a model.
        let blank = config_with_model(Harness::Claude, Role::Implementer, "   ");
        let (_, args) =
            command_for(&blank, prompt, HarnessMode::Execute, Role::Implementer).unwrap();
        assert!(!args.contains(&"--model".to_string()), "{args:?}");
    }

    #[test]
    fn custom_command_quotes_the_model_for_the_shell() {
        let mut config = AppConfig {
            harness: Harness::Custom,
            harness_command: "agent --model {model} -p {prompt}".into(),
            ..AppConfig::default()
        };
        config.agent_models.set(Role::Implementer, "it's");

        let (program, args) =
            command_for(&config, "hello", HarnessMode::Execute, Role::Implementer).unwrap();
        assert_eq!(program, "sh");
        assert_eq!(args[0], "-c");
        assert_eq!(args[1], "agent --model 'it'\\''s' -p 'hello'");
    }

    #[test]
    fn custom_command_requires_a_model_when_the_template_uses_one() {
        let config = AppConfig {
            harness: Harness::Custom,
            harness_command: "agent {model} {prompt}".into(),
            ..AppConfig::default()
        };
        assert_eq!(
            command_for(&config, "hello", HarnessMode::Execute, Role::Implementer),
            Err(CommandError::ModelRequired)
        );

        // The error reaches the console with the translated phase name and no
        // command is launched.
        let dir = std::env::temp_dir().join(format!("cascade-harness-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let emitted = std::cell::RefCell::new(Vec::new());
        let run = run_prompt(
            &config,
            &dir,
            "hello",
            HarnessMode::Execute,
            Role::Implementer,
            crate::i18n::Language::En,
            &|level, message| {
                emitted
                    .borrow_mut()
                    .push((level.to_string(), message.to_string()))
            },
        );
        assert!(!run.ok);
        let error = run.error.unwrap_or_default();
        assert!(error.contains("Implementation"), "{error}");
        assert!(error.contains("{model}"), "{error}");
        let emitted = emitted.into_inner();
        assert_eq!(emitted.len(), 1, "{emitted:?}");
        assert_eq!(emitted[0].0, "error");
        assert_eq!(emitted[0].1, error);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failing_git_probe_yields_an_empty_file_list() {
        let dir = std::env::temp_dir().join(format!("cascade-nogit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(changed_files(&dir).is_empty());
        assert!(changed_files(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn custom_command_without_the_placeholder_ignores_the_model() {
        let mut config = AppConfig {
            harness: Harness::Custom,
            harness_command: "agent {prompt}".into(),
            ..AppConfig::default()
        };
        config.agent_models.set(Role::Implementer, "sonnet");

        let (_, args) =
            command_for(&config, "go", HarnessMode::Execute, Role::Implementer).unwrap();
        assert_eq!(args, vec!["-c".to_string(), "agent 'go'".to_string()]);
        assert_eq!(
            model_in_use(&config, Harness::Custom, Role::Implementer),
            None
        );
    }

    #[test]
    fn an_empty_custom_command_is_reported_without_running() {
        let config = AppConfig {
            harness: Harness::Custom,
            harness_command: "   ".into(),
            ..AppConfig::default()
        };
        assert_eq!(
            command_for(&config, "go", HarnessMode::Execute, Role::Implementer),
            Err(CommandError::EmptyCustomCommand)
        );
    }

    #[test]
    fn a_custom_harness_runs_and_returns_its_output() {
        let dir = std::env::temp_dir().join(format!("cascade-harness-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = AppConfig {
            harness: Harness::Custom,
            harness_command: "echo SUMMARY: custom-ok".into(),
            dry_run: false,
            shell_timeout: 5,
            ..AppConfig::default()
        };
        let run = run_prompt(
            &config,
            &dir,
            "ignored",
            HarnessMode::Execute,
            Role::Implementer,
            crate::i18n::Language::En,
            &|_, _| {},
        );
        assert!(run.ok, "harness failed: {:?}", run.error);
        assert!(run.output.contains("custom-ok"), "{}", run.output);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_run_line_names_the_forwarded_model() {
        let dir = std::env::temp_dir().join(format!("cascade-harness-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = AppConfig {
            harness: Harness::Custom,
            harness_command: "echo {model}".into(),
            dry_run: false,
            shell_timeout: 5,
            ..AppConfig::default()
        };
        config.agent_models.set(Role::Implementer, "sonnet");

        let emitted = std::cell::RefCell::new(Vec::new());
        let run = run_prompt(
            &config,
            &dir,
            "ignored",
            HarnessMode::Execute,
            Role::Implementer,
            crate::i18n::Language::En,
            &|level, message| {
                emitted
                    .borrow_mut()
                    .push((level.to_string(), message.to_string()))
            },
        );
        assert!(run.ok, "harness failed: {:?}", run.error);
        let emitted = emitted.into_inner();
        let step = emitted
            .iter()
            .find(|(level, _)| level == "step")
            .map(|(_, message)| message.clone())
            .unwrap_or_default();
        assert!(step.contains("model sonnet"), "{step}");
        assert!(step.contains("Harness"), "{step}");
        // A custom template without `{model}` must not advertise one.
        config.harness_command = "echo {prompt}".into();
        assert_eq!(
            model_in_use(&config, Harness::Custom, Role::Implementer),
            None
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
