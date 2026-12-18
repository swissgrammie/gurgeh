//! Cleaning before anything leaves the computer: secrets are redacted with
//! `redact_for_egress`; anything the private licence list names is refused,
//! never rewritten, so the text that is published is text a person could read.

use std::path::Path;

use gurgeh_reader::redaction::redact_for_egress;
use regex::Regex;
use serde::Deserialize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const CODE_LINES_DEFAULT: usize = 12;

/// The HED licence list as the team-board runbook keeps it; every list is required.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LicenceList {
    #[serde(default)]
    pub status: Option<String>,
    pub computers: Vec<String>,
    pub accounts: Vec<String>,
    pub sign_ins: Vec<String>,
    pub customers: Vec<String>,
    pub customer_repos: Vec<String>,
    pub licence_file_names: Vec<String>,
    pub licence_key_patterns: Vec<LicencePattern>,
    #[serde(default)]
    pub code_lines_max: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicencePattern {
    #[serde(default)]
    pub kind: Option<String>,
    pub re: String,
}

/// Which kinds of held text an entry contained, never the text itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub kinds: Vec<String>,
}

#[derive(Debug)]
pub struct Cleaner {
    list: LicenceList,
    patterns: Vec<(String, Regex)>,
}

/// Fold what a person can vary without changing the name: case, the apostrophe
/// and dash forms, and runs of whitespace (the runbook's cleaner folds the same).
fn fold(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| match c {
            '\u{2019}' | '\u{2018}' | '\u{02BC}' => '\'',
            '-' | '_' | '\u{2010}'..='\u{2015}' => ' ',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    spaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn contains_any(haystack: &str, held: &[String]) -> bool {
    let text = fold(haystack);
    let compact: String = text.split(' ').collect();
    held.iter().map(|term| fold(term)).any(|term| {
        !term.is_empty()
            && (text.contains(&term)
                || (term.contains(' ') && compact.contains(&term.replace(' ', ""))))
    })
}

fn longest_fenced_block(text: &str) -> usize {
    let mut longest = 0_usize;
    let mut current: Option<usize> = None;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if let Some(length) = current.take() {
                longest = longest.max(length);
            } else {
                current = Some(0);
            }
        } else if let Some(length) = current.as_mut() {
            *length = length.saturating_add(1);
        }
    }
    longest.max(current.unwrap_or(0))
}

impl Cleaner {
    pub fn from_json(json: &str) -> Result<Self> {
        let list: LicenceList = serde_json::from_str(json)?;
        let patterns = list
            .licence_key_patterns
            .iter()
            .map(|p| {
                Ok((
                    p.kind.clone().unwrap_or_else(|| "licence key".to_owned()),
                    Regex::new(&p.re)?,
                ))
            })
            .collect::<std::result::Result<Vec<_>, regex::Error>>()?;
        Ok(Self { list, patterns })
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    pub fn names_customer(&self, text: &str) -> bool {
        contains_any(text, &self.list.customers)
    }

    pub fn is_customer_repo(&self, repo: &str) -> bool {
        self.list
            .customer_repos
            .iter()
            .any(|held| fold(held) == fold(repo))
    }

    /// Refuse if the licence list holds anything in `text`; otherwise redact secrets.
    pub fn clean(&self, text: &str) -> std::result::Result<String, Refusal> {
        let mut kinds = Vec::new();
        for (kind, held) in [
            ("computer name", &self.list.computers),
            ("account name", &self.list.accounts),
            ("sign-in", &self.list.sign_ins),
            ("customer", &self.list.customers),
            ("customer repository", &self.list.customer_repos),
            ("licence file", &self.list.licence_file_names),
        ] {
            if contains_any(text, held) {
                kinds.push(kind.to_owned());
            }
        }
        for (kind, pattern) in &self.patterns {
            if pattern.is_match(text) {
                kinds.push(kind.clone());
            }
        }
        let max = self.list.code_lines_max.unwrap_or(CODE_LINES_DEFAULT);
        if longest_fenced_block(text) > max {
            kinds.push(format!("code block over {max} lines"));
        }
        if kinds.is_empty() {
            Ok(redact_for_egress(text).text)
        } else {
            Err(Refusal { kinds })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{
        "status": "confirmed",
        "computers": ["Studio Mac", "Jo\u2019s Laptop"], "accounts": ["jdoe"], "signIns": ["jdoe-gh"],
        "customers": ["Acme Mutual"], "customerRepos": ["acme-claims"],
        "licenceFileNames": ["heirloom.lic"],
        "licenceKeyPatterns": [{"kind": "licence key", "re": "\\bHLX-[A-Z0-9]{5}(?:-[A-Z0-9]{5}){3}\\b"}],
        "codeLinesMax": 3 }"#;

    fn cleaner() -> Cleaner {
        Cleaner::from_json(LIST).unwrap()
    }

    #[test]
    fn refuses_each_held_kind_without_echoing_the_text() {
        let c = cleaner();
        for (text, kind) in [
            ("ran on Studio Mac", "computer name"),
            ("signed in as JDOE", "account name"),
            ("pushed by jdoe-gh", "sign-in"),
            ("for ACME MUTUAL claims", "customer"),
            ("in repo acme-claims", "customer repository"),
            ("key HLX-ABCDE-12345-FGHIJ-67890", "licence key"),
            ("```\na\nb\nc\nd\n```", "code block over 3 lines"),
            ("copied heirloom.lic over", "licence file"),
            ("on Jo's Laptop", "computer name"),
            ("on studio\nmac", "computer name"),
            ("for acme-mutual", "customer"),
        ] {
            let refusal = c.clean(text).unwrap_err();
            assert!(
                refusal.kinds.contains(&kind.to_owned()),
                "{text}: {refusal:?}"
            );
            assert!(!format!("{refusal:?}").contains("Studio"));
        }
    }

    #[test]
    fn passes_plain_work_text_and_redacts_secrets() {
        let c = cleaner();
        assert_eq!(
            c.clean("Add retry to the importer").unwrap(),
            "Add retry to the importer"
        );
        let cleaned = c
            .clean("token ghp_1234567890abcdefghijklmnopqrstuvwxyzAB used")
            .unwrap();
        assert!(!cleaned.contains("ghp_1234567890"), "{cleaned}");
    }

    #[test]
    fn a_list_missing_a_required_key_or_with_an_unknown_one_is_refused() {
        let all = r#""computers":[],"accounts":[],"signIns":[],"customers":[],"customerRepos":[],"licenceFileNames":[],"licenceKeyPatterns":[]"#;
        assert!(Cleaner::from_json(&format!("{{{all}}}")).is_ok());
        assert!(Cleaner::from_json(r#"{"computers":[]}"#).is_err());
        assert!(Cleaner::from_json(&format!(r#"{{{all},"licencePatterns":[]}}"#)).is_err());
    }

    #[test]
    fn code_blocks_over_twelve_lines_are_refused_when_the_list_sets_no_limit() {
        let all = r#""computers":[],"accounts":[],"signIns":[],"customers":[],"customerRepos":[],"licenceFileNames":[],"licenceKeyPatterns":[]"#;
        let c = Cleaner::from_json(&format!("{{{all}}}")).unwrap();
        let block = format!("```\n{}```", "x\n".repeat(13));
        assert!(c.clean(&block).is_err());
        assert!(c.clean(&format!("```\n{}```", "x\n".repeat(12))).is_ok());
    }

    #[test]
    fn short_code_blocks_pass() {
        assert!(cleaner().clean("```\na\nb\n```").is_ok());
    }

    #[test]
    fn customer_repo_lookup_ignores_case() {
        assert!(cleaner().is_customer_repo("Acme-Claims"));
        assert!(!cleaner().is_customer_repo("gurgeh"));
    }
}
