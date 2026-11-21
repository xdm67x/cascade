//! Real-model agents: OpenAI-compatible chat completions with tool calling
//! (OpenRouter, OpenAI, Ollama, custom base URL) and the Anthropic Messages API.
//!
//! Blocking HTTP on purpose: agents run on worker threads, never on the UI
//! thread, and blocking code keeps the orchestrator simple.

use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{AppConfig, Provider};
use crate::i18n::{t, Language};
use crate::models::Role;

use super::loop_watch::{step_signature, LoopWatcher};
use super::tools::{tool_schemas, AgentContext, WorkspaceTools};
use super::{
    extract_summary, initial_prompt, strip_fence, system_prompt, tool_names, AgentResult, Emit,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(240);
const MAX_TOOL_OUTPUT: usize = 6000;
/// Absolute safety net when the step limit is disabled (`max_steps == 0`).
const HARD_STEP_CAP: u32 = 500;

/// Effective step cap: the configured one, with `0` meaning "no limit" — the
/// hard cap and the loop guard then decide when to stop.
fn step_cap(config: &AppConfig) -> u32 {
    if config.max_steps == 0 {
        HARD_STEP_CAP
    } else {
        config.max_steps.min(HARD_STEP_CAP)
    }
}

/// Step banner: with a limit the total is shown, unlimited runs only show the
/// current step number (showing `/ 0` would be nonsense).
fn emit_step(language: Language, config: &AppConfig, step: u32, emit: Emit<'_>) {
    if config.max_steps > 0 {
        emit(
            "step",
            &t(
                language,
                "agent.step",
                &[
                    ("step", &step.to_string()),
                    ("total", &config.max_steps.to_string()),
                ],
            ),
        );
    } else {
        emit(
            "step",
            &t(language, "agent.step_open", &[("step", &step.to_string())]),
        );
    }
}

fn limit_result(
    language: Language,
    cap: u32,
    last_text: String,
    changed_files: Vec<String>,
    emit: Emit<'_>,
) -> AgentResult {
    emit(
        "warn",
        &t(language, "agent.limit", &[("count", &cap.to_string())]),
    );
    AgentResult {
        success: false,
        summary: last_text,
        changed_files,
        error: Some(t(language, "agent.limit_error", &[])),
    }
}

/// Same failure path as a step limit: partial work is kept visible and the
/// orchestrator moves the ticket to Review.
fn loop_result(
    language: Language,
    last_text: String,
    changed_files: Vec<String>,
    emit: Emit<'_>,
) -> AgentResult {
    emit("warn", &t(language, "agent.loop_detected", &[]));
    AgentResult {
        success: false,
        summary: last_text,
        changed_files,
        error: Some(t(language, "agent.loop_error", &[])),
    }
}

pub fn run_with_llm(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
) -> AgentResult {
    let language = context.language;
    let model = config.qualified_model();
    emit(
        "thinking",
        &t(language, "agent.connect", &[("model", &model)]),
    );
    match config.provider {
        Provider::Anthropic => anthropic_loop(role, config, context, emit),
        _ => openai_loop(role, config, context, emit),
    }
}

/// Model id sent to the provider's own API (no litellm-style prefix).
fn request_model(config: &AppConfig) -> String {
    let model = config.model.trim();
    let model = if model.is_empty() {
        config.provider.default_model()
    } else {
        model
    };
    let prefixes = ["openrouter/", "openai/", "anthropic/"];
    for prefix in prefixes {
        if let Some(rest) = model.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    model.to_string()
}

fn post_json(url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value, String> {
    let mut request = ureq::post(url).timeout(REQUEST_TIMEOUT);
    for (name, value) in headers {
        request = request.set(name, value);
    }
    match request.send_json(body.clone()) {
        Ok(response) => response
            .into_json::<Value>()
            .map_err(|error| format!("invalid JSON response: {error}")),
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            Err(format!("HTTP {code}: {}", truncate(&body, 600)))
        }
        Err(error) => Err(error.to_string()),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
}

// --------------------------------------------------------------------------- //
// OpenAI-compatible providers
// --------------------------------------------------------------------------- //

fn openai_loop(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
) -> AgentResult {
    let language = context.language;
    let base = config.resolved_api_base();
    if base.is_empty() {
        return AgentResult::failed("no API base configured for this provider");
    }
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let schemas = tool_schemas(tool_names(role));
    let mut messages: Vec<Value> = vec![
        json!({
            "role": "system",
            "content": format!(
                "{}\n\n{}",
                system_prompt(role),
                t(language, "agent.output_language", &[("language", language.name())])
            )
        }),
        json!({"role": "user", "content": initial_prompt(role, context)}),
    ];
    let mut tools = WorkspaceTools::new(&context.workspace, config.shell_timeout, language);
    let mut last_text = String::new();
    let cap = step_cap(config);
    let mut watcher = LoopWatcher::new();
    let mut step = 0u32;

    loop {
        step += 1;
        if step > cap {
            return limit_result(language, cap, last_text, tools.changed_files, emit);
        }
        emit_step(language, config, step, emit);
        let mut body = json!({
            "model": request_model(config),
            "messages": messages,
            "temperature": config.temperature,
        });
        if schemas
            .as_array()
            .map(|tools| !tools.is_empty())
            .unwrap_or(false)
        {
            body["tools"] = schemas.clone();
            body["tool_choice"] = json!("auto");
        }
        let mut headers: Vec<(&str, &str)> = vec![("Content-Type", "application/json")];
        let key = config.api_key.trim();
        let auth = format!("Bearer {key}");
        if !key.is_empty() {
            headers.push(("Authorization", auth.as_str()));
        }
        let response = match post_json(&url, &headers, &body) {
            Ok(response) => response,
            Err(error) => {
                emit("error", &error);
                return AgentResult::failed(error);
            }
        };
        if let Some(usage) = response.get("usage") {
            emit(
                "info",
                &t(
                    language,
                    "agent.tokens",
                    &[
                        (
                            "input",
                            &usage
                                .get("prompt_tokens")
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "?".into()),
                        ),
                        (
                            "output",
                            &usage
                                .get("completion_tokens")
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "?".into()),
                        ),
                    ],
                ),
            );
        }
        let message = response
            .pointer("/choices/0/message")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let content = message
            .get("content")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let tool_calls: Vec<Value> = message
            .get("tool_calls")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        if !content.is_empty() {
            last_text = content.clone();
            emit("thinking", &truncate(&content, 1800));
        }
        if tool_calls.is_empty() {
            emit("success", &t(language, "agent.final", &[]));
            return finish(role, content);
        }
        // The assistant message below consumes `content`; the loop guard still
        // needs it to describe the step.
        let step_content = content.clone();
        messages.push(json!({
            "role": "assistant",
            "content": content,
            "tool_calls": tool_calls,
        }));
        let mut step_calls: Vec<(String, String)> = Vec::new();
        let mut step_outputs: Vec<String> = Vec::new();
        for call in tool_calls {
            let name = call
                .pointer("/function/name")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            let arguments = call
                .pointer("/function/arguments")
                .and_then(|value| value.as_str())
                .unwrap_or("{}")
                .to_string();
            let id = call
                .get("id")
                .and_then(|value| value.as_str())
                .unwrap_or("call")
                .to_string();
            step_calls.push((name.clone(), arguments.clone()));
            emit("tool", &format!("→ {name}({})", truncate(&arguments, 260)));
            let parsed: Value = serde_json::from_str(&arguments).unwrap_or_else(|_| json!({}));
            let outcome = tools.dispatch(&name, &parsed);
            emit(
                if outcome.ok { "tool" } else { "error" },
                &truncate(&outcome.output, 900),
            );
            step_outputs.push(outcome.output.clone());
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "name": name,
                "content": truncate(&outcome.output, MAX_TOOL_OUTPUT),
            }));
        }
        let signature = step_signature(&step_content, &step_calls, &step_outputs);
        if watcher.observe(&signature) {
            return loop_result(language, last_text, tools.changed_files, emit);
        }
    }
}

// --------------------------------------------------------------------------- //
// Anthropic Messages API
// --------------------------------------------------------------------------- //

fn anthropic_loop(
    role: Role,
    config: &AppConfig,
    context: &AgentContext,
    emit: Emit<'_>,
) -> AgentResult {
    let language = context.language;
    let base = config.resolved_api_base();
    let url = format!("{}/messages", base.trim_end_matches('/'));
    let api_key = config.api_key.trim().to_string();
    if api_key.is_empty() {
        return AgentResult::failed(t(language, "log.no_credentials", &[]));
    }
    let schemas = tool_schemas(tool_names(role));
    let anthropic_tools: Vec<Value> = schemas
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.pointer("/function/name").cloned().unwrap_or(Value::Null),
                        "description": tool.pointer("/function/description").cloned().unwrap_or(Value::Null),
                        "input_schema": tool.pointer("/function/parameters").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let system = format!(
        "{}\n\n{}",
        system_prompt(role),
        t(
            language,
            "agent.output_language",
            &[("language", language.name())]
        )
    );
    let mut messages: Vec<Value> = vec![json!({
        "role": "user",
        "content": initial_prompt(role, context),
    })];
    let mut tools = WorkspaceTools::new(&context.workspace, config.shell_timeout, language);
    let mut last_text = String::new();
    let cap = step_cap(config);
    let mut watcher = LoopWatcher::new();
    let mut step = 0u32;

    loop {
        step += 1;
        if step > cap {
            return limit_result(language, cap, last_text, tools.changed_files, emit);
        }
        emit_step(language, config, step, emit);
        let mut body = json!({
            "model": request_model(config),
            "max_tokens": 4096,
            "temperature": config.temperature,
            "system": system,
            "messages": messages,
        });
        if !anthropic_tools.is_empty() {
            body["tools"] = Value::Array(anthropic_tools.clone());
        }
        let headers = [
            ("Content-Type", "application/json"),
            ("x-api-key", api_key.as_str()),
            ("anthropic-version", "2023-06-01"),
        ];
        let response = match post_json(&url, &headers, &body) {
            Ok(response) => response,
            Err(error) => {
                emit("error", &error);
                return AgentResult::failed(error);
            }
        };
        let blocks = response
            .get("content")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        let mut text = String::new();
        let mut tool_uses: Vec<(String, String, Value)> = Vec::new();
        for block in &blocks {
            match block.get("type").and_then(|value| value.as_str()) {
                Some("text") => {
                    if let Some(value) = block.get("text").and_then(|value| value.as_str()) {
                        text.push_str(value);
                    }
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(|value| value.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string();
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    tool_uses.push((id, name, input));
                }
                _ => {}
            }
        }
        let text = text.trim().to_string();
        if !text.is_empty() {
            last_text = text.clone();
            emit("thinking", &truncate(&text, 1800));
        }
        if tool_uses.is_empty() {
            emit("success", &t(language, "agent.final", &[]));
            return finish(role, text);
        }
        messages.push(json!({"role": "assistant", "content": blocks}));
        let mut results: Vec<Value> = Vec::new();
        let mut step_calls: Vec<(String, String)> = Vec::new();
        let mut step_outputs: Vec<String> = Vec::new();
        for (id, name, input) in tool_uses {
            let arguments = input.to_string();
            step_calls.push((name.clone(), arguments.clone()));
            emit("tool", &format!("→ {name}({})", truncate(&arguments, 260)));
            let outcome = tools.dispatch(&name, &input);
            emit(
                if outcome.ok { "tool" } else { "error" },
                &truncate(&outcome.output, 900),
            );
            step_outputs.push(outcome.output.clone());
            results.push(json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": truncate(&outcome.output, MAX_TOOL_OUTPUT),
                "is_error": !outcome.ok,
            }));
        }
        messages.push(json!({"role": "user", "content": results}));
        let signature = step_signature(&text, &step_calls, &step_outputs);
        if watcher.observe(&signature) {
            return loop_result(language, last_text, tools.changed_files, emit);
        }
    }
}

fn finish(role: Role, content: String) -> AgentResult {
    let summary = match role {
        Role::Spec => strip_fence(&content),
        _ => extract_summary(&content),
    };
    AgentResult {
        success: true,
        summary,
        changed_files: Vec::new(),
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_prefix_is_stripped_for_direct_calls() {
        let mut config = AppConfig {
            provider: Provider::Openrouter,
            model: "openrouter/anthropic/claude-sonnet-4.5".into(),
            ..AppConfig::default()
        };
        assert_eq!(request_model(&config), "anthropic/claude-sonnet-4.5");
        config.model = "gpt-5.1".into();
        config.provider = Provider::Openai;
        assert_eq!(request_model(&config), "gpt-5.1");
    }

    #[test]
    fn zero_means_unlimited_up_to_the_hard_cap() {
        let mut config = AppConfig {
            max_steps: 0,
            ..AppConfig::default()
        };
        assert_eq!(step_cap(&config), HARD_STEP_CAP);
        config.max_steps = 14;
        assert_eq!(step_cap(&config), 14);
        config.max_steps = 10_000;
        assert_eq!(step_cap(&config), HARD_STEP_CAP);
    }

    #[test]
    fn reviewer_summary_keeps_the_verdict_marker() {
        let result = finish(
            Role::Reviewer,
            "I reviewed the diff.\nSUMMARY:\nCHANGES REQUESTED\n- missing edge-case test"
                .to_string(),
        );
        assert!(result.success);
        assert!(result.summary.contains("CHANGES REQUESTED"));
        let approved = finish(Role::Reviewer, "SUMMARY:\nAPPROVED\n- fine".to_string());
        assert!(approved.summary.contains("APPROVED"));
    }
}
