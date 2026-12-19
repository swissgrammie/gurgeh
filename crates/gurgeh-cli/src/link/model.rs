//! The reader's read model: the verified entries of every kind from the local
//! team index, with the verified roster when one could be read. `team_now` and
//! `entries_for_board_item` answer from its bulletin and logbook entries; the
//! team room folds the rest.

use std::collections::BTreeMap;

use gurgeh_feed::entry::kind;
use gurgeh_storage::index::SqliteIndex;
use serde_json::Value;

use super::acl::board_item;
use crate::room::model::RosterView;
use crate::team::{load_config, TeamCtx};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, PartialEq)]
pub struct TeamEntry {
    pub hash: String,
    pub device: String,
    pub seq: u64,
    pub kind: String,
    pub body: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    entries: Vec<TeamEntry>,
    roster: Option<RosterView>,
}

const GOAL_SHOWN: usize = 200;

fn text<'a>(body: &'a Value, field: &str) -> &'a str {
    body.get(field).and_then(Value::as_str).unwrap_or_default()
}

impl Model {
    pub fn from_entries(entries: Vec<TeamEntry>) -> Self {
        let mut entries = entries;
        entries.sort_by(|a, b| (&a.device, a.seq).cmp(&(&b.device, b.seq)));
        Self {
            entries,
            roster: None,
        }
    }

    /// Read what the last synchronization verified.
    pub fn load(ctx: &TeamCtx, team_id: &str) -> Result<Self> {
        load_config(ctx, team_id)?;
        let rows = SqliteIndex::open(&ctx.layout.index_db_path())?.team_entries(team_id)?;
        Ok(Self::from_entries(
            rows.into_iter()
                .map(|r| TeamEntry {
                    hash: r.entry_hash,
                    device: r.device_id,
                    seq: r.seq,
                    kind: r.kind,
                    body: r.body,
                })
                .collect(),
        ))
    }

    /// Attach the verified roster; the room reads members and quorum from it.
    #[must_use]
    pub fn with_roster(mut self, roster: RosterView) -> Self {
        self.roster = Some(roster);
        self
    }

    pub fn roster(&self) -> Option<&RosterView> {
        self.roster.as_ref()
    }

    pub fn entries(&self) -> &[TeamEntry] {
        &self.entries
    }

    /// A short, stable identity: the reader notifies only when this changes.
    pub fn fingerprint(&self) -> Vec<(String, u64)> {
        self.entries
            .iter()
            .map(|e| (e.device.clone(), e.seq))
            .collect()
    }

    /// The newest bulletin per (device, task), still in flight.
    pub fn team_now(&self) -> String {
        let mut latest: BTreeMap<(&str, &str), &TeamEntry> = BTreeMap::new();
        for entry in self.entries.iter().filter(|e| e.kind == kind::BULLETIN) {
            latest.insert((entry.device.as_str(), text(&entry.body, "task")), entry);
        }
        let lines: Vec<String> = latest
            .values()
            .filter(|e| !matches!(text(&e.body, "state"), "done" | "dropped"))
            .map(|e| {
                let goal: String = text(&e.body, "goal").chars().take(GOAL_SHOWN).collect();
                format!(
                    "{} · {} · {} · board {} · {} · {}",
                    text(&e.body, "who"),
                    text(&e.body, "task"),
                    text(&e.body, "state"),
                    e.body
                        .get("board_item")
                        .and_then(Value::as_str)
                        .unwrap_or("none"),
                    text(&e.body, "title"),
                    if goal.is_empty() {
                        "goal not shared"
                    } else {
                        &goal
                    },
                )
            })
            .collect();
        if lines.is_empty() {
            "No work in flight.".to_owned()
        } else {
            lines.join("\n")
        }
    }

    /// Every entry naming `item`, once each, oldest first per author.
    pub fn entries_for_board_item(&self, item: &str) -> String {
        let wanted = board_item(item).unwrap_or_else(|| item.to_owned());
        let mut seen = std::collections::BTreeSet::new();
        let lines: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.body.get("board_item").and_then(Value::as_str) == Some(wanted.as_str()))
            .filter(|e| {
                let id = e.body.get("item").and_then(Value::as_str);
                id.is_none_or(|id| seen.insert((e.device.clone(), id.to_owned())))
            })
            .map(|e| {
                if e.kind == kind::BULLETIN {
                    format!(
                        "{} · {} · state {} · {}",
                        text(&e.body, "who"),
                        text(&e.body, "task"),
                        text(&e.body, "state"),
                        text(&e.body, "title"),
                    )
                } else {
                    format!(
                        "{} · {} · {} · {}",
                        text(&e.body, "who"),
                        text(&e.body, "task"),
                        text(&e.body, "kind"),
                        text(&e.body, "text"),
                    )
                }
            })
            .collect();
        if lines.is_empty() {
            "No entries for that board item.".to_owned()
        } else {
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(device: &str, seq: u64, kind: &str, body: Value) -> TeamEntry {
        TeamEntry {
            device: device.into(),
            seq,
            kind: kind.into(),
            body,
            hash: String::new(),
        }
    }

    fn bulletin(who: &str, task: &str, state: &str, item: Option<&str>) -> Value {
        json!({"who": who, "task": task, "title": "T", "goal": "G", "state": state, "board_item": item})
    }

    #[test]
    fn team_now_shows_the_latest_bulletin_per_task_and_hides_finished_work() {
        let m = Model::from_entries(vec![
            entry(
                "a",
                0,
                "bulletin",
                bulletin(
                    "ann",
                    "EXA-1",
                    "active",
                    Some("https://linear.app/e/issue/EXA-1"),
                ),
            ),
            entry("a", 1, "bulletin", bulletin("ann", "EXA-1", "done", None)),
            entry("b", 0, "bulletin", bulletin("ben", "EXA-2", "active", None)),
            entry("b", 1, "member", json!({})),
        ]);
        let now = m.team_now();
        assert_eq!(now, "ben · EXA-2 · active · board none · T · G");
    }

    #[test]
    fn entries_for_board_item_matches_a_slugged_url_and_dedupes_by_item() {
        let item = "https://linear.app/e/issue/EXA-9";
        let log = json!({"who": "ann", "task": "EXA-1", "kind": "report", "text": "built", "board_item": item, "item": "event:1"});
        let m = Model::from_entries(vec![
            entry("a", 0, "logbook", log.clone()),
            entry("a", 1, "logbook", log),
            entry(
                "a",
                2,
                "logbook",
                json!({"who": "ann", "task": "EXA-3", "kind": "report", "text": "other", "board_item": "https://linear.app/e/issue/EXA-10", "item": "event:2"}),
            ),
        ]);
        assert_eq!(
            m.entries_for_board_item("https://linear.app/e/issue/EXA-9/slug"),
            "ann · EXA-1 · report · built"
        );
        assert_eq!(
            m.entries_for_board_item("https://linear.app/e/issue/EXA-77"),
            "No entries for that board item."
        );
    }
}
