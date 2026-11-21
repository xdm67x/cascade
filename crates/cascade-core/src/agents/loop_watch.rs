//! Loop detection based on the agent's last messages.
//!
//! An agent without a step limit can only stop itself, so the loop guard has
//! to be semantic: each step is reduced to a signature (model content + tool
//! calls with their arguments + truncated tool outputs) and compared with the
//! recent history. Repeating the exact same step — same call, same answer —
//! means the model is stuck, whatever the step counter says.

use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

/// Number of recent step signatures kept in the sliding window.
pub const WINDOW: usize = 12;
/// Longest alternating cycle considered (A,B,A,B or A,B,C,A,B,C).
pub const MAX_PERIOD: usize = 3;
/// Consecutive identical signatures required to call it a loop.
pub const STREAK_THRESHOLD: usize = 3;
/// Longest text kept per part of a signature.
const SIGNATURE_PART_CHARS: usize = 400;

/// Sliding window of the last step signatures.
pub struct LoopWatcher {
    signatures: VecDeque<u64>,
}

impl LoopWatcher {
    pub fn new() -> LoopWatcher {
        LoopWatcher {
            signatures: VecDeque::with_capacity(WINDOW),
        }
    }

    /// Records one step signature; `true` when a loop is detected.
    pub fn observe(&mut self, signature: &str) -> bool {
        self.signatures.push_back(hash(signature));
        while self.signatures.len() > WINDOW {
            self.signatures.pop_front();
        }
        self.is_streak() || self.is_cycle()
    }

    /// The last [`STREAK_THRESHOLD`] steps are identical (period 1).
    fn is_streak(&self) -> bool {
        if self.signatures.len() < STREAK_THRESHOLD {
            return false;
        }
        let last = self.signatures.back().copied().unwrap_or_default();
        self.signatures
            .iter()
            .rev()
            .take(STREAK_THRESHOLD)
            .all(|value| *value == last)
    }

    /// The last `p` steps repeat the `p` steps before them (period 2..=3).
    fn is_cycle(&self) -> bool {
        let len = self.signatures.len();
        for period in 2..=MAX_PERIOD {
            if len < period * 2 {
                continue;
            }
            // Blocks of the last two periods, walking backwards: index i and
            // i + period must match.
            let repeated = (0..period).all(|offset| {
                let recent = self.signatures[len - 1 - offset];
                let previous = self.signatures[len - 1 - offset - period];
                recent == previous
            });
            if repeated {
                return true;
            }
        }
        false
    }
}

impl Default for LoopWatcher {
    fn default() -> LoopWatcher {
        LoopWatcher::new()
    }
}

/// Signature of one step: model content + every tool call (name + serialized
/// arguments) + every tool output truncated to 400 characters.
pub fn step_signature(content: &str, calls: &[(String, String)], outputs: &[String]) -> String {
    let mut signature = String::with_capacity(128);
    signature.push_str(&normalize(content));
    for (name, arguments) in calls {
        signature.push('\u{1f}');
        signature.push_str(&normalize(name));
        signature.push('\u{1f}');
        signature.push_str(&normalize(arguments));
    }
    for output in outputs {
        signature.push('\u{1e}');
        signature.push_str(&normalize(output));
    }
    signature
}

/// trim, lowercase, collapse whitespace, truncated to 400 characters.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(SIGNATURE_PART_CHARS));
    let mut written = 0usize;
    let mut pending_space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        for lower in character.to_lowercase() {
            if written >= SIGNATURE_PART_CHARS {
                return out;
            }
            out.push(lower);
            written += 1;
        }
    }
    out
}

/// Deterministic within a process (std `DefaultHasher` with fixed keys).
fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: &str) -> (String, String) {
        (name.to_string(), arguments.to_string())
    }

    fn signature(content: &str, calls: &[(String, String)], outputs: &[&str]) -> String {
        let outputs: Vec<String> = outputs.iter().map(|out| out.to_string()).collect();
        step_signature(content, calls, &outputs)
    }

    #[test]
    fn three_identical_steps_are_a_loop() {
        let mut watcher = LoopWatcher::new();
        let step = signature(
            "",
            &[call("read_file", "{\"path\":\"src/main.rs\"}")],
            &["fn main() {}"],
        );
        assert!(!watcher.observe(&step));
        assert!(!watcher.observe(&step));
        assert!(watcher.observe(&step), "streak of 3 must be detected");
    }

    #[test]
    fn alternating_cycle_is_a_loop() {
        let mut watcher = LoopWatcher::new();
        let a = signature("", &[call("list_files", "{\"path\":\".\"}")], &["a"]);
        let b = signature("", &[call("read_file", "{\"path\":\"a\"}")], &["b"]);
        assert!(!watcher.observe(&a));
        assert!(!watcher.observe(&b));
        assert!(!watcher.observe(&a));
        assert!(watcher.observe(&b), "A,B,A,B must be detected");
    }

    #[test]
    fn three_step_cycle_is_a_loop() {
        let mut watcher = LoopWatcher::new();
        let a = signature("", &[call("one", "{}")], &["1"]);
        let b = signature("", &[call("two", "{}")], &["2"]);
        let c = signature("", &[call("three", "{}")], &["3"]);
        for step in [&a, &b, &c, &a, &b] {
            assert!(!watcher.observe(step));
        }
        assert!(watcher.observe(&c), "A,B,C,A,B,C must be detected");
    }

    #[test]
    fn healthy_sequence_is_not_flagged() {
        let mut watcher = LoopWatcher::new();
        let steps = [
            signature(
                "Let me inspect the workspace.",
                &[call("list_files", "{\"path\":\".\",\"depth\":3}")],
                &["Cargo.toml\nsrc/main.rs"],
            ),
            signature(
                "Reading the entry point.",
                &[call("read_file", "{\"path\":\"src/main.rs\"}")],
                &["fn main() { println!(\"hi\") }"],
            ),
            signature(
                "Running the tests.",
                &[call("run_shell_command", "{\"command\":\"cargo test\"}")],
                &["test result: ok. 4 passed"],
            ),
        ];
        for step in &steps {
            assert!(!watcher.observe(step));
        }
        // Same tool on different files is not a loop either.
        let first = signature("", &[call("read_file", "{\"path\":\"a.rs\"}")], &["same"]);
        let second = signature("", &[call("read_file", "{\"path\":\"b.rs\"}")], &["same"]);
        assert!(!watcher.observe(&first));
        assert!(!watcher.observe(&second));
    }

    #[test]
    fn period_four_is_below_the_window_and_not_flagged() {
        let mut watcher = LoopWatcher::new();
        let a = signature("", &[call("one", "{}")], &["1"]);
        let b = signature("", &[call("two", "{}")], &["2"]);
        let c = signature("", &[call("three", "{}")], &["3"]);
        let d = signature("", &[call("four", "{}")], &["4"]);
        let cycle = [&a, &b, &c, &d, &a, &b, &c, &d, &a, &b, &c, &d];
        for step in cycle {
            assert!(!watcher.observe(step));
        }
    }

    #[test]
    fn normalize_lowercases_and_collapses_whitespace() {
        assert_eq!(normalize("  Hello   WORLD\n\tagain "), "hello world again");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn normalize_truncates_long_text() {
        let long = "a".repeat(SIGNATURE_PART_CHARS * 2);
        assert_eq!(normalize(&long).chars().count(), SIGNATURE_PART_CHARS);
    }

    #[test]
    fn signatures_include_arguments_and_outputs() {
        let arguments = signature("", &[call("read_file", "{\"path\":\"a\"}")], &["x"]);
        let other_arguments = signature("", &[call("read_file", "{\"path\":\"b\"}")], &["x"]);
        let other_output = signature("", &[call("read_file", "{\"path\":\"a\"}")], &["y"]);
        assert_ne!(arguments, other_arguments);
        assert_ne!(arguments, other_output);
        assert_ne!(
            arguments,
            signature("note", &[call("read_file", "{\"path\":\"a\"}")], &["x"])
        );
    }
}
