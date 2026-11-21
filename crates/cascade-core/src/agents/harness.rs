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

/// Program and arguments for one non-interactive run.
///
/// Custom commands are expanded with `{prompt}` and executed through `sh -c`,
/// so a user can chain flags or wrap an agent in a script.
fn command_for(
    config: &AppConfig,
    prompt: &str,
    mode: HarnessMode,
) -> Option<(String, Vec<String>)> {
    match selected(config)? {
        Harness::Auto => None,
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
            Some(("claude".to_string(), args))
        }
        Harness::Hermes => {
            let mut args = vec!["-z".to_string(), prompt.to_string()];
            if mode == HarnessMode::Execute {
                args.push("--yolo".to_string());
            }
            Some(("hermes".to_string(), args))
        }
        Harness::Pi => Some((
            "pi".to_string(),
            vec![
                "-p".to_string(),
                prompt.to_string(),
                "--mode".to_string(),
                "text".to_string(),
                "--no-session".to_string(),
            ],
        )),
        Harness::Opencode => Some((
            "opencode".to_string(),
            vec!["run".to_string(), prompt.to_string()],
        )),
        Harness::Custom => {
            let template = config.harness_command.trim();
            if template.is_empty() {
                return None;
            }
            let command = template.replace("{prompt}", &shell_quote(prompt));
            Some(("sh".to_string(), vec!["-c".to_string(), command]))
        }
    }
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
    language: Language,
    emit: &dyn Fn(&str, &str),
) -> HarnessRun {
    run_prompt_observed(config, workspace, prompt, mode, language, emit, None)
}

/// Same run, with live progress published to `observe`.
///
/// `observe` is called at most every [`TICK_INTERVAL`] while `try_wait` polls
/// the child, plus once before the function returns — so the caller always
/// gets a last tick carrying [`changed_files`] of the finished run. The tick
/// is produced on this thread, between two `try_wait` calls: the pipes keep
/// being drained by their own readers, so a slow observer cannot deadlock the
/// child on a full pipe buffer.
pub fn run_prompt_observed(
    config: &AppConfig,
    workspace: &Path,
    prompt: &str,
    mode: HarnessMode,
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
    let Some((program, args)) = command_for(config, prompt, mode) else {
        let message = if harness == Harness::Custom {
            t(language, "harness.no_command", &[])
        } else {
            t(
                language,
                "harness.not_found",
                &[("harness", harness.label())],
            )
        };
        emit("error", &message);
        return HarnessRun {
            ok: false,
            output: String::new(),
            error: Some(message),
        };
    };

    emit(
        "step",
        &t(
            language,
            "harness.running",
            &[("harness", harness.label()), ("program", &program)],
        ),
    );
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
        let (_, plan) = command_for(&config, "plan", HarnessMode::Plan).unwrap();
        assert!(plan.contains(&"--allowedTools".to_string()));
        assert!(!plan.contains(&"--dangerously-skip-permissions".to_string()));

        let (_, execute) = command_for(&config, "go", HarnessMode::Execute).unwrap();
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
    fn a_failing_git_probe_yields_an_empty_file_list() {
        let dir = std::env::temp_dir().join(format!("cascade-nogit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(changed_files(&dir).is_empty());
        assert!(changed_files(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(dir);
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
            crate::i18n::Language::En,
            &|_, _| {},
        );
        assert!(run.ok, "harness failed: {:?}", run.error);
        assert!(run.output.contains("custom-ok"), "{}", run.output);
        let _ = std::fs::remove_dir_all(dir);
    }
}
