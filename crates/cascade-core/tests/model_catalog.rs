//! `list_models_with` against fake harnesses: tiny `sh` scripts in a unique
//! temporary directory. Nothing touches `PATH` or the environment, and no real
//! agent CLI is started in the default run (so no prompt, no token).
//!
//! The tests share one lock: a script is written then executed, and a
//! concurrent `fork` from another test could inherit the still-open write
//! descriptor and make the `exec` fail with "text file busy".

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cascade_core::agents::model_catalog::list_models_with;
use cascade_core::config::Harness;

static LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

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
            "cascade-model-catalog-{label}-{}-{stamp}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    fn script(&self, body: &str) -> PathBuf {
        let path = self.path.join("fake-harness.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run(harness: Harness, program: &Path, timeout: Duration) -> Result<Vec<String>, String> {
    list_models_with(harness, program.as_os_str(), timeout)
        .map(|models| models.into_iter().map(|model| model.id).collect())
}

#[test]
fn a_valid_claude_answer_is_returned_and_the_process_is_stopped() {
    let _guard = serial();
    let dir = TempDir::new("claude");
    // Hooks first, then the answer; the process stays alive afterwards (as the
    // real CLI does) and must be killed rather than waited for.
    let program = dir.script(
        r#"read request
echo '{"type":"system","subtype":"hook_started"}'
echo '{"type":"control_response","response":{"response":{"models":[{"value":"default"},{"value":"opus","displayName":"Opus"},{"value":"sonnet"}]}}}'
exec sleep 30"#,
    );
    let started = Instant::now();
    let ids = run(Harness::Claude, &program, Duration::from_secs(10)).unwrap();
    assert_eq!(ids, ["opus", "sonnet"]);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "must not wait for EOF"
    );
}

#[test]
fn hermes_gets_both_requests_before_stdin_closes() {
    let _guard = serial();
    let dir = TempDir::new("hermes");
    let program = dir.script(
        r#"read first
read second
echo '{"jsonrpc":"2.0","id":1,"result":{}}'
echo '{"jsonrpc":"2.0","id":2,"result":{"models":{"availableModels":[{"modelId":"p:m1","name":"M1"}]}}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{}}'
exec sleep 30"#,
    );
    let ids = run(Harness::Hermes, &program, Duration::from_secs(10)).unwrap();
    assert_eq!(ids, ["p:m1"]);
}

#[test]
fn pi_and_opencode_are_read_until_the_process_exits() {
    let _guard = serial();
    let dir = TempDir::new("tables");
    let pi = dir.script(
        r#"echo 'provider    model    context  max-out  thinking  images'
echo 'openrouter  ~a/b-latest  1M  128K  yes  yes'"#,
    );
    assert_eq!(
        run(Harness::Pi, &pi, Duration::from_secs(10)).unwrap(),
        ["openrouter/~a/b-latest"]
    );
    let opencode = dir.script("echo 'anthropic/claude'; echo; echo 'openai/gpt'");
    assert_eq!(
        run(Harness::Opencode, &opencode, Duration::from_secs(10)).unwrap(),
        ["anthropic/claude", "openai/gpt"]
    );
}

#[test]
fn large_output_does_not_block_the_reader() {
    let _guard = serial();
    let dir = TempDir::new("large");
    let program = dir.script(
        r#"i=0
while [ $i -lt 20000 ]; do echo "prov/model-$i"; echo "noise $i" >&2; i=$((i+1)); done"#,
    );
    let ids = run(Harness::Opencode, &program, Duration::from_secs(20)).unwrap();
    assert_eq!(ids.len(), 20000);
}

#[test]
fn an_unreadable_answer_is_an_error() {
    let _guard = serial();
    let dir = TempDir::new("garbage");
    let program = dir.script("read request; echo 'this is not json'; echo '<html>'");
    let error = run(Harness::Claude, &program, Duration::from_secs(10)).unwrap_err();
    assert!(error.contains("unreadable"), "{error}");
}

#[test]
fn a_silent_harness_times_out_quickly() {
    let _guard = serial();
    let dir = TempDir::new("silent");
    let program = dir.script("exec sleep 30");
    let started = Instant::now();
    let error = run(Harness::Hermes, &program, Duration::from_millis(300)).unwrap_err();
    assert!(error.contains("no answer"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_missing_binary_is_reported() {
    let error = list_models_with(
        Harness::Claude,
        OsStr::new("/nonexistent/cascade-fake-claude"),
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert!(error.contains("not found"), "{error}");
}

/// Real harnesses, listing only (no prompt). Run on demand with
/// `cargo test -p cascade-core --test model_catalog -- --ignored --nocapture`.
/// Prints a count and three ids, nothing else.
#[test]
#[ignore]
fn live_listing_of_installed_harnesses() {
    for harness in [Harness::Claude, Harness::Hermes, Harness::Pi] {
        let program = harness.binary().unwrap();
        match list_models_with(harness, OsStr::new(program), Duration::from_secs(20)) {
            Ok(models) => {
                let sample: Vec<&str> = models.iter().take(3).map(|m| m.id.as_str()).collect();
                println!("{program}: {} models, e.g. {sample:?}", models.len());
            }
            Err(error) => println!("{program}: {error}"),
        }
    }
}
