//! Feature planner: the orchestrator agent turns one feature brief into a
//! small, dependency-linked set of backlog tickets.
//!
//! The planner is what the user triggers with **Nouvelle tâche**. It returns
//! plain data (no database access): the orchestrator persists the tickets and
//! their dependencies. A harness (Claude Code, Hermes, Pi, OpenCode, custom)
//! answers with JSON; without one, a deterministic dry-run decomposition keeps
//! the flow usable offline and testable.

use std::path::Path;

use serde_json::Value;

use crate::config::AppConfig;
use crate::i18n::{t, Language};
use crate::models::Role;

use super::harness;
use super::tools::AgentContext;
use super::{detect_stack, strip_fence, target_files, Emit};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlannedTicket {
    pub title: String,
    pub intent: String,
    pub spec: String,
    /// Indices (into the plan's ticket list) of earlier tickets this one
    /// depends on. Always strictly smaller than the ticket's own index, so the
    /// plan cannot contain a cycle.
    pub depends_on: Vec<usize>,
    /// Files the ticket expects to touch, used to detect two tickets that
    /// would step on each other.
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PlanOutcome {
    pub tickets: Vec<PlannedTicket>,
    /// Raw harness answer, kept for the console when parsing fails.
    pub raw: String,
    pub error: Option<String>,
}

/// Decompose `intent` into tickets. Never panics: failures are reported in
/// `error` with an empty ticket list.
pub fn plan(
    config: &AppConfig,
    workspace: &Path,
    feature_title: &str,
    intent: &str,
    language: Language,
    emit: Emit<'_>,
) -> PlanOutcome {
    if config.effective_dry_run() {
        return PlanOutcome {
            tickets: dry_plan(workspace, feature_title, intent, language),
            raw: String::new(),
            error: None,
        };
    }
    let prompt = prompt(feature_title, intent, language);
    let run = harness::run_prompt(
        config,
        workspace,
        &prompt,
        harness::HarnessMode::Plan,
        Role::Orchestrator,
        language,
        emit,
    );
    if !run.ok {
        return PlanOutcome {
            tickets: Vec::new(),
            raw: run.output,
            error: run
                .error
                .or_else(|| Some(t(language, "plan.harness_failed", &[]))),
        };
    }
    match parse_plan(&run.output, language) {
        Ok(tickets) => {
            for (left, right, file) in overlapping_files(&tickets) {
                emit(
                    "warn",
                    &t(
                        language,
                        "plan.overlap",
                        &[
                            ("left", &tickets[left].title),
                            ("right", &tickets[right].title),
                            ("file", &file),
                        ],
                    ),
                );
            }
            PlanOutcome {
                tickets,
                raw: run.output,
                error: None,
            }
        }
        Err(error) => {
            emit("warn", &error);
            PlanOutcome {
                tickets: Vec::new(),
                raw: run.output,
                error: Some(error),
            }
        }
    }
}

/// Strict JSON contract handed to the harness.
fn prompt(feature_title: &str, intent: &str, language: Language) -> String {
    format!(
        "You are Cascade's **Orchestrator** agent.\n\
Decompose one feature brief into the smallest useful set of independent Kanban tickets.\n\n\
Rules:\n\
- Between 2 and 8 tickets. Each ticket must be independently implementable.\n\
- Separate by responsibility (design, implementation, tests, docs...) so that two \
tickets never have to edit the same file. State the target files in each spec.\n\
- `depends_on` lists the 0-based indices of *earlier* tickets only, so the plan is \
always acyclic. Use it whenever a ticket needs another one's output.\n\
- Write every `spec` in {language}, in Markdown, with these sections: context, plan, \
target files, acceptance criteria. Be concrete: signatures, edge cases, tests.\n\
- Never invent files that do not exist unless the ticket creates them.\n\n\
Answer with a single JSON object and nothing else (no prose, no code fence):\n\
{{\"tickets\":[{{\"title\":\"...\",\"intent\":\"...\",\"spec\":\"...\",\"depends_on\":[],\"files\":[\"src/x.rs\"]}}]}}\n\n\
Feature title: {feature_title}\n\
Feature brief:\n{intent}\n",
        language = language.name(),
    )
}

/// Extract the plan from a harness answer.
pub fn parse_plan(raw: &str, language: Language) -> Result<Vec<PlannedTicket>, String> {
    let cleaned = strip_fence(raw);
    let start = cleaned.find('{').or_else(|| cleaned.find('['));
    let end = cleaned.rfind('}').or_else(|| cleaned.rfind(']'));
    let (Some(start), Some(end)) = (start, end) else {
        return Err(t(language, "plan.no_json", &[]));
    };
    if end <= start {
        return Err(t(language, "plan.no_json", &[]));
    }
    let slice = &cleaned[start..=end];
    let value: Value = serde_json::from_str(slice).map_err(|error| {
        t(
            language,
            "plan.invalid_json",
            &[("error", &error.to_string())],
        )
    })?;
    let items = match value {
        Value::Array(items) => items,
        Value::Object(object) => object
            .get("tickets")
            .or_else(|| object.get("plan"))
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| t(language, "plan.missing_tickets", &[]))?,
        _ => return Err(t(language, "plan.missing_tickets", &[])),
    };
    let mut tickets: Vec<PlannedTicket> = Vec::new();
    // Original index -> position in `tickets` (invalid entries are skipped
    // without shifting the dependencies of their neighbours).
    let mut remap: Vec<Option<usize>> = Vec::new();
    for (origin, item) in items.into_iter().take(12).enumerate() {
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if title.is_empty() {
            remap.push(None);
            continue;
        }
        let intent = item
            .get("intent")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let spec = item
            .get("spec")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let files = item
            .get("files")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut depends_on: Vec<usize> = Vec::new();
        if let Some(values) = item.get("depends_on").and_then(Value::as_array) {
            for parent in values.iter().filter_map(Value::as_u64).map(|v| v as usize) {
                if parent >= origin {
                    continue;
                }
                if let Some(Some(mapped)) = remap.get(parent) {
                    if !depends_on.contains(mapped) {
                        depends_on.push(*mapped);
                    }
                }
            }
        }
        let spec = if spec.is_empty() {
            format!("# {title}\n\n{intent}\n")
        } else {
            spec
        };
        remap.push(Some(tickets.len()));
        tickets.push(PlannedTicket {
            title,
            intent,
            spec,
            depends_on,
            files,
        });
    }
    if tickets.is_empty() {
        return Err(t(language, "plan.empty", &[]));
    }
    Ok(tickets)
}

/// Pairs of tickets whose target files intersect, with the shared file.
///
/// The planner prompt asks for a clean ownership split; this check surfaces a
/// model that ignored it instead of letting two worktrees rewrite the same
/// file and conflict at merge time.
pub fn overlapping_files(tickets: &[PlannedTicket]) -> Vec<(usize, usize, String)> {
    let mut overlaps = Vec::new();
    for (left, first) in tickets.iter().enumerate() {
        for (right, second) in tickets.iter().enumerate().skip(left + 1) {
            for file in &first.files {
                if second.files.contains(file) {
                    overlaps.push((left, right, file.clone()));
                }
            }
        }
    }
    overlaps
}

/// Deterministic offline decomposition, also used by the tests.
///
/// Three tickets with a clear ownership split: the design doc cannot overlap
/// the source files, and the tests are written only after the implementation.
pub fn dry_plan(
    workspace: &Path,
    feature_title: &str,
    intent: &str,
    language: Language,
) -> Vec<PlannedTicket> {
    let title = if feature_title.trim().is_empty() {
        t(language, "plan.untitled_feature", &[])
    } else {
        feature_title.trim().to_string()
    };
    let brief = if intent.trim().is_empty() {
        title.clone()
    } else {
        intent.trim().to_string()
    };
    let context = AgentContext {
        ticket_id: 0,
        ticket_code: "PLAN".into(),
        title: title.clone(),
        intent: brief.clone(),
        spec: String::new(),
        workspace: workspace.to_path_buf(),
        agent_role: "orchestrator".into(),
        parents: Vec::new(),
        changed_files: Vec::new(),
        diff: String::new(),
        pr_url: String::new(),
        review_notes: String::new(),
        language,
    };
    let stack = detect_stack(workspace, language);
    let targets = target_files(&context, workspace);
    let (tests, sources): (Vec<_>, Vec<_>) =
        targets.iter().partition(|(path, _, _)| is_test_path(path));
    let design_path = format!("docs/architecture/{}.md", slug(&title));
    let design_targets = vec![(
        design_path.clone(),
        "create".to_string(),
        t(language, "plan.target_design", &[]),
    )];
    let test_targets = if tests.is_empty() {
        vec![(
            format!("tests/{}.rs", slug(&title)),
            "create".to_string(),
            t(language, "plan.target_tests", &[]),
        )]
    } else {
        tests
            .iter()
            .map(|(path, action, detail)| (path.clone(), action.clone(), detail.clone()))
            .collect()
    };
    let source_targets: Vec<(String, String, String)> = sources
        .iter()
        .map(|(path, action, detail)| (path.clone(), action.clone(), detail.clone()))
        .collect();

    let design = PlannedTicket {
        title: t(language, "plan.design_title", &[("title", &title)]),
        intent: t(language, "plan.design_intent", &[("title", &title)]),
        spec: compose_spec(
            language,
            &t(language, "plan.design_title", &[("title", &title)]),
            &brief,
            &stack,
            &design_targets,
            &[
                t(language, "plan.design_acceptance_1", &[]),
                t(language, "plan.design_acceptance_2", &[]),
            ],
        ),
        depends_on: Vec::new(),
        files: design_targets
            .iter()
            .map(|(path, _, _)| path.clone())
            .collect(),
    };
    let implementation = PlannedTicket {
        title: t(language, "plan.impl_title", &[("title", &title)]),
        intent: t(language, "plan.impl_intent", &[("title", &title)]),
        spec: compose_spec(
            language,
            &t(language, "plan.impl_title", &[("title", &title)]),
            &brief,
            &stack,
            &source_targets,
            &[
                t(language, "plan.impl_acceptance_1", &[]),
                t(language, "plan.impl_acceptance_2", &[]),
                t(language, "plan.impl_acceptance_3", &[]),
            ],
        ),
        depends_on: vec![0],
        files: source_targets
            .iter()
            .map(|(path, _, _)| path.clone())
            .collect(),
    };
    let tests_ticket = PlannedTicket {
        title: t(language, "plan.tests_title", &[("title", &title)]),
        intent: t(language, "plan.tests_intent", &[("title", &title)]),
        spec: compose_spec(
            language,
            &t(language, "plan.tests_title", &[("title", &title)]),
            &brief,
            &stack,
            &test_targets,
            &[
                t(language, "plan.tests_acceptance_1", &[]),
                t(language, "plan.tests_acceptance_2", &[]),
            ],
        ),
        depends_on: vec![1],
        files: test_targets
            .iter()
            .map(|(path, _, _)| path.clone())
            .collect(),
    };
    vec![design, implementation, tests_ticket]
}

fn compose_spec(
    language: Language,
    title: &str,
    brief: &str,
    stack: &str,
    targets: &[(String, String, String)],
    acceptance: &[String],
) -> String {
    let table = targets
        .iter()
        .map(|(path, action, detail)| {
            format!(
                "| `{path}` | {} | {detail} |",
                t(language, &format!("spec.action_{action}"), &[])
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let criteria = acceptance
        .iter()
        .map(|item| format!("- [ ] {item}"))
        .collect::<Vec<_>>()
        .join("\n");
    let footer = t(
        language,
        "plan.footer",
        &[("date", &chrono::Local::now().date_naive().to_string())],
    );
    format!(
        "# {title}\n\n## {context}\n- {intent_label}: {brief}\n- {stack_label}: {stack}\n\n\
## {plan}\n1. {step_1}\n2. {step_2}\n3. {step_3}\n\n\
## {targets}\n| {file} | {action} | {detail} |\n| --- | --- | --- |\n{table}\n\n\
## {acceptance}\n{criteria}\n\n---\n\n{footer}\n",
        context = t(language, "spec.context", &[]),
        intent_label = t(language, "spec.intent", &[]),
        stack_label = t(language, "spec.stack", &[]),
        plan = t(language, "spec.plan", &[]),
        step_1 = t(language, "plan.step_1", &[]),
        step_2 = t(language, "plan.step_2", &[]),
        step_3 = t(language, "plan.step_3", &[]),
        targets = t(language, "spec.targets", &[]),
        file = t(language, "spec.table_file", &[]),
        action = t(language, "spec.table_action", &[]),
        detail = t(language, "spec.table_detail", &[]),
        acceptance = t(language, "spec.acceptance", &[]),
    )
}

fn is_test_path(path: &str) -> bool {
    path.starts_with("tests/")
        || path.contains("/tests/")
        || path.contains("test_")
        || path.contains(".test.")
        || path.contains("_test.")
}

fn slug(text: &str) -> String {
    let slug: String = text
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').replace("--", "-");
    let slug: String = slug.chars().take(40).collect();
    if slug.is_empty() {
        "feature".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_fenced_json_plan_and_drops_forward_dependencies() {
        let raw = "```json\n{\"tickets\":[\
            {\"title\":\"Design\",\"intent\":\"a\",\"spec\":\"# D\",\"depends_on\":[]},\
            {\"title\":\"Code\",\"intent\":\"b\",\"spec\":\"# C\",\"depends_on\":[0,1]}]}\n```";
        let tickets = parse_plan(raw, Language::En).unwrap();
        assert_eq!(tickets.len(), 2);
        assert_eq!(tickets[1].depends_on, vec![0], "forward index is refused");
    }

    #[test]
    fn rejects_an_answer_without_json() {
        assert!(parse_plan("I would split this in three.", Language::En).is_err());
        assert!(parse_plan("{\"tickets\":[]}", Language::En).is_err());
    }

    #[test]
    fn skipped_tickets_do_not_shift_dependencies() {
        let raw = "{\"tickets\":[\
            {\"title\":\"\",\"intent\":\"invalid\"},\
            {\"title\":\"B\",\"depends_on\":[0]},\
            {\"title\":\"C\",\"depends_on\":[1]}]}";
        let tickets = parse_plan(raw, Language::En).unwrap();
        assert_eq!(tickets.len(), 2);
        assert!(
            tickets[0].depends_on.is_empty(),
            "B lost its invalid parent"
        );
        assert_eq!(tickets[1].depends_on, vec![0], "C still depends on B");
    }

    #[test]
    fn overlapping_target_files_are_reported() {
        let raw = "{\"tickets\":[\
            {\"title\":\"A\",\"files\":[\"src/x.rs\"]},\
            {\"title\":\"B\",\"files\":[\"src/x.rs\",\"src/y.rs\"]}]}";
        let tickets = parse_plan(raw, Language::En).unwrap();
        assert_eq!(
            overlapping_files(&tickets),
            vec![(0, 1, "src/x.rs".to_string())]
        );
    }

    #[test]
    fn dry_plan_is_ordered_and_dependency_linked() {
        let workspace = std::env::temp_dir().join(format!("cascade-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();
        let tickets = dry_plan(
            &workspace,
            "Ajouter un cache",
            "Cache Redis avec TTL",
            Language::Fr,
        );
        assert_eq!(tickets.len(), 3);
        assert!(tickets[0].depends_on.is_empty());
        assert_eq!(tickets[1].depends_on, vec![0]);
        assert_eq!(tickets[2].depends_on, vec![1]);
        // Every ticket has a real spec and target files.
        for ticket in &tickets {
            assert!(ticket.spec.contains("## "));
            assert!(ticket.spec.contains('|'));
            assert!(!ticket.title.is_empty());
        }
        assert!(tickets[0].spec.contains("docs/architecture/"));
        std::fs::remove_dir_all(workspace).ok();
    }
}
