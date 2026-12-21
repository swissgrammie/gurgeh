//! The room's read model: a pure fold over verified entries (plus what the
//! live link currently holds) into members, presence, the open question,
//! pings, ready state, decisions and parts. Nothing here reads a clock or a
//! file; `now_ms` and the live snapshot come in as arguments.
//!
//! Authorship comes from the signing device, never from a body field: a body
//! naming someone else is ignored.

use std::collections::{BTreeMap, BTreeSet};

use gurgeh_feed::entry::kind;
use gurgeh_feed::member::{Quorum, Role};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::linear::issue_key;
use crate::link::model::TeamEntry;

/// A member counts as live when the live link heard them this recently.
pub const LIVE_WINDOW_MS: i64 = 10_000;
/// A member counts as recent when their last entry is this young.
pub const RECENT_WINDOW_MS: i64 = 600_000;
const PINGS_SHOWN: usize = 30;
const COMMENTS_SHOWN: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub role: Role,
    pub devices: BTreeSet<String>,
}

/// What the live link heard: sealed, never written down.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSnapshot {
    /// device id → last heard, milliseconds
    pub seen: BTreeMap<String, i64>,
    pub pings: Vec<LivePing>,
    /// device id → (what they point at, when)
    pub pointers: BTreeMap<String, (String, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LivePing {
    /// Shared with the folder copy of the same ping, so it is listed once.
    pub id: Option<String>,
    pub device: String,
    pub kind: String,
    pub target: Option<String>,
    pub text: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Coverage {
    pub ready: u32,
    pub voters: u32,
    pub required: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Decision {
    pub scope_root: String,
    pub choice: String,
    pub forced: bool,
    pub decided_by: String,
    pub coverage: Coverage,
}

fn text<'a>(body: &'a Value, field: &str) -> &'a str {
    body.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn at(body: &Value) -> i64 {
    body.get("at").and_then(Value::as_i64).unwrap_or(0)
}

/// The verified roster as the room needs it: who is on the team, in which
/// role, and the quorum the team's policy sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterView {
    pub members: Vec<Member>,
    pub quorum: Quorum,
}

impl RosterView {
    pub fn from_roster(roster: &gurgeh_feed::roster::Roster) -> Self {
        Self {
            members: roster
                .members()
                .map(|(name, state)| Member {
                    name: name.clone(),
                    role: state.role,
                    devices: state.devices.keys().cloned().collect(),
                })
                .collect(),
            quorum: roster.policy.quorum,
        }
    }
}

fn subject_id(body: &Value) -> &str {
    body.get("subject")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn member_of<'a>(members: &'a [Member], device: &str) -> Option<&'a Member> {
    members.iter().find(|m| m.devices.contains(device))
}

#[derive(Debug, Clone, Serialize)]
struct Question {
    scope_root: String,
    text: String,
    options: Vec<String>,
    by: String,
    at: i64,
    ready: Vec<String>,
    coverage: Coverage,
}

fn coverage(ready: usize, voters: usize, quorum: Quorum) -> Coverage {
    let voters = u32::try_from(voters).unwrap_or(u32::MAX);
    Coverage {
        ready: u32::try_from(ready).unwrap_or(u32::MAX),
        voters,
        required: quorum.required(voters),
    }
}

struct Scope {
    question: Question,
    choices: BTreeMap<String, String>,
}

/// Everything one build of the room reads: verified entries in (device, seq)
/// order, who the members are, and which of them vote.
struct Fold<'a> {
    ordered: Vec<&'a TeamEntry>,
    members: &'a [Member],
    quorum: Quorum,
}

impl Fold<'_> {
    fn name_of(&self, device: &str) -> Option<String> {
        member_of(self.members, device).map(|m| m.name.clone())
    }

    fn voters(&self) -> BTreeSet<&str> {
        self.members
            .iter()
            .filter(|m| m.role.votes())
            .map(|m| m.name.as_str())
            .collect()
    }

    fn logbook(&self, room: &'static str) -> impl Iterator<Item = &&TeamEntry> {
        self.ordered
            .iter()
            .filter(move |e| e.kind == kind::LOGBOOK && text(&e.body, "room") == room)
    }

    fn scopes(&self) -> BTreeMap<String, Scope> {
        let voters = self.voters();
        let mut scopes = BTreeMap::new();
        for e in self.logbook("comment") {
            let Some(by) = self.name_of(&e.device) else {
                continue;
            };
            if e.body.get("question").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let options = e
                .body
                .get("options")
                .and_then(Value::as_array)
                .map(|o| {
                    o.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            scopes.insert(
                e.hash.clone(),
                Scope {
                    question: Question {
                        scope_root: e.hash.clone(),
                        text: text(&e.body, "text").to_owned(),
                        options,
                        by,
                        at: at(&e.body),
                        ready: Vec::new(),
                        coverage: coverage(0, voters.len(), self.quorum),
                    },
                    choices: BTreeMap::new(),
                },
            );
        }
        for e in self.ordered.iter().filter(|e| e.kind == kind::REVIEW) {
            let Some(by) = self
                .name_of(&e.device)
                .filter(|n| voters.contains(n.as_str()))
            else {
                continue;
            };
            let Some(scope) = scopes.get_mut(subject_id(&e.body)) else {
                continue;
            };
            if e.body.get("ready").and_then(Value::as_bool) == Some(false) {
                scope.choices.remove(&by);
            } else {
                scope.choices.insert(by, text(&e.body, "choice").to_owned());
            }
        }
        for scope in scopes.values_mut() {
            scope.question.ready = scope.choices.keys().cloned().collect();
            scope.question.coverage = coverage(scope.choices.len(), voters.len(), self.quorum);
        }
        scopes
    }

    /// Forced decisions: only the host may force, and only a question that exists.
    fn forced(&self, scopes: &BTreeMap<String, Scope>) -> BTreeMap<String, &TeamEntry> {
        let hosts: BTreeSet<&str> = self
            .members
            .iter()
            .filter(|m| m.role == Role::Admin)
            .flat_map(|m| m.devices.iter().map(String::as_str))
            .collect();
        let mut forced = BTreeMap::new();
        for e in self.ordered.iter().filter(|e| e.kind == kind::PROMOTE) {
            let root = subject_id(&e.body);
            if e.body.get("forced").and_then(Value::as_bool) == Some(true)
                && hosts.contains(e.device.as_str())
                && scopes.contains_key(root)
            {
                forced.entry(root.to_owned()).or_insert(*e);
            }
        }
        forced
    }

    fn decisions(&self, scopes: &BTreeMap<String, Scope>) -> Vec<Decision> {
        let forced = self.forced(scopes);
        let mut decisions = Vec::new();
        for (root, scope) in scopes {
            let cov = scope.question.coverage.clone();
            if let Some(e) = forced.get(root) {
                decisions.push(Decision {
                    scope_root: root.clone(),
                    choice: text(&e.body, "choice").to_owned(),
                    forced: true,
                    decided_by: self.name_of(&e.device).unwrap_or_default(),
                    coverage: e
                        .body
                        .get("coverage")
                        .and_then(|c| serde_json::from_value(c.clone()).ok())
                        .unwrap_or(cov),
                });
            } else if cov.required > 0 && cov.ready >= cov.required {
                decisions.push(Decision {
                    scope_root: root.clone(),
                    choice: plurality(&scope.choices),
                    forced: false,
                    decided_by: "majority".into(),
                    coverage: cov,
                });
            }
        }
        decisions
    }

    /// Every comment, in time order, newest last; a question is a comment whose
    /// `scope_root` is its own id.
    fn comments(&self) -> Vec<Value> {
        let mut rows: Vec<Value> = self
            .logbook("comment")
            .filter_map(|e| {
                Some(json!({
                    "id": e.hash, "by": self.name_of(&e.device)?, "text": text(&e.body, "text"),
                    "at": at(&e.body),
                    "question": e.body.get("question").and_then(Value::as_bool).unwrap_or(false),
                }))
            })
            .collect();
        rows.sort_by_key(|c| c.get("at").and_then(Value::as_i64).unwrap_or(0));
        let skip = rows.len().saturating_sub(COMMENTS_SHOWN);
        rows.into_iter().skip(skip).collect()
    }

    fn pings(&self, live: &LiveSnapshot) -> Vec<Value> {
        let in_folder: BTreeSet<&str> = self
            .logbook("ping")
            .filter_map(|e| e.body.get("id").and_then(Value::as_str))
            .collect();
        let mut rows: Vec<Value> = self
            .logbook("ping")
            .filter_map(|e| {
                Some(json!({
                    "by": self.name_of(&e.device)?, "kind": text(&e.body, "kind"),
                    "target": e.body.get("target"), "text": text(&e.body, "text"),
                    "at": at(&e.body), "via": "folder"
                }))
            })
            .collect();
        rows.extend(
            live.pings
                .iter()
                .filter(|p| p.id.as_deref().is_none_or(|id| !in_folder.contains(id)))
                .filter_map(|p| {
                    Some(json!({
                        "by": self.name_of(&p.device)?, "kind": p.kind, "target": p.target,
                        "text": p.text, "at": p.at, "via": "live"
                    }))
                }),
        );
        rows.sort_by_key(|p| p.get("at").and_then(Value::as_i64).unwrap_or(0));
        let skip = rows.len().saturating_sub(PINGS_SHOWN);
        rows.into_iter().skip(skip).collect()
    }

    fn parts(&self) -> Vec<Value> {
        let mut holdings: BTreeMap<String, Holding> = BTreeMap::new();
        let mut progress: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for e in &self.ordered {
            let Some(by) = self.name_of(&e.device) else {
                continue;
            };
            if e.kind == kind::INTENT {
                let holding = holdings
                    .entry(issue_key(text(&e.body, "part")))
                    .or_default();
                apply_intent(holding, &e.body, by);
            }
        }
        for e in self.logbook("progress") {
            if let Some(by) = self.name_of(&e.device) {
                progress
                    .entry(issue_key(text(&e.body, "part")))
                    .or_default()
                    .push(json!({"by": by, "text": text(&e.body, "text"), "at": at(&e.body)}));
            }
        }
        holdings
            .iter()
            .map(|(key, holding)| {
                let state = match holding.holders.len() {
                    0 if holding.ever => "given_back",
                    0 => "open",
                    1 => "taken",
                    _ => "contested",
                };
                let who: BTreeSet<&String> = holding.holders.keys().collect();
                json!({"part": holding.part_spelling(), "key": key, "state": state,
                       "holders": who, "scope_root": holding.scope_root(),
                       "taken_at": holding.holders.values().map(|t| t.at).min(),
                       "progress": progress.get(key).cloned().unwrap_or_default()})
            })
            .collect()
    }

    fn presence(&self, live: &LiveSnapshot, now_ms: i64) -> Vec<Value> {
        let mut last_entry: BTreeMap<&str, i64> = BTreeMap::new();
        for e in &self.ordered {
            let slot = last_entry.entry(e.device.as_str()).or_insert(0);
            *slot = (*slot).max(at(&e.body));
        }
        let within = |stamp: Option<&i64>, window: i64| {
            stamp.is_some_and(|t| *t > 0 && now_ms.saturating_sub(*t) <= window)
        };
        self.members
            .iter()
            .map(|m| {
                let live_at = m.devices.iter().filter_map(|d| live.seen.get(d)).max();
                let entry_at = m
                    .devices
                    .iter()
                    .filter_map(|d| last_entry.get(d.as_str()))
                    .max();
                let state = if within(live_at, LIVE_WINDOW_MS) {
                    "live"
                } else if within(entry_at, RECENT_WINDOW_MS) {
                    "recent"
                } else {
                    "away"
                };
                let pointer = m
                    .devices
                    .iter()
                    .filter_map(|d| live.pointers.get(d))
                    .filter(|(_, t)| within(Some(t), LIVE_WINDOW_MS))
                    .max_by_key(|(_, t)| *t)
                    .map(|(what, _)| what.clone());
                json!({"member": m.name, "state": state, "pointing_at": pointer})
            })
            .collect()
    }
}

struct Take {
    part: String,
    scope_root: String,
    at: i64,
}

#[derive(Default)]
struct Holding {
    holders: BTreeMap<String, Take>,
    ever: bool,
    first_spelling: String,
    last_scope_root: String,
}

impl Holding {
    /// A link beats a bare key, and any current holder's link is kept; with no holder the first spelling stands.
    fn part_spelling(&self) -> &str {
        let spellings = || self.holders.values().map(|t| t.part.as_str());
        spellings()
            .find(|p| p.contains("linear.app/"))
            .or_else(|| spellings().next())
            .unwrap_or(&self.first_spelling)
    }

    fn scope_root(&self) -> &str {
        self.holders
            .values()
            .map(|t| t.scope_root.as_str())
            .find(|r| !r.is_empty())
            .unwrap_or(&self.last_scope_root)
    }
}

fn apply_intent(holding: &mut Holding, body: &Value, by: String) {
    let part = text(body, "part");
    let scope_root = subject_id(body);
    if holding.first_spelling.is_empty() {
        part.clone_into(&mut holding.first_spelling);
    }
    match text(body, "action") {
        "take" => {
            scope_root.clone_into(&mut holding.last_scope_root);
            holding.ever = true;
            holding.holders.insert(
                by,
                Take {
                    part: part.to_owned(),
                    scope_root: scope_root.to_owned(),
                    at: at(body),
                },
            );
        }
        "give_back" => {
            holding.holders.remove(&by);
        }
        _ => {}
    }
}

/// The most backed choice; a tie goes to the alphabetically first so every device agrees.
fn plurality(choices: &BTreeMap<String, String>) -> String {
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for choice in choices.values().filter(|c| !c.is_empty()) {
        let count = tally.entry(choice.as_str()).or_default();
        *count = count.saturating_add(1);
    }
    tally
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map(|(c, _)| (*c).to_owned())
        .unwrap_or_default()
}

/// Build the room. Entries must be the verified set, any order.
pub fn room(
    entries: &[TeamEntry],
    roster: &RosterView,
    live: &LiveSnapshot,
    device: Option<&str>,
    now_ms: i64,
) -> Value {
    let mut ordered: Vec<&TeamEntry> = entries.iter().collect();
    ordered.sort_by(|a, b| (&a.device, a.seq).cmp(&(&b.device, b.seq)));
    let fold = Fold {
        ordered,
        members: &roster.members,
        quorum: roster.quorum,
    };
    let scopes = fold.scopes();
    let decisions = fold.decisions(&scopes);
    let decided: BTreeSet<&str> = decisions.iter().map(|d| d.scope_root.as_str()).collect();
    let open = scopes
        .values()
        .filter(|s| !decided.contains(s.question.scope_root.as_str()))
        .map(|s| &s.question)
        .fold(None::<&Question>, |newest, q| match newest {
            Some(n) if n.at > q.at => Some(n),
            _ => Some(q),
        });
    let you = device.and_then(|d| {
        let m = member_of(&roster.members, d)?;
        Some(json!({"name": m.name, "device": d, "role": m.role,
                    "host": m.role == Role::Admin, "votes": m.role.votes()}))
    });
    json!({
        "you": you,
        "members": fold.members.iter().map(|m| json!({
            "name": m.name, "role": m.role, "votes": m.role.votes(),
            "host": m.role == Role::Admin,
        })).collect::<Vec<_>>(),
        "presence": fold.presence(live, now_ms),
        "open_question": open,
        "pings": fold.pings(live),
        "questions": scopes.values().map(|s| &s.question).collect::<Vec<_>>(),
        "comments": fold.comments(),
        "decisions": decisions,
        "parts": fold.parts(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(device: &str, seq: u64, kind: &str, body: Value) -> TeamEntry {
        TeamEntry {
            hash: format!("h-{device}-{seq}"),
            device: device.into(),
            seq,
            kind: kind.into(),
            body,
        }
    }

    fn member(name: &str, device: &str, role: Role) -> Member {
        Member {
            name: name.into(),
            role,
            devices: BTreeSet::from([device.to_owned()]),
        }
    }

    /// ana (host, admin) on device a, ben b and cy c voting, dee d an observer.
    fn roster() -> RosterView {
        RosterView {
            members: vec![
                member("ana", "a", Role::Admin),
                member("ben", "b", Role::Voting),
                member("cy", "c", Role::Voting),
                member("dee", "d", Role::Observer),
            ],
            quorum: Quorum::Majority,
        }
    }

    fn question(device: &str, seq: u64, hash: &str, at: i64) -> TeamEntry {
        let mut e = entry(
            device,
            seq,
            "logbook",
            json!({"room": "comment", "question": true, "text": "Which view?",
                   "options": ["table", "stream"], "at": at}),
        );
        e.hash = hash.into();
        e
    }

    fn ready(device: &str, seq: u64, root: &str, choice: &str) -> TeamEntry {
        entry(
            device,
            seq,
            "review",
            json!({"subject": {"kind": "question", "id": root}, "ready": true, "choice": choice}),
        )
    }

    #[test]
    fn members_come_from_the_roster_and_observers_do_not_vote() {
        let r = room(&[], &roster(), &LiveSnapshot::default(), None, 0);
        let names: Vec<&str> = r["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["ana", "ben", "cy", "dee"]);
        assert_eq!(r["members"][3]["votes"], false);
        assert_eq!(r["members"][0]["host"], true);
    }

    #[test]
    fn the_teams_quorum_policy_sets_how_many_must_be_ready() {
        let mut entries: Vec<TeamEntry> = vec![question("a", 0, "q1", 10)];
        entries.push(ready("b", 0, "q1", "table"));
        let mut all = roster();
        all.quorum = Quorum::All;
        let r = room(&entries, &all, &LiveSnapshot::default(), None, 100);
        assert_eq!(r["open_question"]["coverage"]["required"], 3);
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert_eq!(r["open_question"]["coverage"]["required"], 2);
    }

    #[test]
    fn a_ready_with_no_choice_does_not_win_a_tie() {
        let mut entries: Vec<TeamEntry> = vec![question("a", 0, "q1", 10)];
        entries.push(ready("b", 0, "q1", ""));
        entries.push(ready("c", 0, "q1", "table"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert_eq!(r["decisions"][0]["choice"], "table");
    }

    #[test]
    fn every_question_and_comment_is_readable_after_the_question_is_decided() {
        let mut entries: Vec<TeamEntry> = vec![question("a", 0, "q1", 10)];
        entries.push(entry(
            "b",
            0,
            "logbook",
            json!({"room": "comment", "text": "I prefer the table", "at": 20}),
        ));
        entries.push(ready("b", 1, "q1", "table"));
        entries.push(ready("c", 0, "q1", "table"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert!(r["open_question"].is_null());
        assert_eq!(r["questions"][0]["text"], "Which view?");
        assert_eq!(r["questions"][0]["options"], json!(["table", "stream"]));
        assert_eq!(r["comments"][1]["text"], "I prefer the table");
        assert_eq!(r["comments"][1]["by"], "ben");
    }

    #[test]
    fn a_live_ping_already_in_the_folder_is_listed_once() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        entries.push(entry(
            "b",
            0,
            "logbook",
            json!({"room": "ping", "kind": "like", "id": "p1", "at": 50}),
        ));
        let live = LiveSnapshot {
            pings: vec![
                LivePing {
                    id: Some("p1".into()),
                    device: "b".into(),
                    kind: "like".into(),
                    target: None,
                    text: String::new(),
                    at: 51,
                },
                LivePing {
                    id: Some("p2".into()),
                    device: "b".into(),
                    kind: "concern".into(),
                    target: None,
                    text: String::new(),
                    at: 52,
                },
            ],
            ..LiveSnapshot::default()
        };
        let r = room(&entries, &roster(), &live, None, 100);
        let kinds: Vec<(&str, &str)> = r["pings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["kind"].as_str().unwrap(), p["via"].as_str().unwrap()))
            .collect();
        assert_eq!(kinds, [("like", "folder"), ("concern", "live")]);
    }

    #[test]
    fn a_majority_of_voting_members_ready_closes_the_question() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        entries.push(question("a", 4, "q1", 10));
        entries.push(ready("b", 0, "q1", "table"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert_eq!(r["open_question"]["scope_root"], "q1");
        assert_eq!(r["open_question"]["coverage"]["required"], 2);
        assert!(r["decisions"].as_array().unwrap().is_empty());
        entries.push(ready("c", 0, "q1", "table"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert!(r["open_question"].is_null());
        assert_eq!(r["decisions"][0]["choice"], "table");
        assert_eq!(r["decisions"][0]["forced"], false);
        assert_eq!(r["decisions"][0]["decided_by"], "majority");
    }

    #[test]
    fn an_observer_ready_does_not_count() {
        let entries = vec![
            question("a", 4, "q1", 10),
            ready("b", 0, "q1", "table"),
            ready("d", 0, "q1", "table"),
        ];
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert_eq!(r["open_question"]["coverage"]["ready"], 1);
        assert!(r["decisions"].as_array().unwrap().is_empty());
    }

    #[test]
    fn only_the_host_can_force_and_the_decision_reads_forced_with_its_coverage() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        entries.push(question("a", 4, "q1", 10));
        entries.push(entry(
            "b",
            0,
            "promote",
            json!({"subject": {"kind": "question", "id": "q1"}, "forced": true, "choice": "stream",
                   "coverage": {"ready": 0, "voters": 3, "required": 2}}),
        ));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert!(
            r["decisions"].as_array().unwrap().is_empty(),
            "ben is no host"
        );
        entries.push(entry(
            "a",
            5,
            "promote",
            json!({"subject": {"kind": "question", "id": "q1"}, "forced": true, "choice": "table",
                   "coverage": {"ready": 1, "voters": 3, "required": 2}}),
        ));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 100);
        assert_eq!(r["decisions"][0]["forced"], true);
        assert_eq!(r["decisions"][0]["choice"], "table");
        assert_eq!(r["decisions"][0]["coverage"]["ready"], 1);
        assert_eq!(r["decisions"][0]["decided_by"], "ana");
    }

    #[test]
    fn parts_show_holders_and_a_link_and_its_key_are_one_part() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        let take = |d: &str, s: u64, part: &str, action: &str| {
            entry(d, s, "intent", json!({"part": part, "action": action}))
        };
        entries.push(take("b", 0, "https://linear.app/e/issue/EXA-1", "take"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 0);
        assert_eq!(r["parts"][0]["state"], "taken");
        entries.push(take("c", 0, "exa-1", "take"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 0);
        assert_eq!(r["parts"].as_array().unwrap().len(), 1);
        assert_eq!(r["parts"][0]["state"], "contested");
        entries.push(take("b", 1, "EXA-1", "give_back"));
        entries.push(take("c", 1, "EXA-1", "give_back"));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 0);
        assert_eq!(r["parts"][0]["state"], "given_back");
    }

    #[test]
    fn you_is_this_device_s_member_or_null_off_the_roster() {
        let r = room(&[], &roster(), &LiveSnapshot::default(), Some("b"), 0);
        assert_eq!(
            r["you"],
            json!({"name": "ben", "device": "b", "role": "voting", "host": false, "votes": true})
        );
        let r = room(&[], &roster(), &LiveSnapshot::default(), Some("zz"), 0);
        assert!(r["you"].is_null());
        let r = room(&[], &roster(), &LiveSnapshot::default(), None, 0);
        assert!(r["you"].is_null());
    }

    #[test]
    fn a_part_keeps_its_decision_time_and_the_link_any_current_holder_gave() {
        let take = |d: &str, s: u64, part: &str, action: &str, at: i64| {
            entry(
                d,
                s,
                "intent",
                json!({"subject": {"kind": "question", "id": "root-1"},
                       "part": part, "action": action, "at": at}),
            )
        };
        let entries = vec![
            take("b", 0, "EXA-14", "take", 500),
            take(
                "c",
                0,
                "https://linear.app/examples/issue/EXA-14",
                "take",
                700,
            ),
            take("b", 1, "EXA-14", "give_back", 900),
        ];
        let both = room(
            &entries[..2],
            &roster(),
            &LiveSnapshot::default(),
            None,
            1000,
        );
        assert_eq!(both["parts"][0]["state"], "contested");
        assert_eq!(
            both["parts"][0]["part"],
            "https://linear.app/examples/issue/EXA-14"
        );
        assert_eq!(both["parts"][0]["taken_at"], 500);
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 1000);
        let part = &r["parts"][0];
        assert_eq!(part["state"], "taken");
        assert_eq!(part["holders"], json!(["cy"]));
        assert_eq!(part["part"], "https://linear.app/examples/issue/EXA-14");
        assert_eq!(part["scope_root"], "root-1");
        assert_eq!(part["taken_at"], 700);
    }

    #[test]
    fn presence_is_live_then_recent_then_away_and_live_pings_are_listed() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        entries.push(entry(
            "c",
            0,
            "logbook",
            json!({"room": "comment", "text": "hi", "at": 95_000}),
        ));
        let live = LiveSnapshot {
            seen: BTreeMap::from([("b".to_owned(), 99_000)]),
            pings: vec![LivePing {
                id: None,
                device: "b".into(),
                kind: "like".into(),
                target: None,
                text: String::new(),
                at: 99_500,
            }],
            pointers: BTreeMap::from([("b".to_owned(), ("option table".to_owned(), 99_000))]),
        };
        let r = room(&entries, &roster(), &live, None, 100_000);
        let states: Vec<&str> = r["presence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["state"].as_str().unwrap())
            .collect();
        assert_eq!(states, ["away", "live", "recent", "away"]);
        assert_eq!(r["presence"][1]["pointing_at"], "option table");
        assert_eq!(r["pings"][0]["via"], "live");
        assert_eq!(r["pings"][0]["by"], "ben");
    }

    #[test]
    fn a_body_naming_someone_else_does_not_change_the_author() {
        let mut entries: Vec<TeamEntry> = Vec::new();
        entries.push(entry(
            "b",
            0,
            "logbook",
            json!({"room": "ping", "kind": "like", "who": "ana", "at": 1}),
        ));
        let r = room(&entries, &roster(), &LiveSnapshot::default(), None, 2);
        assert_eq!(r["pings"][0]["by"], "ben");
    }
}
