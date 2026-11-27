//! Model catalog: ask the selected harness which models it offers.
//!
//! The Settings dialog proposes, for each phase, the models the harness
//! itself reports instead of a hard-coded list. No prompt is ever sent: every
//! mechanism below only *lists* models, so it costs no token.
//!
//! | Harness     | Mechanism                                                        | Id forwarded to `--model`   |
//! | ----------- | ---------------------------------------------------------------- | --------------------------- |
//! | Claude Code | `claude -p --input-format stream-json …`, `initialize` request   | `value` (`opus`, `sonnet`…) |
//! | Hermes      | `hermes acp` (JSON-RPC), `initialize` then `session/new`         | `provider:model`            |
//! | Pi          | `pi --list-models` (space separated table)                       | `provider/model`            |
//! | OpenCode    | `opencode models` (one `provider/model` per line)                | `provider/model`            |
//! | Custom/Auto | no list (free text; `Auto` is resolved by the caller)            |                             |
//!
//! [`list_models`] never fails: a missing binary, a timeout, an unreadable or
//! empty answer falls back to [`Harness::model_suggestions`] and the reason is
//! kept in [`ModelCatalog::error`]. Processes are always stopped (stdin closed,
//! kill, wait) and read through reader threads, so a chatty or silent CLI can
//! neither block the caller nor leave a zombie behind.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::Harness;
use crate::i18n::{t, Language};

/// Maximum time granted to a harness to list its models.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(20);

/// One selectable model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    /// Identifier forwarded verbatim to the CLI (`--model <id>`).
    pub id: String,
    /// Human readable name (the id itself when the harness gives none).
    pub label: String,
    pub description: String,
}

impl ModelOption {
    fn bare(id: &str) -> ModelOption {
        ModelOption {
            id: id.to_string(),
            label: id.to_string(),
            description: String::new(),
        }
    }
}

/// Where a catalog comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogSource {
    /// Answered by the harness itself.
    Live,
    /// Static [`Harness::model_suggestions`] (harness unavailable or silent).
    Fallback,
}

/// Models of one harness, with their provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCatalog {
    pub harness: Harness,
    pub models: Vec<ModelOption>,
    pub source: CatalogSource,
    /// Translated reason of the fallback; `None` for a live catalog and for
    /// harnesses that have no list by design (Auto, Custom).
    pub error: Option<String>,
}

/// Why a live listing failed. Translated by [`CatalogError::message`].
#[derive(Debug, PartialEq, Eq)]
enum CatalogError {
    Missing(String),
    Spawn(String, String),
    Timeout,
    Unreadable,
    Empty,
}

impl CatalogError {
    fn message(&self, language: Language) -> String {
        match self {
            CatalogError::Missing(program) => {
                t(language, "models.error_missing", &[("program", program)])
            }
            CatalogError::Spawn(program, error) => t(
                language,
                "models.error_spawn",
                &[("program", program), ("error", error)],
            ),
            CatalogError::Timeout => t(
                language,
                "models.error_timeout",
                &[("seconds", &LIST_TIMEOUT.as_secs().to_string())],
            ),
            CatalogError::Unreadable => t(language, "models.error_unreadable", &[]),
            CatalogError::Empty => t(language, "models.error_empty", &[]),
        }
    }
}

/// Models offered by `harness`, never failing.
///
/// Blocking (up to [`LIST_TIMEOUT`]): call it from a background thread.
/// `Auto` has no list of its own — resolve it with
/// `AppConfig::resolved_harness()` first.
pub fn list_models(harness: Harness, language: Language) -> ModelCatalog {
    let Some(program) = harness.binary() else {
        return fallback(harness, None);
    };
    let result = fetch(harness, OsStr::new(program), LIST_TIMEOUT);
    catalog_from(harness, language, result)
}

/// Test entry point: like [`list_models`] but runs `program` instead of the
/// default binary and reports the error as an English message.
#[doc(hidden)]
pub fn list_models_with(
    harness: Harness,
    program: &OsStr,
    timeout: Duration,
) -> Result<Vec<ModelOption>, String> {
    fetch(harness, program, timeout).map_err(|error| error.message(Language::En))
}

fn catalog_from(
    harness: Harness,
    language: Language,
    result: Result<Vec<ModelOption>, CatalogError>,
) -> ModelCatalog {
    match result {
        Ok(models) if !models.is_empty() => ModelCatalog {
            harness,
            models,
            source: CatalogSource::Live,
            error: None,
        },
        Ok(_) => fallback(harness, Some(CatalogError::Empty.message(language))),
        Err(error) => fallback(harness, Some(error.message(language))),
    }
}

fn fallback(harness: Harness, error: Option<String>) -> ModelCatalog {
    ModelCatalog {
        harness,
        models: harness
            .model_suggestions()
            .iter()
            .map(|id| ModelOption::bare(id))
            .collect(),
        source: CatalogSource::Fallback,
        error,
    }
}

// --------------------------------------------------------------------------- //
// Process handling
// --------------------------------------------------------------------------- //

const CLAUDE_REQUEST: &str = r#"{"type":"control_request","request_id":"cascade-models","request":{"subtype":"initialize"}}"#;
const HERMES_INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}"#;

/// Arguments and stdin lines of the listing command, or `None` when the
/// harness has no list.
fn invocation(harness: Harness) -> Option<(Vec<&'static str>, Vec<String>)> {
    match harness {
        Harness::Claude => Some((
            vec![
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
            ],
            vec![CLAUDE_REQUEST.to_string()],
        )),
        Harness::Hermes => {
            let cwd = std::env::temp_dir().to_string_lossy().to_string();
            let session = serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "session/new",
                "params": { "cwd": cwd, "mcpServers": [] }
            });
            Some((
                vec!["acp"],
                vec![HERMES_INITIALIZE.to_string(), session.to_string()],
            ))
        }
        Harness::Pi => Some((vec!["--list-models"], Vec::new())),
        Harness::Opencode => Some((vec!["models"], Vec::new())),
        Harness::Auto | Harness::Custom => None,
    }
}

/// Parse what was read so far. `None` = the answer is not complete yet
/// (protocol harnesses answer on one line and stay alive, so the reader stops
/// at the first complete answer instead of waiting for EOF).
fn parse_partial(harness: Harness, output: &str) -> Option<Vec<ModelOption>> {
    match harness {
        Harness::Claude => parse_claude_initialize(output),
        Harness::Hermes => parse_hermes_session(output),
        _ => None,
    }
}

fn parse_final(harness: Harness, output: &str) -> Result<Vec<ModelOption>, CatalogError> {
    let parsed = match harness {
        Harness::Claude | Harness::Hermes => parse_partial(harness, output),
        Harness::Pi => Some(parse_pi_table(output)),
        Harness::Opencode => Some(parse_opencode_lines(output)),
        Harness::Auto | Harness::Custom => None,
    };
    match parsed {
        Some(models) if models.is_empty() => Err(CatalogError::Empty),
        Some(models) => Ok(models),
        None if output.trim().is_empty() => Err(CatalogError::Empty),
        None => Err(CatalogError::Unreadable),
    }
}

fn fetch(
    harness: Harness,
    program: &OsStr,
    timeout: Duration,
) -> Result<Vec<ModelOption>, CatalogError> {
    let Some((args, stdin_lines)) = invocation(harness) else {
        return Err(CatalogError::Empty);
    };
    let name = program.to_string_lossy().to_string();
    let mut child = Command::new(program)
        .args(&args)
        // Neutral directory: the user's SessionStart hooks must not see a project.
        .current_dir(std::env::temp_dir())
        .env("CI", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        // Hermes' asyncio refuses a file as stdout: always a pipe.
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CatalogError::Missing(name.clone())
            } else {
                CatalogError::Spawn(name.clone(), error.to_string())
            }
        })?;

    let (sender, receiver) = mpsc::channel::<String>();
    if let Some(stdout) = child.stdout.take() {
        // Owns the only sender: the channel disconnects when stdout closes.
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&raw).trim_end().to_string();
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    if let Some(mut stderr) = child.stderr.take() {
        // Drained and discarded so a verbose CLI never fills the pipe.
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        });
    }

    // Hermes exits when stdin closes before it answered: keep it open.
    let mut stdin = child.stdin.take();
    if let Some(pipe) = stdin.as_mut() {
        for line in &stdin_lines {
            if writeln!(pipe, "{line}").is_err() {
                break;
            }
        }
        let _ = pipe.flush();
    }
    if stdin_lines.is_empty() {
        stdin = None;
    }

    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    let result = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err(CatalogError::Timeout);
        }
        match receiver.recv_timeout(remaining) {
            Ok(line) => {
                output.push_str(&line);
                output.push('\n');
                if let Some(models) = parse_partial(harness, &output) {
                    break if models.is_empty() {
                        Err(CatalogError::Empty)
                    } else {
                        Ok(models)
                    };
                }
            }
            Err(RecvTimeoutError::Timeout) => break Err(CatalogError::Timeout),
            Err(RecvTimeoutError::Disconnected) => break parse_final(harness, &output),
        }
    };

    // Every path ends here: close stdin, kill, reap. The reader threads end by
    // themselves when the pipes close.
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    result
}

// --------------------------------------------------------------------------- //
// Pure parsers
// --------------------------------------------------------------------------- //

fn push_unique(models: &mut Vec<ModelOption>, option: ModelOption) {
    if !option.id.is_empty() && !models.iter().any(|known| known.id == option.id) {
        models.push(option);
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Models of the `control_response` to Claude Code's `initialize` request.
///
/// Hook lines (`{"type":"system",…}`) and any other noise are ignored.
/// `value` is the id for `--model`; the `default` entry is skipped (Cascade
/// already offers "Default model"). `None` while no response was seen. Only
/// `value`, `displayName` and `description` are read: the `account` section
/// of the response is never looked at.
pub fn parse_claude_initialize(output: &str) -> Option<Vec<ModelOption>> {
    for line in output.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if message.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let Some(response) = message.get("response") else {
            continue;
        };
        let inner = response.get("response").unwrap_or(response);
        let Some(entries) = inner.get("models").and_then(Value::as_array) else {
            continue;
        };
        let mut models = Vec::new();
        for entry in entries {
            let id = text(entry, "value");
            if id.is_empty() || id == "default" {
                continue;
            }
            let label = Some(text(entry, "displayName")).filter(|label| !label.is_empty());
            push_unique(
                &mut models,
                ModelOption {
                    label: label.unwrap_or_else(|| id.clone()),
                    description: text(entry, "description"),
                    id,
                },
            );
        }
        return Some(models);
    }
    None
}

/// Models of the `session/new` response (JSON-RPC id 2) of `hermes acp`.
///
/// Notifications (`session/update`) and the answer to `initialize` are
/// ignored. Ids keep Hermes' `provider:model` form. `None` while the answer
/// was not seen.
pub fn parse_hermes_session(output: &str) -> Option<Vec<ModelOption>> {
    for line in output.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if message.get("id").and_then(Value::as_i64) != Some(2) {
            continue;
        }
        let entries = message
            .pointer("/result/models/availableModels")
            .and_then(Value::as_array);
        let mut models = Vec::new();
        for entry in entries.into_iter().flatten() {
            let id = text(entry, "modelId");
            let label = Some(text(entry, "name")).filter(|label| !label.is_empty());
            push_unique(
                &mut models,
                ModelOption {
                    label: label.unwrap_or_else(|| id.clone()),
                    description: text(entry, "description"),
                    id,
                },
            );
        }
        return Some(models);
    }
    None
}

/// `pi --list-models` table: `provider model context max-out thinking images`.
///
/// The header is skipped; the id is `provider/model`, the form `pi --model`
/// accepts without `--provider`.
pub fn parse_pi_table(output: &str) -> Vec<ModelOption> {
    let mut models = Vec::new();
    for line in output.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 2 || (columns[0] == "provider" && columns[1] == "model") {
            continue;
        }
        let mut option = ModelOption::bare(&format!("{}/{}", columns[0], columns[1]));
        if columns.len() >= 4 {
            option.description = format!("context {}, max-out {}", columns[2], columns[3]);
        }
        push_unique(&mut models, option);
    }
    models
}

/// `opencode models`: one `provider/model` per line, blank lines ignored.
pub fn parse_opencode_lines(output: &str) -> Vec<ModelOption> {
    let mut models = Vec::new();
    for line in output.lines() {
        let id = line.trim();
        if id.is_empty() || id.contains(char::is_whitespace) || !id.contains('/') {
            continue;
        }
        push_unique(&mut models, ModelOption::bare(id));
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_response_skips_hooks_default_and_duplicates() {
        let output = concat!(
            "{\"type\":\"system\",\"subtype\":\"hook_started\",\"hook_name\":\"SessionStart\"}\n",
            "not json at all\n",
            "{\"type\":\"system\",\"subtype\":\"hook_response\"}\n",
            "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"cascade-models\",\"response\":{\"models\":[",
            "{\"value\":\"default\",\"displayName\":\"Default\",\"description\":\"Recommended\"},",
            "{\"value\":\"opus\",\"displayName\":\"Opus\",\"description\":\"Most capable\",\"resolvedModel\":\"x\"},",
            "{\"value\":\"sonnet\",\"description\":\"Fast\"},",
            "{\"value\":\"opus\",\"displayName\":\"Opus again\"},",
            "{\"value\":\"claude-fable-5-2[1m]\",\"displayName\":\"Fable 1M\"}",
            "]}}}\n"
        );
        let models = parse_claude_initialize(output).expect("a response");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["opus", "sonnet", "claude-fable-5-2[1m]"]);
        assert_eq!(models[0].label, "Opus");
        assert_eq!(models[0].description, "Most capable");
        assert_eq!(models[1].label, "sonnet", "no display name: the id");
    }

    #[test]
    fn claude_models_may_sit_directly_under_response() {
        let output = r#"{"type":"control_response","response":{"models":[{"value":"haiku"}]}}"#;
        let models = parse_claude_initialize(output).unwrap();
        assert_eq!(models, vec![ModelOption::bare("haiku")]);
    }

    #[test]
    fn claude_without_response_is_none() {
        assert_eq!(parse_claude_initialize(""), None);
        assert_eq!(
            parse_claude_initialize("{\"type\":\"system\"}\ngarbage\n"),
            None
        );
    }

    #[test]
    fn hermes_response_ignores_notifications_and_initialize() {
        let output = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"s\",\"models\":{\"currentModelId\":\"openrouter:anthropic/claude-sonnet-5.5\",\"availableModels\":[",
            "{\"modelId\":\"openrouter:anthropic/claude-sonnet-5.5\",\"name\":\"Sonnet 5.5\",\"description\":\"d\"},",
            "{\"modelId\":\"openrouter:anthropic/claude-sonnet-5.5\",\"name\":\"dup\"},",
            "{\"modelId\":\"anthropic:claude-opus\"}",
            "]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{}}}\n"
        );
        let models = parse_hermes_session(output).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "openrouter:anthropic/claude-sonnet-5.5");
        assert_eq!(models[0].label, "Sonnet 5.5");
        assert_eq!(models[1].label, "anthropic:claude-opus");
    }

    #[test]
    fn hermes_notification_alone_is_not_an_answer() {
        let output = "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{}}\n";
        assert_eq!(parse_hermes_session(output), None);
    }

    #[test]
    fn pi_table_skips_the_header_and_joins_provider_and_model() {
        let output = concat!(
            "provider    model                              context  max-out  thinking  images\n",
            "openrouter  ~anthropic/claude-sonnet-latest    1M       128K     yes       yes\n",
            "openrouter  ~anthropic/claude-sonnet-latest    1M       128K     yes       yes\n",
            "\n",
            "anthropic   claude-opus                        200K     32K      yes       yes\n",
            "lonely\n"
        );
        let models = parse_pi_table(output);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "openrouter/~anthropic/claude-sonnet-latest",
                "anthropic/claude-opus"
            ]
        );
        assert_eq!(models[1].description, "context 200K, max-out 32K");
    }

    #[test]
    fn opencode_lines_ignore_blanks_and_noise() {
        let output = "\nanthropic/claude-sonnet-5-5\n\n  openai/gpt-5  \nwarning: something happened\nanthropic/claude-sonnet-5-5\nnoslash\n";
        let ids: Vec<String> = parse_opencode_lines(output)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["anthropic/claude-sonnet-5-5", "openai/gpt-5"]);
    }

    #[test]
    fn failures_fall_back_to_the_static_suggestions_with_a_reason() {
        let catalog = catalog_from(
            Harness::Claude,
            Language::En,
            Err(CatalogError::Missing("claude".into())),
        );
        assert_eq!(catalog.source, CatalogSource::Fallback);
        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, Harness::Claude.model_suggestions());
        assert!(catalog.error.unwrap().contains("claude"));
    }

    #[test]
    fn an_empty_live_list_is_a_fallback() {
        let catalog = catalog_from(Harness::Pi, Language::Fr, Ok(Vec::new()));
        assert_eq!(catalog.source, CatalogSource::Fallback);
        assert!(catalog.error.is_some());
    }

    #[test]
    fn auto_and_custom_have_no_list_and_no_error() {
        for harness in [Harness::Auto, Harness::Custom] {
            let catalog = list_models(harness, Language::En);
            assert!(catalog.models.is_empty());
            assert_eq!(catalog.error, None);
        }
    }
}
