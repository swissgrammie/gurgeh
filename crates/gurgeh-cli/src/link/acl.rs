//! Anti-corruption layer between Infinitary's task record and gurgeh's feed
//! language (`gurgeh/feed/1`): only what the layer projects can leave, so a new
//! field on Infinitary's side never reaches the team by accident.

use std::sync::OnceLock;

use gurgeh_feed::canonical::sha256_prefixed;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::clean::Cleaner;

const TEXT_MAX: usize = 2000;

fn board_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "constant pattern, compiled once")]
        Regex::new(
            r"https://(?:linear\.app/[A-Za-z0-9_-]+/issue/[A-Za-z][A-Za-z0-9]*-[0-9]+|trello\.com/c/[A-Za-z0-9]{8})",
        )
        .expect("board item pattern is valid")
    })
}

/// The first Linear issue or Trello card link in `text`, cut to its identifying part.
pub fn board_item(text: &str) -> Option<String> {
    board_pattern().find(text).map(|m| m.as_str().to_owned())
}

#[derive(Debug, Default, Deserialize)]
pub struct Detail {
    #[serde(default)]
    pub key: String,
    #[serde(default, rename = "projectId")]
    pub project_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub repo: Option<Repo>,
    #[serde(default)]
    pub cards: Vec<Card>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub plan: Option<Plan>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Repo {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Card {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub ending: Option<String>,
    #[serde(default)]
    pub at: Option<serde_json::Number>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Event {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: Option<serde_json::Number>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub items: Vec<PlanItem>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PlanItem {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub state: String,
}

/// A logbook entry body with the id that keeps it from being published twice.
#[derive(Debug, PartialEq)]
pub struct LogItem {
    pub id: String,
    pub body: Value,
}

#[derive(Debug, Default, PartialEq)]
pub struct Projection {
    pub bulletin: Option<Value>,
    pub logbook: Vec<LogItem>,
    pub board_item: Option<String>,
    pub goal_withheld: bool,
    pub bulletin_only: bool,
    /// Entries refused by the licence list, by what they were; the text is never kept.
    pub refused: Vec<String>,
}

fn clip(text: &str) -> String {
    text.chars().take(TEXT_MAX).collect()
}

fn sha(text: &str) -> String {
    sha256_prefixed(text.as_bytes())
        .chars()
        .skip("sha256:".len())
        .take(16)
        .collect()
}

fn log_kind(event_kind: &str) -> Option<&'static str> {
    match event_kind {
        "report" => Some("report"),
        "ci" => Some("check"),
        "decided" | "answered" | "card_resolved" => Some("choice"),
        _ => None,
    }
}

struct Scrubber<'a> {
    cleaner: &'a Cleaner,
    refused: Vec<String>,
}

impl Scrubber<'_> {
    fn text(&mut self, label: &str, text: &str) -> Option<String> {
        match self.cleaner.clean(text) {
            Ok(clean) => Some(clip(&clean)),
            Err(refusal) => {
                self.refused
                    .push(format!("{label}: {}", refusal.kinds.join(", ")));
                None
            }
        }
    }
}

pub fn project(detail: &Detail, who: &str, cleaner: &Cleaner) -> Projection {
    let board_item = detail.goal.as_deref().and_then(board_item);
    let goal = detail.goal.as_deref().unwrap_or_default();
    let goal_withheld = cleaner.names_customer(goal);
    let bulletin_only = detail
        .repo
        .as_ref()
        .is_some_and(|repo| cleaner.is_customer_repo(&repo.name));
    let mut scrub = Scrubber {
        cleaner,
        refused: Vec::new(),
    };

    let title = scrub.text("title", &detail.title);
    let shown_goal = if goal_withheld {
        None
    } else {
        scrub.text("goal", goal)
    };
    let bulletin = match (title, detail.status.is_empty()) {
        (Some(title), false) => Some(json!({
            "who": who,
            "task": detail.key,
            "title": title,
            "goal": shown_goal,
            "goal_withheld": goal_withheld,
            "state": detail.status,
            "board_item": board_item,
        })),
        _ => None,
    };

    let mut logbook = Vec::new();
    if !bulletin_only {
        let mut push = |scrub: &mut Scrubber<'_>,
                        id: String,
                        kind: &str,
                        text: &str,
                        at: Option<&serde_json::Number>| {
            if let Some(text) = scrub.text(kind, text) {
                logbook.push(LogItem {
                    id,
                    body: json!({
                        "who": who, "task": detail.key, "board_item": board_item,
                        "kind": kind, "text": text, "at": at.and_then(serde_json::Number::as_i64),
                    }),
                });
            }
        };
        if let Some(plan) = detail.plan.as_ref().filter(|p| !p.items.is_empty()) {
            let text = plan
                .items
                .iter()
                .map(|i| format!("[{}] {}", i.state, i.label))
                .collect::<Vec<_>>()
                .join("\n");
            push(
                &mut scrub,
                format!("plan:{}", sha(&text)),
                "plan",
                &text,
                None,
            );
        }
        for card in &detail.cards {
            let text = match &card.ending {
                Some(ending) if card.state == "closed" => {
                    format!("{} - answered: {ending}", card.title)
                }
                _ => card.title.clone(),
            };
            push(
                &mut scrub,
                format!("card:{}:{}", card.id, card.state),
                "card",
                &text,
                card.at.as_ref(),
            );
        }
        for event in &detail.events {
            if let Some(kind) = log_kind(&event.kind) {
                push(
                    &mut scrub,
                    format!("event:{}", event.id),
                    kind,
                    &event.text,
                    event.at.as_ref(),
                );
            }
        }
    }
    Projection {
        bulletin,
        logbook,
        board_item,
        goal_withheld,
        bulletin_only,
        refused: scrub.refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaner() -> Cleaner {
        Cleaner::from_json(
            r#"{"computers":["Studio Mac"],"accounts":[],"signIns":[],"customers":["Acme Mutual"],"customerRepos":["acme-claims"],"licenceFileNames":[],"licenceKeyPatterns":[]}"#,
        )
        .unwrap()
    }

    fn detail(json: Value) -> Detail {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn finds_linear_and_trello_items_and_ignores_other_links() {
        assert_eq!(
            board_item("see https://linear.app/demo/issue/EXA-42/some-slug now").as_deref(),
            Some("https://linear.app/demo/issue/EXA-42")
        );
        assert_eq!(
            board_item("card (https://trello.com/c/AbCd1234/12-title).").as_deref(),
            Some("https://trello.com/c/AbCd1234")
        );
        assert_eq!(board_item("https://example.com/issue/EXA-42"), None);
        assert_eq!(board_item("no link"), None);
    }

    #[test]
    fn projects_a_bulletin_and_logbook_with_the_board_item() {
        let d = detail(json!({
            "key": "EXA-7", "projectId": "p1", "title": "Add export", "status": "active",
            "goal": "Build it. Board: https://linear.app/e/issue/EXA-9",
            "plan": {"items": [{"label": "Write code", "state": "current"}]},
            "cards": [{"id": "c1", "title": "Pick carrier", "state": "closed", "ending": "syncthing"}],
            "events": [{"id": 5, "at": 1, "kind": "report", "text": "Built it"},
                       {"id": 6, "at": 2, "kind": "steered", "text": "ignore me"},
                       {"id": 7, "at": 3, "kind": "ci", "text": "checks passed"}],
        }));
        let p = project(&d, "ana", &cleaner());
        let bulletin = p.bulletin.unwrap();
        assert_eq!(bulletin["board_item"], "https://linear.app/e/issue/EXA-9");
        assert_eq!(bulletin["who"], "ana");
        let kinds: Vec<_> = p
            .logbook
            .iter()
            .map(|i| i.body["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["plan", "card", "report", "check"]);
        assert_eq!(
            p.logbook[1].body["text"],
            "Pick carrier - answered: syncthing"
        );
        assert!(p
            .logbook
            .iter()
            .all(|i| i.body["board_item"] == "https://linear.app/e/issue/EXA-9"));
    }

    #[test]
    fn a_goal_naming_a_customer_is_withheld_but_the_bulletin_goes() {
        let d = detail(
            json!({"key": "EXA-8", "title": "Fix import", "status": "open",
            "goal": "Fix the Acme Mutual import"}),
        );
        let p = project(&d, "ana", &cleaner());
        let bulletin = p.bulletin.unwrap();
        assert!(p.goal_withheld);
        assert_eq!(bulletin["goal"], Value::Null);
        assert_eq!(bulletin["goal_withheld"], true);
        assert!(!bulletin.to_string().contains("Acme"));
    }

    #[test]
    fn a_customer_repository_sends_the_bulletin_only() {
        let d = detail(json!({"key": "EXA-9", "title": "Fix", "status": "active",
            "repo": {"name": "acme-claims"}, "cards": [{"id": "c", "title": "t", "state": "open"}],
            "events": [{"id": 1, "at": 1, "kind": "report", "text": "r"}]}));
        let p = project(&d, "ana", &cleaner());
        assert!(p.bulletin.is_some());
        assert!(p.bulletin_only);
        assert!(p.logbook.is_empty());
    }

    #[test]
    fn a_held_name_past_the_length_limit_is_still_refused() {
        let long = format!("{} Studio Mac", "x ".repeat(1500));
        let d = detail(json!({"key": "EXA-1", "title": "T", "status": "open",
            "events": [{"id": 1, "at": 1, "kind": "report", "text": long}]}));
        let p = project(&d, "ana", &cleaner());
        assert!(p.logbook.is_empty());
        assert_eq!(p.refused.len(), 1);
    }

    #[test]
    fn a_long_clean_report_is_cut_to_the_limit() {
        let long = "word ".repeat(1000);
        let d = detail(json!({"key": "EXA-1", "title": "T", "status": "open",
            "events": [{"id": 1, "at": 1, "kind": "report", "text": long}]}));
        let p = project(&d, "ana", &cleaner());
        assert_eq!(
            p.logbook[0].body["text"].as_str().unwrap().chars().count(),
            TEXT_MAX
        );
    }

    #[test]
    fn a_refused_entry_is_dropped_and_recorded_without_its_text() {
        let d = detail(
            json!({"key": "EXA-1", "title": "Ran on Studio Mac", "status": "open",
            "events": [{"id": 1, "at": 1, "kind": "report", "text": "done on Studio Mac"}]}),
        );
        let p = project(&d, "ana", &cleaner());
        assert!(p.bulletin.is_none());
        assert!(p.logbook.is_empty());
        assert_eq!(p.refused.len(), 2);
        assert!(p.refused.iter().all(|r| !r.contains("Studio")));
    }
}
