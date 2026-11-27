//! Translated UI strings (FR/EN), embedded from YAML catalogs.
//!
//! The catalogs live in `locales/en.yml` and `locales/fr.yml` and are baked
//! into the binary with `include_str!`: no file is read at runtime, so the
//! application works from a bare executable. Both files are flat
//! `key: text` maps with `{placeholder}` interpolation.
//!
//! Adding a language means adding a YAML file and one [`Language`] variant.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const EN_YAML: &str = include_str!("../locales/en.yml");
const FR_YAML: &str = include_str!("../locales/fr.yml");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Fr,
    En,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Language::Fr => "fr",
            Language::En => "en",
        }
    }

    /// Native name shown in the language picker.
    pub fn label(self) -> &'static str {
        match self {
            Language::Fr => "Français",
            Language::En => "English",
        }
    }

    /// Full name injected in the LLM prompts.
    pub fn name(self) -> &'static str {
        self.label()
    }

    pub fn all() -> [Language; 2] {
        [Language::Fr, Language::En]
    }
}

fn parse(yaml: &'static str, name: &str) -> HashMap<String, String> {
    serde_yaml_ng::from_str::<HashMap<String, String>>(yaml).unwrap_or_else(|error| {
        panic!("invalid {name} locale catalog: {error}");
    })
}

fn catalog(language: Language) -> &'static HashMap<String, String> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    static FR: OnceLock<HashMap<String, String>> = OnceLock::new();
    match language {
        Language::En => EN.get_or_init(|| parse(EN_YAML, "en")),
        Language::Fr => FR.get_or_init(|| parse(FR_YAML, "fr")),
    }
}

/// Raw catalog lookup without interpolation.
pub fn lookup(language: Language, key: &str) -> Option<&'static str> {
    catalog(language).get(key).map(String::as_str)
}

pub fn has_key(language: Language, key: &str) -> bool {
    catalog(language).contains_key(key)
}

/// Translate `key`, interpolating `{placeholders}` from `params`.
///
/// Unknown keys are returned verbatim, so a missing translation degrades to a
/// readable identifier instead of an empty label.
pub fn t(language: Language, key: &str, params: &[(&str, &str)]) -> String {
    let Some(template) = lookup(language, key) else {
        return key.to_string();
    };
    if params.is_empty() {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let name = &rest[start + 1..start + len];
        out.push_str(&rest[..start]);
        match params.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => out.push_str(value),
            None => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

pub fn status_label(language: Language, status: &str) -> String {
    t(language, &format!("status.{status}"), &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn both_catalogs_are_embedded_and_parse() {
        for language in Language::all() {
            let catalog = catalog(language);
            assert!(
                catalog.len() > 300,
                "{} catalog is suspiciously small",
                language.code()
            );
        }
    }

    #[test]
    fn catalogs_have_the_same_keys() {
        let en: BTreeSet<&String> = catalog(Language::En).keys().collect();
        let fr: BTreeSet<&String> = catalog(Language::Fr).keys().collect();
        assert_eq!(en, fr, "en.yml and fr.yml must define the same keys");
    }

    #[test]
    fn every_status_has_a_label() {
        for status in ["backlog", "architecture", "running", "review", "done"] {
            for language in Language::all() {
                let label = status_label(language, status);
                assert!(!label.starts_with("status."), "missing label for {status}");
            }
        }
    }

    #[test]
    fn every_phase_has_a_label() {
        for role in crate::models::Role::ALL {
            for language in Language::all() {
                let key = role.phase_label_key();
                let label = t(language, key, &[]);
                assert_ne!(
                    label,
                    key,
                    "missing {} translation for {}",
                    language.code(),
                    key
                );
                assert!(!label.trim().is_empty(), "empty label for {key}");
            }
        }
    }

    #[test]
    fn harness_messages_keep_their_placeholders() {
        /// Every `{name}` token of a template, in one set.
        fn placeholders(template: &str) -> BTreeSet<&str> {
            let mut out = BTreeSet::new();
            let mut rest = template;
            while let Some(start) = rest.find('{') {
                let Some(len) = rest[start..].find('}') else {
                    break;
                };
                out.insert(&rest[start + 1..start + len]);
                rest = &rest[start + len + 1..];
            }
            out
        }

        let expected: [(&str, &[&str]); 7] = [
            ("settings.models_unavailable", &["error"]),
            ("settings.models_source", &["harness"]),
            ("models.error_missing", &["program"]),
            ("models.error_spawn", &["program", "error"]),
            ("models.error_timeout", &["seconds"]),
            ("harness.running_model", &["harness", "model", "program"]),
            ("harness.model_required", &["phase", "model"]),
        ];
        for language in Language::all() {
            for (key, wanted) in expected {
                let template = lookup(language, key)
                    .unwrap_or_else(|| panic!("missing {} key {key}", language.code()));
                assert_eq!(
                    placeholders(template),
                    wanted.iter().copied().collect::<BTreeSet<_>>(),
                    "{} placeholders drifted in {key}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn interpolates_named_placeholders() {
        let text = t(Language::Fr, "flow.cycle", &[("path", "1 → 2 → 1")]);
        assert!(text.contains("1 → 2 → 1"));
        let text = t(
            Language::En,
            "header.project_info",
            &[("path", "/tmp"), ("branch", "main"), ("count", "3")],
        );
        assert!(text.contains("/tmp") && text.contains("main") && text.contains('3'));
    }

    #[test]
    fn unknown_key_is_returned_as_is() {
        assert_eq!(t(Language::En, "nope.key", &[]), "nope.key");
    }

    #[test]
    fn placeholders_without_params_are_kept() {
        let text = t(Language::En, "flow.cycle", &[]);
        assert!(text.contains("{path}"));
    }
}
