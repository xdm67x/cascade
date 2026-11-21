//! Agent loop guard: a model that replays the exact same tool call must stop
//! the run after a handful of requests — not after the 500-step hard cap.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cascade_core::agents::{run_agent, AgentContext};
use cascade_core::config::{AppConfig, Provider};
use cascade_core::i18n::{t, Language};
use cascade_core::models::Role;

/// Minimal OpenAI-compatible stub answering every request with `body`.
struct StubServer {
    base: String,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl StubServer {
    fn start(body: impl Fn(usize) -> String + Send + 'static) -> StubServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let addr: SocketAddr = listener.local_addr().expect("stub address");
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let counter = requests.clone();
        let flag = stop.clone();
        listener
            .set_nonblocking(true)
            .expect("non-blocking listener");
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = read_request(&mut stream);
                        let index = counter.fetch_add(1, Ordering::SeqCst);
                        let _ = write_response(&mut stream, &body(index));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        StubServer {
            base: format!("http://{addr}/v1"),
            requests,
            stop,
        }
    }

    /// Same response for every request.
    fn constant(body: String) -> StubServer {
        StubServer::start(move |_| body.clone())
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..end]).to_lowercase();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buffer.len() >= end + 4 + length {
                return Ok(());
            }
        }
    }
}

fn write_response(stream: &mut TcpStream, body: &str) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

/// One `write_file` tool call, identical on every response.
fn repeated_tool_call_response() -> String {
    serde_json::json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call-1",
                    "type": "function",
                    "function": {
                        "name": "write_file",
                        "arguments": "{\"path\":\"src/generated.rs\",\"content\":\"pub fn generated() {}\\n\"}"
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
    })
    .to_string()
}

fn workspace(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("cascade-loop-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    root
}

fn context(root: &std::path::Path) -> AgentContext {
    AgentContext {
        ticket_id: 1,
        ticket_code: "LOOP-1".into(),
        title: "Generate a module".into(),
        intent: "Write src/generated.rs".into(),
        spec: String::new(),
        workspace: root.to_path_buf(),
        agent_role: "coder".into(),
        parents: Vec::new(),
        changed_files: Vec::new(),
        diff: String::new(),
        pr_url: String::new(),
        review_notes: String::new(),
        language: Language::En,
    }
}

fn config(base: &str, max_steps: u32) -> AppConfig {
    AppConfig {
        provider: Provider::Custom,
        model: "stub-model".into(),
        api_key: "sk-test".into(),
        api_base: base.to_string(),
        max_steps,
        language: Language::En,
        dry_run: false,
        ..AppConfig::default()
    }
}

fn run(
    config: &AppConfig,
    root: &std::path::Path,
) -> (cascade_core::agents::AgentResult, Vec<(String, String)>) {
    let logs: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let emit = |level: &str, message: &str| {
        logs.lock()
            .unwrap()
            .push((level.to_string(), message.to_string()));
    };
    let result = run_agent(Role::Coder, config, &context(root), &emit);
    (result, logs.into_inner().unwrap())
}

#[test]
fn repeating_the_same_tool_call_stops_the_agent() {
    let server = StubServer::constant(repeated_tool_call_response());
    let root = workspace("repeat");
    let (result, logs) = run(&config(&server.base, 0), &root);

    assert!(!result.success, "a looping agent must fail");
    assert_eq!(
        result.error.as_deref(),
        Some(t(Language::En, "agent.loop_error", &[]).as_str())
    );
    assert!(
        result.summary.is_empty(),
        "no model text was produced: {:?}",
        result.summary
    );
    assert_eq!(
        result.changed_files,
        vec!["src/generated.rs".to_string()],
        "partial work must stay visible"
    );
    let requests = server.request_count();
    assert!(
        (2..=5).contains(&requests),
        "loop must be caught after a few requests, got {requests}"
    );
    assert!(
        logs.iter().any(|(level, message)| level == "warn"
            && message == &t(Language::En, "agent.loop_detected", &[])),
        "console must show the loop warning: {logs:?}"
    );
    assert!(
        logs.iter()
            .any(|(level, message)| level == "step" && message == "— Step 1 —"),
        "unlimited runs print the step number without a total: {logs:?}"
    );
    assert!(
        !logs.iter().any(|(_, message)| message.contains("Step 1/0")),
        "an unlimited run must not display a /0 total: {logs:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn explicit_step_limit_still_wins_over_the_loop_guard() {
    let server = StubServer::constant(repeated_tool_call_response());
    let root = workspace("limit");
    let (result, logs) = run(&config(&server.base, 2), &root);

    assert!(!result.success);
    assert_eq!(
        result.error.as_deref(),
        Some(t(Language::En, "agent.limit_error", &[]).as_str())
    );
    assert_eq!(
        server.request_count(),
        2,
        "the configured limit is honoured"
    );
    assert!(
        logs.iter().any(|(level, message)| level == "step"
            && message == &t(Language::En, "agent.step", &[("step", "2"), ("total", "2")],)),
        "a limited run keeps the step/total banner: {logs:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 16 distinct tool calls, then a final text answer: a healthy long run.
fn progressing_response(index: usize) -> String {
    if index >= 16 {
        return serde_json::json!({
            "id": "chatcmpl-test",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "SUMMARY: generated 16 modules" },
                "finish_reason": "stop"
            }]
        })
        .to_string();
    }
    let arguments = serde_json::json!({
        "path": format!("src/gen_{index}.rs"),
        "content": format!("pub const INDEX: usize = {index};\n"),
    })
    .to_string();
    serde_json::json!({
        "id": "chatcmpl-test",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": format!("call-{index}"),
                    "type": "function",
                    "function": { "name": "write_file", "arguments": arguments }
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })
    .to_string()
}

#[test]
fn unlimited_runs_go_past_the_old_fourteen_step_ceiling() {
    let server = StubServer::start(progressing_response);
    let root = workspace("unlimited");
    let (result, logs) = run(&config(&server.base, 0), &root);

    assert!(result.success, "a productive run must finish: {logs:?}");
    assert_eq!(result.summary, "generated 16 modules");
    assert!(
        root.join("src/gen_15.rs").is_file(),
        "the 16th write really happened"
    );
    assert_eq!(
        server.request_count(),
        17,
        "16 tool steps + 1 final answer, well past the old limit of 14"
    );
    assert!(
        logs.iter()
            .any(|(level, message)| level == "step" && message == "— Step 17 —"),
        "the console numbers every step of an unlimited run: {logs:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Anthropic Messages response repeating the same `tool_use` block.
fn repeated_anthropic_response() -> String {
    serde_json::json!({
        "id": "msg_test",
        "type": "message",
        "role": "assistant",
        "content": [{
            "type": "tool_use",
            "id": "toolu_1",
            "name": "write_file",
            "input": { "path": "src/anthropic.rs", "content": "pub fn same() {}\n" }
        }],
        "stop_reason": "tool_use"
    })
    .to_string()
}

#[test]
fn anthropic_loop_detects_the_repeated_tool_use() {
    let server = StubServer::constant(repeated_anthropic_response());
    let root = workspace("anthropic");
    let mut config = config(&server.base, 0);
    config.provider = Provider::Anthropic;
    config.model = "claude-sonnet-4-5".into();
    let (result, logs) = run(&config, &root);

    assert!(!result.success);
    assert_eq!(
        result.error.as_deref(),
        Some(t(Language::En, "agent.loop_error", &[]).as_str())
    );
    assert_eq!(result.changed_files, vec!["src/anthropic.rs".to_string()]);
    assert!(
        (2..=5).contains(&server.request_count()),
        "got {} requests",
        server.request_count()
    );
    assert!(logs.iter().any(|(level, message)| level == "warn"
        && message == &t(Language::En, "agent.loop_detected", &[])));
    let _ = std::fs::remove_dir_all(root);
}
