//! The team room. Patterns, by name:
//! - single-writer event log: every action is one signed, sealed entry in the
//!   writing device's own feed (`share::append`); nobody edits another feed;
//! - read model: `model::room` folds the verified entries and the verified
//!   roster into the one answer the `room` tool returns, so the log stays the
//!   only source of truth;
//! - anti-corruption layer: `linear` is the only place Linear's words (sub-issue,
//!   "I'll take it") meet the room's entry words;
//! - publish-subscribe: the reader tells subscribers `team-link://feed` changed
//!   when a refresh or a room write changes the verified entries.
//!
//! Entry bodies (all carry `at`, integer milliseconds):
//! - `logbook` `{room: "comment", text, question?, options?}`; a question's
//!   entry hash is the room's `scope_root`;
//! - `logbook` `{room: "ping", kind, text, target?, id}`; `id` is shared with the
//!   live copy so a ping that reached some peers live is listed once;
//! - `logbook` `{room: "progress", part, text}`;
//! - `review` `{subject: {kind: "question", id: scope_root}, ready, choice}`;
//! - `promote` `{subject, forced: true, choice, coverage: {ready, voters, required}}`;
//! - `intent` `{subject, part, action: "take"}` or
//!   `{subject: {kind: "part", id: part}, part, action: "give_back"}`.

#![cfg_attr(
    test,
    allow(
        clippy::indexing_slicing,
        reason = "tests assert on fixed JSON fixtures where a missing field is the failure"
    )
)]

pub mod linear;
pub mod live;
pub mod model;
pub mod syncthing;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use gurgeh_feed::carrier::Carrier;
use gurgeh_feed::entry::kind;
use gurgeh_feed::member::{Quorum, Role};
use serde_json::{json, Value};

use self::linear::Reaction;
use self::live::{now_ms, Live};
use self::model::RosterView;
use self::syncthing::Syncthing;
use crate::link::model::Model;
use crate::team::{load_config, TeamCtx};

type Result<T> = std::result::Result<T, String>;

/// Tools that write an entry or change membership; the reader reloads after them.
pub const WRITE_TOOLS: [&str; 11] = [
    "invite",
    "join",
    "accept",
    "comment",
    "ping",
    "point",
    "ready",
    "decide_now",
    "take",
    "give_back",
    "progress",
];

pub struct Room {
    team_id: String,
    make_ctx: Arc<dyn Fn() -> std::result::Result<TeamCtx, String> + Send + Sync>,
    live: Option<Arc<Live>>,
    syncthing: Option<Syncthing>,
}

/// How long after it is issued an invitation lets the host's Syncthing pair
/// unknown devices, at most; it closes sooner on expiry or when it is used.
const PAIRING_WINDOW: chrono::Duration = chrono::Duration::hours(1);

impl std::fmt::Debug for Room {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Room")
            .field("team_id", &self.team_id)
            .finish_non_exhaustive()
    }
}

fn text_arg<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `value` with `key` set, when it is an object.
pub(crate) fn with(mut value: Value, key: &str, entry: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), entry);
    }
    value
}

fn digits(code: &str) -> String {
    code.chars().filter(char::is_ascii_digit).collect()
}

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn question_subject(scope_root: &str) -> Value {
    json!({"kind": "question", "id": scope_root})
}

pub fn tool_list() -> Value {
    let text = |d: &str| json!({"type": "string", "description": d});
    let write = |name: &str, description: &str, props: Value, required: Value| {
        json!({"name": name, "description": description,
               "inputSchema": {"type": "object", "properties": props, "required": required},
               "annotations": {"readOnlyHint": false}})
    };
    json!([
        {"name": "room",
         "description": "The team room: members, presence, the open question, every question, comments, pings, decisions and parts.",
         "inputSchema": {"type": "object", "properties": {}},
         "annotations": {"readOnlyHint": true}},
        {"name": "requests",
         "description": "Pending join requests (admins only): the name and device ID that accept needs. The safety code is never shown; the joiner reads it aloud.",
         "inputSchema": {"type": "object", "properties": {}},
         "annotations": {"readOnlyHint": true}},
        write("invite", "Single-use invitation (admins only). The code also carries this computer's Syncthing device ID when Syncthing is configured.",
              json!({"name": text("The teammate's name"), "role": text("voting (default), observer or admin"),
                     "expires_days": {"type": "integer"}}), json!(["name"])),
        write("join", "Join the team of an invitation: sends your signed request and returns the safety code to read aloud to the host.",
              json!({"token": text("The invitation token"), "carrier": text("The shared team folder on this computer")}),
              json!(["token", "carrier"])),
        write("accept", "Admit a teammate once you and they have read the same safety code aloud, and share the team folder with their Syncthing.",
              json!({"device": text("Their device ID from requests"), "safety_code": text("The code they read aloud")}),
              json!(["device", "safety_code"])),
        write("comment", "Say something to the team; with question true it becomes a question to decide.",
              json!({"text": text("What you want to say"), "question": {"type": "boolean"},
                     "options": {"type": "array", "items": {"type": "string"}}}), json!(["text"])),
        write("ping", "Like, concern, question or I'll take it. Sent live; also written to the folder when a teammate cannot be reached.",
              json!({"kind": text("like, concern, question or take"), "target": text("What it points at"), "text": text("Optional words")}),
              json!(["kind"])),
        write("point", "Show teammates what you are looking at. Live only; nothing is kept.",
              json!({"what": text("What you point at")}), json!(["what"])),
        write("ready", "Say you are ready to decide the question (voting members). A majority ready decides it.",
              json!({"scope_root": text("The question's scope_root"), "choice": text("The option you back"), "ready": {"type": "boolean"}}),
              json!(["scope_root"])),
        write("decide_now", "Host only: decide before a majority is ready. The decision reads forced on every device, with its coverage.",
              json!({"scope_root": text("The question's scope_root"), "choice": text("The decision")}),
              json!(["scope_root", "choice"])),
        write("take", "Take a part of a decided question, named by its Linear sub-issue.",
              json!({"scope_root": text("The decided question's scope_root"), "part": text("Linear sub-issue link or key")}),
              json!(["scope_root", "part"])),
        write("give_back", "Give a part you took back to the team.",
              json!({"part": text("Linear sub-issue link or key")}), json!(["part"])),
        write("progress", "Say how a part you hold is going.",
              json!({"part": text("Linear sub-issue link or key"), "text": text("Progress")}), json!(["part", "text"])),
    ])
}

impl Room {
    pub fn new(
        team_id: &str,
        make_ctx: Arc<dyn Fn() -> std::result::Result<TeamCtx, String> + Send + Sync>,
        live: Option<Arc<Live>>,
        syncthing: Option<Syncthing>,
    ) -> Self {
        Self {
            team_id: team_id.to_owned(),
            make_ctx,
            live,
            syncthing,
        }
    }

    /// While an invitation is open, add the unknown Syncthing devices that knock
    /// and share the team folder with those that then offer exactly it: the
    /// join request can only reach this computer through that pairing. Once no
    /// invitation is open, remove every such device that was never admitted.
    fn pair_pending(&self, ctx: &TeamCtx) {
        let Some(syncthing) = &self.syncthing else {
            return;
        };
        if let Err(e) = self.pair_with(ctx, syncthing) {
            eprintln!("could not pair a teammate's Syncthing: {e}");
        }
    }

    fn pair_with(
        &self,
        ctx: &TeamCtx,
        syncthing: &Syncthing,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let _lock = crate::team::lock_paired_syncthing(ctx)?;
        let mut paired = crate::team::paired_syncthing(ctx)?;
        if crate::team::open_invites(ctx, &self.team_id, PAIRING_WINDOW)? == 0 {
            if crate::team::open_invites_anywhere(ctx, PAIRING_WINDOW) == 0 {
                return self.release(ctx, syncthing, &paired);
            }
            return Ok(());
        }
        for peer in syncthing.pending_devices()? {
            syncthing.add_device(&peer, "teammate")?;
            paired.insert(peer);
        }
        crate::team::set_paired_syncthing(ctx, &paired)?;
        for peer in syncthing.pending_offers(&syncthing::join_folder_id(&self.team_id))? {
            if paired.contains(&peer) {
                self.share_join_folder(ctx, syncthing, &peer)?;
            }
        }
        Ok(())
    }

    fn ctx(&self) -> Result<TeamCtx> {
        (self.make_ctx)()
    }

    /// Synchronize the folder, read the verified entries and the verified
    /// roster, and tell the live link who the members are. A device that has
    /// not joined yet has nothing to read, which is not an error.
    pub fn reload(&self) -> Result<Model> {
        let ctx = self.ctx()?;
        let Ok(cfg) = load_config(&ctx, &self.team_id) else {
            return Ok(Model::default());
        };
        if let Err(e) = crate::share::sync(&ctx, &self.team_id) {
            eprintln!("sync failed, serving the last verified entries: {e}");
        }
        let model = Model::load(&ctx, &self.team_id).map_err(failed)?;
        let Some(roster) = crate::team::verified_history(&ctx, &cfg)
            .ok()
            .and_then(|h| h.roster)
        else {
            return Ok(model);
        };
        if roster.role_of_device(&cfg.device_id) == Some(Role::Admin) {
            self.pair_pending(&ctx);
        }
        if let Some(live) = &self.live {
            live.set_roster(
                roster
                    .members()
                    .flat_map(|(_, m)| m.devices.values().cloned())
                    .map(|d| (d.device_id.clone(), d))
                    .collect::<BTreeMap<_, _>>(),
            );
        }
        Ok(model.with_roster(RosterView::from_roster(&roster)))
    }

    /// Send a ping over the live link; true only when every peer was reached.
    fn ping_live(&self, body: &Value) -> bool {
        let Some(live) = &self.live else {
            return false;
        };
        let Ok((reached, asked)) = live.send(body.clone()) else {
            return false;
        };
        let all = asked > 0 && reached == asked;
        if all {
            live.record(body);
        }
        all
    }

    pub fn view(&self, model: &Model) -> Value {
        let live = self.live.as_ref().map(|l| l.snapshot()).unwrap_or_default();
        let empty = RosterView {
            members: Vec::new(),
            quorum: Quorum::Majority,
        };
        let device = self
            .ctx()
            .and_then(|ctx| load_config(&ctx, &self.team_id).map_err(failed))
            .ok()
            .map(|cfg| cfg.device_id);
        model::room(
            model.entries(),
            model.roster().unwrap_or(&empty),
            &live,
            device.as_deref(),
            now_ms(),
        )
    }

    /// Run one tool; `None` when the name is not a room tool. `model` is the
    /// reader's last verified model: reads and membership checks use it, and
    /// the tools whose answer depends on fresh state synchronize first.
    pub fn call(&self, name: &str, args: &Value, model: &Model) -> Option<Result<String>> {
        let result = match name {
            "room" => Ok(self.view(model).to_string()),
            "requests" => self.requests(),
            "invite" => self.invite(args),
            "join" => self.join(args),
            "accept" => self.accept(args),
            "comment" => self.comment(args, model),
            "ping" => self.ping(args, model),
            "point" => self.point(args, model),
            "ready" => self.ready(args),
            "decide_now" => self.decide_now(args),
            "take" => self.take(args),
            "give_back" => self.give_back(args, model),
            "progress" => self.progress(args, model),
            _ => return None,
        };
        Some(result)
    }

    fn append(&self, ctx: &TeamCtx, entry_kind: &str, body: Value) -> Result<String> {
        let body = with(body, "at", json!(now_ms()));
        crate::share::append(ctx, &self.team_id, entry_kind, body)
            .map(|signed| json!({"entry_hash": signed.entry_hash}).to_string())
            .map_err(failed)
    }

    /// Who this device is on the team and what the room looks like, from `model`.
    fn facts(&self, ctx: &TeamCtx, model: &Model) -> Result<Facts> {
        let cfg = load_config(ctx, &self.team_id).map_err(failed)?;
        let me = model
            .roster()
            .and_then(|r| {
                r.members
                    .iter()
                    .find(|m| m.devices.contains(&cfg.device_id))
            })
            .cloned()
            .ok_or("this device is not on the team roster")?;
        Ok(Facts {
            me,
            room: self.view(model),
        })
    }

    fn fresh_facts(&self, ctx: &TeamCtx) -> Result<Facts> {
        let model = self.reload()?;
        self.facts(ctx, &model)
    }

    fn requests(&self) -> Result<String> {
        let ctx = self.ctx()?;
        crate::share::sync(&ctx, &self.team_id).map_err(failed)?;
        let pending = crate::team::requests(&ctx, &self.team_id).map_err(failed)?;
        Ok(json!(pending
            .iter()
            .map(|r| json!({"name": r.name, "device": r.device_id}))
            .collect::<Vec<_>>())
        .to_string())
    }

    fn invite(&self, args: &Value) -> Result<String> {
        let name = text_arg(args, "name")?;
        let role = match args.get("role").and_then(Value::as_str).unwrap_or("voting") {
            "voting" => Role::Voting,
            "observer" => Role::Observer,
            "admin" => Role::Admin,
            _ => return Err("role must be voting, observer or admin".into()),
        };
        let days = args
            .get("expires_days")
            .and_then(Value::as_i64)
            .unwrap_or(7);
        let expiry = chrono::Duration::try_days(days)
            .and_then(|d| chrono::Utc::now().checked_add_signed(d))
            .ok_or("invalid expiry")?;
        let own = self.syncthing.as_ref().and_then(|s| s.own_id().ok());
        let token =
            crate::team::invite(&self.ctx()?, &self.team_id, name, role, expiry, own.clone())
                .map_err(failed)?;
        Ok(
            json!({"token": token, "team_id": self.team_id, "syncthing_device_id": own})
                .to_string(),
        )
    }

    fn join(&self, args: &Value) -> Result<String> {
        let token = text_arg(args, "token")?;
        let carrier = text_arg(args, "carrier")?;
        let invite = gurgeh_feed::invite::Invite::decode(token).map_err(failed)?;
        if invite.team_id != self.team_id {
            return Err(
                "this invitation is for another team; start the reader with its team".into(),
            );
        }
        let (code, syncthing) = join_with(
            &self.ctx()?,
            token,
            Path::new(carrier),
            self.syncthing.as_ref(),
        )
        .map_err(failed)?;
        Ok(json!({"safety_code": code, "syncthing": syncthing}).to_string())
    }

    fn accept(&self, args: &Value) -> Result<String> {
        let device = text_arg(args, "device")?;
        let spoken = digits(text_arg(args, "safety_code")?);
        let ctx = self.ctx()?;
        crate::share::sync(&ctx, &self.team_id).map_err(failed)?;
        let request = crate::team::requests(&ctx, &self.team_id)
            .map_err(failed)?
            .into_iter()
            .find(|r| r.device_id == device)
            .ok_or("no join request from that device")?;
        if digits(&request.safety_code) != spoken {
            return Err("the safety code does not match; nobody was admitted".into());
        }
        crate::team::accept(&ctx, &self.team_id, device).map_err(failed)?;
        let shared = match (&self.syncthing, &request.syncthing_device_id) {
            (Some(st), Some(peer)) => match self.share_team_folder(&ctx, st, peer, &request.name) {
                Ok(()) => {
                    Self::keep_paired(&ctx, peer);
                    "shared".to_owned()
                }
                Err(e) => format!("not shared: {e}"),
            },
            _ => "not configured".to_owned(),
        };
        Ok(json!({"admitted": request.name, "syncthing": shared}).to_string())
    }

    fn release(
        &self,
        ctx: &TeamCtx,
        syncthing: &Syncthing,
        paired: &std::collections::BTreeSet<String>,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let folders = [
            syncthing::folder_id(&self.team_id),
            syncthing::join_folder_id(&self.team_id),
        ];
        for peer in paired {
            syncthing.remove_device(&[&folders[0], &folders[1]], peer)?;
        }
        crate::team::set_paired_syncthing(ctx, &std::collections::BTreeSet::new())
    }

    /// An admitted teammate's device stays; only unadmitted ones are removed.
    fn keep_paired(ctx: &TeamCtx, peer: &str) {
        let kept = crate::team::lock_paired_syncthing(ctx).and_then(|_lock| {
            let mut paired = crate::team::paired_syncthing(ctx)?;
            paired.remove(peer);
            crate::team::set_paired_syncthing(ctx, &paired)
        });
        if let Err(e) = kept {
            eprintln!("could not record the admitted Syncthing device: {e}");
        }
    }

    /// Share the folder that holds only join requests: all a newcomer gets
    /// before they are admitted.
    fn share_join_folder(
        &self,
        ctx: &TeamCtx,
        syncthing: &Syncthing,
        peer: &str,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let cfg = load_config(ctx, &self.team_id)?;
        let carrier = Carrier::new(&cfg.carrier_root, &self.team_id)?;
        syncthing.share_folder(
            &syncthing::join_folder_id(&self.team_id),
            &carrier.join_root().to_string_lossy(),
            peer,
            "teammate",
        )
    }

    /// Share this team's own carrier folder, never the root that holds every team's.
    fn share_team_folder(
        &self,
        ctx: &TeamCtx,
        syncthing: &Syncthing,
        peer: &str,
        name: &str,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let cfg = load_config(ctx, &self.team_id)?;
        let carrier = Carrier::new(&cfg.carrier_root, &self.team_id)?;
        syncthing.share_folder(
            &syncthing::folder_id(&self.team_id),
            &carrier.root().to_string_lossy(),
            peer,
            name,
        )
    }

    fn comment(&self, args: &Value, model: &Model) -> Result<String> {
        let text = text_arg(args, "text")?;
        let ctx = self.ctx()?;
        self.facts(&ctx, model)?;
        let question = args
            .get("question")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let options: Vec<&str> = args
            .get("options")
            .and_then(Value::as_array)
            .map(|o| o.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let body = json!({"room": "comment", "text": text});
        let body = if question {
            with(
                with(body, "question", json!(true)),
                "options",
                json!(options),
            )
        } else {
            body
        };
        self.append(&ctx, kind::LOGBOOK, body)
    }

    fn ping(&self, args: &Value, model: &Model) -> Result<String> {
        let word = text_arg(args, "kind")?;
        let reaction = Reaction::parse(word)
            .ok_or("a ping is like, concern, question or take (I'll take it)")?;
        let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
        let ctx = self.ctx()?;
        self.facts(&ctx, model)?;
        let id = uuid::Uuid::new_v4().to_string();
        let ping = |tag: (&str, &str)| {
            let body = json!({tag.0: tag.1, "kind": reaction.wire(), "text": text, "id": id});
            args.get("target")
                .and_then(Value::as_str)
                .map_or_else(|| body.clone(), |t| with(body.clone(), "target", json!(t)))
        };
        if self.ping_live(&ping(("t", "ping"))) {
            return Ok(json!({"delivered": "live", "id": id}).to_string());
        }
        self.append(&ctx, kind::LOGBOOK, ping(("room", "ping")))?;
        Ok(json!({"delivered": "folder", "id": id}).to_string())
    }

    fn point(&self, args: &Value, model: &Model) -> Result<String> {
        let what = text_arg(args, "what")?;
        self.facts(&self.ctx()?, model)?;
        let live = self
            .live
            .as_ref()
            .filter(|l| l.has_peers())
            .ok_or("no live link: start the reader with a live peer")?;
        let body = json!({"t": "pointer", "what": what});
        let (reached, asked) = live.send(body.clone()).map_err(failed)?;
        live.record(&body);
        Ok(json!({"reached": reached, "asked": asked}).to_string())
    }

    fn question<'a>(facts: &'a Facts, root: &str) -> Result<&'a Value> {
        facts
            .room
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|all| all.iter().find(|q| str_of(q, "scope_root") == root))
            .ok_or_else(|| "that scope_root is not a question in this room".to_owned())
    }

    fn decision_of<'a>(facts: &'a Facts, root: &str) -> Option<&'a Value> {
        facts
            .room
            .get("decisions")
            .and_then(Value::as_array)
            .and_then(|all| all.iter().find(|d| str_of(d, "scope_root") == root))
    }

    fn ready(&self, args: &Value) -> Result<String> {
        let root = text_arg(args, "scope_root")?;
        let ctx = self.ctx()?;
        let facts = self.fresh_facts(&ctx)?;
        if !facts.me.role.votes() {
            return Err("observers do not vote, so they cannot be ready".into());
        }
        Self::question(&facts, root)?;
        if Self::decision_of(&facts, root).is_some() {
            return Err("this question is already decided".into());
        }
        let on = args.get("ready").and_then(Value::as_bool).unwrap_or(true);
        let choice = args
            .get("choice")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.append(
            &ctx,
            kind::REVIEW,
            json!({"subject": question_subject(root), "ready": on, "choice": choice}),
        )
    }

    fn decide_now(&self, args: &Value) -> Result<String> {
        let root = text_arg(args, "scope_root")?;
        let choice = text_arg(args, "choice")?;
        let ctx = self.ctx()?;
        let facts = self.fresh_facts(&ctx)?;
        if facts.me.role != Role::Admin {
            return Err("only the host can decide early".into());
        }
        let coverage = Self::question(&facts, root)?
            .get("coverage")
            .cloned()
            .unwrap_or_default();
        if Self::decision_of(&facts, root).is_some() {
            return Err("this question is already decided".into());
        }
        self.append(
            &ctx,
            kind::PROMOTE,
            json!({"subject": question_subject(root), "forced": true, "choice": choice,
                   "coverage": coverage}),
        )
    }

    fn take(&self, args: &Value) -> Result<String> {
        let root = text_arg(args, "scope_root")?;
        let part = linear::sub_issue(text_arg(args, "part")?)?;
        let ctx = self.ctx()?;
        let facts = self.fresh_facts(&ctx)?;
        if Self::decision_of(&facts, root).is_none() {
            return Err("parts are taken after the question is decided".into());
        }
        self.append(
            &ctx,
            kind::INTENT,
            json!({"subject": question_subject(root), "part": part, "action": "take"}),
        )
    }

    fn holds(facts: &Facts, part: &str) -> bool {
        let key = linear::issue_key(part);
        facts
            .room
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|all| all.iter().find(|p| str_of(p, "key") == key))
            .and_then(|p| p.get("holders")?.as_array())
            .is_some_and(|who| who.iter().any(|w| w == facts.me.name.as_str()))
    }

    fn give_back(&self, args: &Value, model: &Model) -> Result<String> {
        let part = linear::sub_issue(text_arg(args, "part")?)?;
        let ctx = self.ctx()?;
        let facts = self.facts(&ctx, model)?;
        if !Self::holds(&facts, &part) {
            return Err("you do not hold that part".into());
        }
        self.append(
            &ctx,
            kind::INTENT,
            json!({"subject": {"kind": "part", "id": linear::issue_key(&part)},
                   "part": part, "action": "give_back"}),
        )
    }

    fn progress(&self, args: &Value, model: &Model) -> Result<String> {
        let part = linear::sub_issue(text_arg(args, "part")?)?;
        let text = text_arg(args, "text")?;
        let ctx = self.ctx()?;
        let facts = self.facts(&ctx, model)?;
        if !Self::holds(&facts, &part) {
            return Err("you do not hold that part".into());
        }
        self.append(
            &ctx,
            kind::LOGBOOK,
            json!({"room": "progress", "part": part, "text": text}),
        )
    }
}

struct Facts {
    me: model::Member,
    room: Value,
}

/// Invite from the command line: the code also carries this computer's Syncthing ID when configured.
///
/// # Errors
/// The invitation cannot be made.
pub fn invite_with_syncthing(
    ctx: &TeamCtx,
    team_id: &str,
    name: &str,
    role: Role,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> std::result::Result<String, Box<dyn std::error::Error>> {
    let own = Syncthing::from_env().and_then(|s| s.own_id().ok());
    crate::team::invite(ctx, team_id, name, role, expires_at, own)
}

/// Join from the command line, with Syncthing as the environment configures it.
///
/// # Errors
/// The join request cannot be made.
pub fn join_with_syncthing(
    ctx: &TeamCtx,
    token: &str,
    carrier: &Path,
) -> std::result::Result<(String, String), Box<dyn std::error::Error>> {
    join_with(ctx, token, carrier, Syncthing::from_env().as_ref())
}

/// Send the join request with this computer's Syncthing ID, and share the
/// join-request folder and the team's own carrier folder with the inviter's
/// when the invite names one; the host decides what to share back.
/// The second value says how the Syncthing step went.
///
/// # Errors
/// The join request cannot be made.
pub fn join_with(
    ctx: &TeamCtx,
    token: &str,
    carrier: &Path,
    syncthing: Option<&Syncthing>,
) -> std::result::Result<(String, String), Box<dyn std::error::Error>> {
    let invite = gurgeh_feed::invite::Invite::decode(token)?;
    let own = syncthing.and_then(|s| s.own_id().ok());
    let code = crate::team::join(ctx, token, carrier, own)?;
    let note = match (syncthing, &invite.syncthing_device_id) {
        (Some(st), Some(host)) => {
            let root = std::fs::canonicalize(carrier)?;
            let team_folder = Carrier::new(&root, &invite.team_id)?;
            let shared = st
                .share_folder(
                    &syncthing::join_folder_id(&invite.team_id),
                    &team_folder.join_root().to_string_lossy(),
                    host,
                    "team host",
                )
                .and_then(|()| {
                    st.share_folder(
                        &syncthing::folder_id(&invite.team_id),
                        &team_folder.root().to_string_lossy(),
                        host,
                        "team host",
                    )
                });
            match shared {
                Ok(()) => "syncthing: shared the join and team folders with the host".to_owned(),
                Err(e) => format!("syncthing: not shared ({e})"),
            }
        }
        _ => "syncthing: not configured".to_owned(),
    };
    Ok((code, note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keystore::FileKeyStore;
    use crate::link::reader::{handle_rpc, Reader};
    use gurgeh_feed::live::LiveMessage;
    use gurgeh_storage::StorageLayout;
    use std::path::PathBuf;
    use std::time::Duration;

    /// One person's computer: its own home and key store, the shared team folder.
    struct Device {
        home: PathBuf,
        carrier: PathBuf,
    }

    /// A device with its reader, as the app runs them.
    struct Node {
        device: Device,
        reader: Arc<Reader>,
    }

    impl Device {
        fn ctx(&self) -> TeamCtx {
            ctx_at(&self.home)
        }

        fn node(self, team: &str, live: Option<Arc<Live>>, syncthing: Option<Syncthing>) -> Node {
            let home = self.home.clone();
            let room = Arc::new(Room::new(
                team,
                Arc::new(move || Ok(ctx_at(&home))),
                live,
                syncthing,
            ));
            let reader = Reader::with_room(
                room.reload().unwrap(),
                "team-link://feed",
                Some(Arc::clone(&room)),
            );
            Node {
                device: self,
                reader,
            }
        }
    }

    fn ctx_at(home: &Path) -> TeamCtx {
        TeamCtx {
            layout: StorageLayout::new(home.join("local")),
            keystore: Box::new(FileKeyStore::new(home.join("keys"))),
        }
    }

    impl Node {
        /// What the reader's refresh loop does between calls.
        fn refresh(&self) {
            self.reader.refresh();
        }

        /// One tool call as an MCP client makes it: (isError, text).
        fn call(&self, tool: &str, args: &Value) -> (bool, String) {
            let answer = handle_rpc(
                &self.reader,
                &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": {"name": tool, "arguments": args}}),
            )
            .unwrap();
            let result = &answer["result"];
            (
                result["isError"].as_bool().unwrap(),
                result["content"][0]["text"].as_str().unwrap().to_owned(),
            )
        }

        fn ok(&self, tool: &str, args: &Value) -> Value {
            let (is_error, text) = self.call(tool, args);
            assert!(!is_error, "{tool} refused: {text}");
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        }

        fn view(&self) -> Value {
            self.refresh();
            self.ok("room", &json!({}))
        }
    }

    struct World {
        dir: tempfile::TempDir,
        team: String,
        ana: Node,
    }

    fn device(dir: &Path, name: &str) -> Device {
        Device {
            home: dir.join(name),
            carrier: dir.join("carrier"),
        }
    }

    /// A team of one: ana, the host, with a carrier folder shared by everyone.
    fn world_with(ana_live: Option<Arc<Live>>, syncthing: Option<Syncthing>) -> World {
        let dir = tempfile::tempdir().unwrap();
        let ana = device(dir.path(), "ana");
        let cfg = crate::team::init(&ana.ctx(), "payments", "ana", &ana.carrier).unwrap();
        let ana = ana.node(&cfg.team_id, ana_live, syncthing);
        World {
            team: cfg.team_id,
            ana,
            dir,
        }
    }

    fn world() -> World {
        world_with(None, None)
    }

    /// Invite, join and read the request, all through the tools; returns the
    /// teammate's node, their device ID and the code they read aloud.
    fn joined(w: &World, name: &str, syncthing: Option<Syncthing>) -> (Node, String, String) {
        let invite = w.ana.ok("invite", &json!({"name": name}));
        let node = device(w.dir.path(), name).node(&w.team, None, syncthing);
        let carrier = node.device.carrier.to_string_lossy().into_owned();
        let joined = node.ok(
            "join",
            &json!({"token": invite["token"], "carrier": carrier}),
        );
        let code = joined["safety_code"].as_str().unwrap().to_owned();
        let pending = w.ana.ok("requests", &json!({}));
        let id = pending
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["device"]
            .as_str()
            .unwrap()
            .to_owned();
        (node, id, code)
    }

    fn admitted(w: &World, name: &str) -> Node {
        let (node, id, code) = joined(w, name, None);
        w.ana
            .ok("accept", &json!({"device": id, "safety_code": code}));
        node.refresh();
        node
    }

    fn live_node(device: Device, team: &str) -> (Node, Arc<Live>, std::net::SocketAddr) {
        let keys = device.ctx().keystore.load(team).unwrap().unwrap();
        let (live, addr) = Live::start(keys, team, "127.0.0.1:0", Vec::new()).unwrap();
        (device.node(team, Some(Arc::clone(&live)), None), live, addr)
    }

    fn ask(node: &Node, text: &str) -> String {
        node.ok(
            "comment",
            &json!({"text": text, "question": true, "options": ["table", "stream"]}),
        )["entry_hash"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_teammate_joins_and_the_host_sees_the_request_but_not_the_code() {
        let w = world();
        let (_ben, id, code) = joined(&w, "ben", None);
        let pending = w.ana.ok("requests", &json!({}));
        assert_eq!(pending[0]["name"], "ben");
        assert!(pending[0].get("safety_code").is_none());
        assert!(!pending.to_string().contains(&code));
        let (refused, text) = w.ana.call(
            "accept",
            &json!({"device": id, "safety_code": "0000 0000 0000"}),
        );
        assert!(refused && text.contains("does not match"), "{text}");
        assert_eq!(w.ana.view()["members"].as_array().unwrap().len(), 1);
        w.ana.ok(
            "accept",
            &json!({"device": id, "safety_code": code.replace(' ', "-")}),
        );
        assert_eq!(w.ana.view()["members"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn an_invitation_for_another_team_is_refused_by_join() {
        let w = world();
        let other = world();
        let invite = other.ana.ok("invite", &json!({"name": "zed"}));
        let node = device(w.dir.path(), "zed").node(&w.team, None, None);
        let (refused, text) = node.call(
            "join",
            &json!({"token": invite["token"], "carrier": node.device.carrier.to_string_lossy()}),
        );
        assert!(refused && text.contains("another team"), "{text}");
    }

    #[test]
    fn two_devices_invite_discuss_decide_and_take_a_part_through_the_tools_alone() {
        let w = world();
        let ben = admitted(&w, "ben");
        let cy = admitted(&w, "cy");
        ben.refresh();

        let scope = ask(&ben, "Which way of working?");
        ben.ok("comment", &json!({"text": "I lean towards the table"}));
        let seen = w.ana.view();
        assert_eq!(seen["open_question"]["text"], "Which way of working?");
        assert_eq!(seen["open_question"]["by"], "ben");
        assert_eq!(seen["comments"][1]["text"], "I lean towards the table");

        w.ana
            .ok("ready", &json!({"scope_root": scope, "choice": "table"}));
        assert!(cy.view()["decisions"].as_array().unwrap().is_empty());
        assert_eq!(cy.view()["open_question"]["coverage"]["ready"], 1);
        cy.ok("ready", &json!({"scope_root": scope, "choice": "table"}));

        for node in [&w.ana, &ben, &cy] {
            let room = node.view();
            assert_eq!(room["decisions"][0]["choice"], "table");
            assert_eq!(room["decisions"][0]["forced"], false);
            assert_eq!(room["decisions"][0]["decided_by"], "majority");
            assert!(room["open_question"].is_null());
            assert_eq!(room["questions"][0]["text"], "Which way of working?");
            assert_eq!(room["comments"][1]["by"], "ben");
        }

        let part = "https://linear.app/demo/issue/EXA-12/room-panel";
        ben.ok("take", &json!({"scope_root": scope, "part": part}));
        ben.ok(
            "progress",
            &json!({"part": "EXA-12", "text": "panel skeleton"}),
        );
        let parts = cy.view()["parts"].clone();
        assert_eq!(parts[0]["state"], "taken");
        assert_eq!(parts[0]["holders"], json!(["ben"]));
        assert_eq!(parts[0]["progress"][0]["text"], "panel skeleton");
        cy.refresh();
        let (refused, _) = cy.call("give_back", &json!({"part": "EXA-12"}));
        assert!(refused, "cy does not hold the part");
        ben.ok("give_back", &json!({"part": "EXA-12"}));
        assert_eq!(w.ana.view()["parts"][0]["state"], "given_back");
    }

    #[test]
    fn a_forced_decision_reads_forced_with_its_coverage_on_every_device() {
        let w = world();
        let ben = admitted(&w, "ben");
        let cy = admitted(&w, "cy");
        ben.refresh();
        let scope = ask(&cy, "Ship it?");
        ben.ok("ready", &json!({"scope_root": scope, "choice": "no"}));
        let (refused, text) = ben.call("decide_now", &json!({"scope_root": scope, "choice": "no"}));
        assert!(refused && text.contains("only the host"), "{text}");
        w.ana
            .ok("decide_now", &json!({"scope_root": scope, "choice": "yes"}));
        for node in [&w.ana, &ben, &cy] {
            let d = node.view()["decisions"][0].clone();
            assert_eq!(d["forced"], true);
            assert_eq!(d["choice"], "yes");
            assert_eq!(d["decided_by"], "ana");
            assert_eq!(
                d["coverage"],
                json!({"ready": 1, "voters": 3, "required": 2})
            );
        }
        let (refused, _) = ben.call("ready", &json!({"scope_root": scope}));
        assert!(refused, "a decided question takes no more readiness");
    }

    #[test]
    fn a_device_the_host_has_not_admitted_writes_nothing() {
        let w = world();
        let (dan, _, _) = joined(&w, "dan", None);
        let entries = |node: &Node| {
            crate::share::sync(&node.device.ctx(), &w.team).unwrap();
            Model::load(&node.device.ctx(), &w.team)
                .unwrap()
                .entries()
                .len()
        };
        let before = entries(&w.ana);
        for (tool, args) in [
            ("comment", json!({"text": "let me in"})),
            ("ping", json!({"kind": "like"})),
        ] {
            let (refused, text) = dan.call(tool, &args);
            assert!(
                refused && text.contains("not on the team roster"),
                "{tool}: {text}"
            );
        }
        assert_eq!(entries(&w.ana), before);
        let store = gurgeh_storage::team_store::TeamStore::new(
            dan.device.ctx().layout,
            w.team.strip_prefix("sha256:").unwrap(),
        )
        .unwrap();
        assert!(store.last_own().unwrap().is_none());
    }

    #[test]
    fn parts_are_taken_only_after_a_decision() {
        let w = world();
        let ben = admitted(&w, "ben");
        let scope = ask(&ben, "Q?");
        let (refused, text) = ben.call("take", &json!({"scope_root": scope, "part": "EXA-1"}));
        assert!(refused && text.contains("decided"), "{text}");
        let (refused, _) = ben.call(
            "take",
            &json!({"scope_root": scope, "part": "not an issue"}),
        );
        assert!(refused);
    }

    #[test]
    fn a_ping_with_no_live_link_is_written_to_the_folder_once() {
        let w = world();
        let ben = admitted(&w, "ben");
        assert_eq!(
            ben.ok("ping", &json!({"kind": "I'll take it", "text": "me"}))["delivered"],
            "folder"
        );
        let pings = w.ana.view()["pings"].clone();
        assert_eq!(pings.as_array().unwrap().len(), 1);
        assert_eq!(pings[0]["kind"], "take");
        assert_eq!(pings[0]["by"], "ben");
        let (refused, _) = ben.call("ping", &json!({"kind": "shrug"}));
        assert!(refused);
        let (refused, text) = ben.call("point", &json!({"what": "option A"}));
        assert!(refused && text.contains("no live link"), "{text}");
    }

    #[test]
    fn a_live_ping_reaches_the_teammate_within_a_second_and_is_written_nowhere() {
        let w = world();
        let ben_device = admitted(&w, "ben").device;
        let (ana, ana_live, ana_addr) = live_node(w.ana.device, &w.team);
        let (ben, ben_live, ben_addr) = live_node(ben_device, &w.team);
        ana_live.set_peers(vec![ben_addr.to_string()]);
        ben_live.set_peers(vec![ana_addr.to_string()]);
        ana.refresh();
        ben.refresh();
        let sent = std::time::Instant::now();
        assert_eq!(
            ana.ok("ping", &json!({"kind": "concern", "text": "cost?"}))["delivered"],
            "live"
        );
        let heard = live::wait_for(|| {
            let room = ben.ok("room", &json!({}));
            (!room["pings"].as_array().unwrap().is_empty()).then_some(room)
        })
        .unwrap();
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "{:?}",
            sent.elapsed()
        );
        assert_eq!(heard["pings"][0]["kind"], "concern");
        assert_eq!(heard["pings"][0]["by"], "ana");
        assert_eq!(heard["pings"][0]["via"], "live");
        assert_eq!(
            ana.ok("room", &json!({}))["pings"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let fresh = device(w.dir.path(), "ana").node(&w.team, None, None);
        assert!(fresh.view()["pings"].as_array().unwrap().is_empty());
        ana.ok("point", &json!({"what": "option B"}));
        let pointing = live::wait_for(|| {
            let room = ben.ok("room", &json!({}));
            (room["presence"][0]["pointing_at"] == "option B").then_some(room)
        })
        .unwrap();
        assert_eq!(pointing["presence"][0]["state"], "live");
    }

    #[test]
    fn a_ping_to_an_unreachable_teammate_falls_back_to_the_folder() {
        let w = world();
        let _ben = admitted(&w, "ben");
        let (ana, ana_live, _) = live_node(w.ana.device, &w.team);
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        ana_live.set_peers(vec![addr]);
        ana.refresh();
        assert_eq!(
            ana.ok("ping", &json!({"kind": "like"}))["delivered"],
            "folder"
        );
        let fresh = device(w.dir.path(), "ana").node(&w.team, None, None);
        assert_eq!(fresh.view()["pings"][0]["kind"], "like");
    }

    #[test]
    fn a_ping_that_reached_one_teammate_but_not_another_is_listed_once_by_the_one_it_reached() {
        let w = world();
        let ben_device = admitted(&w, "ben").device;
        let _cy = admitted(&w, "cy");
        let (ana, ana_live, _) = live_node(w.ana.device, &w.team);
        let (ben, ben_live, ben_addr) = live_node(ben_device, &w.team);
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        ana_live.set_peers(vec![ben_addr.to_string(), dead_addr]);
        ben_live.set_peers(Vec::new());
        ana.refresh();
        ben.refresh();
        let sent = ana.ok("ping", &json!({"kind": "like"}));
        assert_eq!(sent["delivered"], "folder");
        live::wait_for(|| (!ben_live.snapshot().pings.is_empty()).then_some(())).unwrap();
        let pings = ben.view()["pings"].clone();
        assert_eq!(pings.as_array().unwrap().len(), 1, "{pings}");
        assert_eq!(pings[0]["via"], "folder");
        assert_eq!(ana.view()["pings"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_captured_live_message_dropped_in_the_folder_leaves_every_feed_intact() {
        let w = world();
        let ben = admitted(&w, "ben");
        let ana_keys = w.ana.device.ctx().keystore.load(&w.team).unwrap().unwrap();
        let ben_keys = ben.device.ctx().keystore.load(&w.team).unwrap().unwrap();
        let captured =
            LiveMessage::sign(&w.team, live::now_ms(), json!({"t": "presence"}), &ana_keys)
                .unwrap();
        let sealed = gurgeh_feed::seal::seal(
            &serde_json::to_vec(&captured).unwrap(),
            &[
                ana_keys.public().recipient().unwrap(),
                ben_keys.public().recipient().unwrap(),
            ],
        )
        .unwrap();
        let carrier = Carrier::new(&w.ana.device.carrier, &w.team).unwrap();
        let feed = carrier
            .root()
            .join("feeds")
            .join(ana_keys.public().device_id.replace(':', "-"));
        std::fs::create_dir_all(&feed).unwrap();
        std::fs::write(feed.join("000000000000-00000000.age"), sealed).unwrap();
        let room = ben.view();
        assert_eq!(
            room["members"].as_array().unwrap().len(),
            2,
            "roster survives"
        );
        w.ana.refresh();
        w.ana.ok("comment", &json!({"text": "still writing"}));
        assert_eq!(ben.view()["comments"][0]["text"], "still writing");
    }

    fn syncthing_stand_in(rt: &tokio::runtime::Runtime, own: &str) -> wiremock::MockServer {
        use wiremock::matchers::{method, path, path_regex};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/rest/system/status"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"myID": own})))
                .mount(&server)
                .await;
            Mock::given(method("PUT"))
                .and(path_regex("^/rest/config/devices/"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/rest/config/folders/"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
            Mock::given(method("PUT"))
                .and(path_regex("^/rest/config/folders/"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            server
        })
    }

    fn folder_puts(
        rt: &tokio::runtime::Runtime,
        server: &wiremock::MockServer,
    ) -> Vec<(String, Value)> {
        rt.block_on(server.received_requests())
            .unwrap()
            .iter()
            .filter(|r| {
                r.method.as_str() == "PUT" && r.url.path().starts_with("/rest/config/folders/")
            })
            .map(|r| {
                let id = r.url.path().rsplit('/').next().unwrap().to_owned();
                (id, serde_json::from_slice(&r.body).unwrap())
            })
            .collect()
    }

    fn shared_folder(
        rt: &tokio::runtime::Runtime,
        server: &wiremock::MockServer,
        id: &str,
    ) -> Value {
        folder_puts(rt, server)
            .into_iter()
            .find(|(folder, _)| folder == id)
            .unwrap_or_else(|| panic!("{id} was not shared"))
            .1
    }

    /// What a real Syncthing does with a stranger: it lists the device as
    /// pending and offers nothing until the device is added to its config.
    #[derive(Default)]
    struct Knocks {
        knocking: Vec<(String, String)>,
        added: std::collections::BTreeSet<String>,
    }

    fn knock(
        rt: &tokio::runtime::Runtime,
        server: &wiremock::MockServer,
        knocks: &Arc<std::sync::Mutex<Knocks>>,
    ) {
        use wiremock::matchers::{method, path, path_regex};
        use wiremock::{Mock, ResponseTemplate};
        let state = Arc::clone(knocks);
        let devices = move |_: &wiremock::Request| {
            let k = state.lock().unwrap();
            let pending: serde_json::Map<String, Value> = k
                .knocking
                .iter()
                .filter(|(d, _)| !k.added.contains(d))
                .map(|(d, _)| (d.clone(), json!({})))
                .collect();
            ResponseTemplate::new(200).set_body_json(pending)
        };
        let state = Arc::clone(knocks);
        let folders = move |_: &wiremock::Request| {
            let k = state.lock().unwrap();
            let mut offers = serde_json::Map::new();
            for (device, folder) in k.knocking.iter().filter(|(d, _)| k.added.contains(d)) {
                let entry = offers
                    .entry(folder.clone())
                    .or_insert_with(|| json!({"offeredBy": {}}));
                entry["offeredBy"][device] = json!({"label": folder});
            }
            ResponseTemplate::new(200).set_body_json(offers)
        };
        let state = Arc::clone(knocks);
        let add = move |r: &wiremock::Request| {
            let id = r.url.path().rsplit('/').next().unwrap().to_owned();
            state.lock().unwrap().added.insert(id);
            ResponseTemplate::new(200)
        };
        rt.block_on(async {
            for mock in [
                Mock::given(method("GET"))
                    .and(path("/rest/cluster/pending/devices"))
                    .respond_with(devices)
                    .with_priority(1),
                Mock::given(method("GET"))
                    .and(path("/rest/cluster/pending/folders"))
                    .respond_with(folders)
                    .with_priority(1),
                Mock::given(method("PUT"))
                    .and(path_regex("^/rest/config/devices/"))
                    .respond_with(add)
                    .with_priority(1),
                Mock::given(method("DELETE"))
                    .and(path_regex("^/rest/config/devices/"))
                    .respond_with(ResponseTemplate::new(200)),
            ] {
                mock.mount(server).await;
            }
        });
    }

    const ANA_ST: &str = "MFZWI3D-BONSGYC-YLTMRWG-C43ENR5-QXGZDMM-FZWI3DP-BONSGYY-LTMRWAD";
    const BEN_ST: &str = "P56IOI7-MZJNU2Y-IQGDREY-DM2MGTI-MGL3BXN-PQ6W5BM-TBBZ4TJ-XZWICQ2";
    const CY_ST: &str = "TXWRMMP-JZWZ4SB-SEYAE2B-HQAOZGF-2DK4Z3F-LKZ4OGL-MYQ7K5U-2CXXJWQ";

    fn requests_to(
        rt: &tokio::runtime::Runtime,
        server: &wiremock::MockServer,
        method: &str,
        prefix: &str,
    ) -> usize {
        rt.block_on(server.received_requests())
            .unwrap()
            .iter()
            .filter(|r| r.method.as_str() == method && r.url.path().starts_with(prefix))
            .count()
    }

    /// A host with a Syncthing stand-in whose stranger `BEN_ST` knocks and then
    /// offers `offered`.
    fn pairing_world(
        rt: &tokio::runtime::Runtime,
        offered: Option<&str>,
    ) -> (World, wiremock::MockServer, Arc<std::sync::Mutex<Knocks>>) {
        let st = syncthing_stand_in(rt, ANA_ST);
        let w = world_with(None, Some(Syncthing::new(&st.uri(), "k")));
        let knocks = Arc::new(std::sync::Mutex::new(Knocks::default()));
        let folder = offered.map_or_else(|| syncthing::join_folder_id(&w.team), str::to_owned);
        knocks
            .lock()
            .unwrap()
            .knocking
            .push((BEN_ST.to_owned(), folder));
        knock(rt, &st, &knocks);
        (w, st, knocks)
    }

    #[test]
    fn a_knocking_device_is_added_and_paired_only_while_an_invite_is_open() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (w, st, _) = pairing_world(&rt, None);
        w.ana.refresh();
        assert_eq!(requests_to(&rt, &st, "PUT", "/rest/config/devices/"), 0);

        let invite = w.ana.ok("invite", &json!({"name": "ben"}));
        w.ana.refresh();
        assert_ne!(requests_to(&rt, &st, "PUT", "/rest/config/devices/"), 0);
        let join_id = syncthing::join_folder_id(&w.team);
        assert_eq!(
            shared_folder(&rt, &st, &join_id)["devices"],
            json!([{"deviceID": ANA_ST}, {"deviceID": BEN_ST}])
        );
        assert!(
            folder_puts(&rt, &st)
                .iter()
                .all(|(id, _)| *id != syncthing::folder_id(&w.team)),
            "a newcomer is paired into the join folder only, never the team folder"
        );

        let ben_st = syncthing_stand_in(&rt, BEN_ST);
        let ben = device(w.dir.path(), "ben").node(
            &w.team,
            None,
            Some(Syncthing::new(&ben_st.uri(), "k")),
        );
        let carrier = w.dir.path().join("carrier");
        let joined = ben.ok(
            "join",
            &json!({"token": invite["token"], "carrier": carrier.to_string_lossy()}),
        );
        let request = w.ana.ok("requests", &json!({}))[0]["device"].clone();
        w.ana.ok(
            "accept",
            &json!({"device": request, "safety_code": joined["safety_code"]}),
        );
        w.ana.refresh();
        assert_eq!(
            shared_folder(&rt, &st, &syncthing::folder_id(&w.team))["devices"],
            json!([{"deviceID": ANA_ST}, {"deviceID": BEN_ST}]),
            "accept shares the team folder with the admitted teammate"
        );
        assert_eq!(
            requests_to(&rt, &st, "DELETE", "/rest/config/devices/"),
            0,
            "an admitted teammate's device stays"
        );
    }

    #[test]
    fn a_knocking_device_offering_another_folder_is_added_but_never_given_the_team_folder() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (w, st, _) = pairing_world(&rt, Some("gurgeh-someone-elses"));
        w.ana.ok("invite", &json!({"name": "ben"}));
        w.ana.refresh();
        assert_ne!(requests_to(&rt, &st, "PUT", "/rest/config/devices/"), 0);
        assert_eq!(requests_to(&rt, &st, "PUT", "/rest/config/folders/"), 0);
    }

    #[test]
    fn a_device_the_window_did_not_add_is_never_given_the_team_folder() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (w, st, knocks) = pairing_world(&rt, Some("gurgeh-someone-elses"));
        let folder = syncthing::join_folder_id(&w.team);
        {
            let mut k = knocks.lock().unwrap();
            k.knocking.push((CY_ST.to_owned(), folder));
            k.added.insert(CY_ST.to_owned());
        }
        w.ana.ok("invite", &json!({"name": "ben"}));
        w.ana.refresh();
        assert_eq!(requests_to(&rt, &st, "PUT", "/rest/config/folders/"), 0);
    }

    fn backdate_invites(ctx: &TeamCtx, team: &str) {
        let invites = ctx
            .layout
            .team_dir(crate::team::team_dir(team).unwrap())
            .join("invites");
        let hours_ago = std::time::SystemTime::now()
            .checked_sub(Duration::from_hours(2))
            .unwrap();
        for file in std::fs::read_dir(invites).unwrap() {
            let file = std::fs::File::options()
                .write(true)
                .open(file.unwrap().path())
                .unwrap();
            file.set_modified(hours_ago).unwrap();
        }
    }

    #[test]
    fn two_teams_on_one_computer_share_one_pairing_record() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (a, st, knocks) = pairing_world(&rt, None);
        let second = Device {
            home: a.ana.device.home.clone(),
            carrier: a.dir.path().join("carrier-b"),
        };
        let cfg_b = crate::team::init(&second.ctx(), "billing", "ana", &second.carrier).unwrap();
        let b = second.node(&cfg_b.team_id, None, Some(Syncthing::new(&st.uri(), "k")));
        knocks
            .lock()
            .unwrap()
            .knocking
            .push((CY_ST.to_owned(), syncthing::join_folder_id(&cfg_b.team_id)));
        knocks.lock().unwrap().knocking.remove(0);
        a.ana.ok("invite", &json!({"name": "ben"}));
        b.ok("invite", &json!({"name": "cy"}));

        a.ana.refresh();
        b.refresh();
        assert_eq!(
            shared_folder(&rt, &st, &syncthing::join_folder_id(&cfg_b.team_id))["id"],
            syncthing::join_folder_id(&cfg_b.team_id),
            "the second team shares its join folder with a device the first team's reader added"
        );

        backdate_invites(&a.ana.device.ctx(), &a.team);
        a.ana.refresh();
        assert_eq!(
            requests_to(&rt, &st, "DELETE", "/rest/config/devices/"),
            0,
            "the second team's invitation is still open"
        );
    }

    #[test]
    fn a_pairing_record_update_waits_for_the_holder_of_the_lock() {
        let w = world();
        let ctx = w.ana.device.ctx();
        let set = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        crate::team::set_paired_syncthing(&ctx, &set(&[ANA_ST])).unwrap();
        let lock = crate::team::lock_paired_syncthing(&ctx).unwrap();
        let home = w.ana.device.home;
        let waiting = std::thread::spawn(move || Room::keep_paired(&ctx_at(&home), ANA_ST));
        #[allow(
            clippy::disallowed_methods,
            reason = "the keep_paired thread must be running and blocked on the lock before the record changes"
        )]
        std::thread::sleep(Duration::from_millis(200));
        crate::team::set_paired_syncthing(&ctx, &set(&[ANA_ST, BEN_ST])).unwrap();
        drop(lock);
        waiting.join().unwrap();
        assert_eq!(crate::team::paired_syncthing(&ctx).unwrap(), set(&[BEN_ST]));
    }

    #[cfg(unix)]
    #[test]
    fn an_unchanged_pairing_record_is_not_rewritten() {
        use std::os::unix::fs::MetadataExt;
        let w = world();
        let ctx = w.ana.device.ctx();
        let record = std::iter::once(BEN_ST.to_owned()).collect();
        crate::team::set_paired_syncthing(&ctx, &record).unwrap();
        let file = ctx.layout.root().join("syncthing-paired.json");
        let written = std::fs::metadata(&file).unwrap().ino();
        crate::team::set_paired_syncthing(&ctx, &record).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().ino(), written);
    }

    #[test]
    fn devices_the_window_added_are_removed_when_no_invite_is_open_any_more() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (w, st, _) = pairing_world(&rt, None);
        w.ana.ok("invite", &json!({"name": "ben"}));
        w.ana.refresh();
        assert_eq!(requests_to(&rt, &st, "DELETE", "/rest/config/devices/"), 0);

        let ctx = w.ana.device.ctx();
        let gets_of = |id: &str| {
            rt.block_on(st.received_requests())
                .unwrap()
                .iter()
                .filter(|r| {
                    r.method.as_str() == "GET"
                        && r.url.path() == format!("/rest/config/folders/{id}")
                })
                .count()
        };
        let ids = [
            syncthing::folder_id(&w.team),
            syncthing::join_folder_id(&w.team),
        ];
        let before = ids.clone().map(|id| gets_of(&id));
        backdate_invites(&ctx, &w.team);
        w.ana.refresh();
        assert_eq!(requests_to(&rt, &st, "DELETE", "/rest/config/devices/"), 1);
        for (id, was) in ids.iter().zip(before) {
            assert_eq!(
                gets_of(id),
                was + 1,
                "the removed device is unshared from folder {id}"
            );
        }
        w.ana.refresh();
        assert_eq!(
            requests_to(&rt, &st, "DELETE", "/rest/config/devices/"),
            1,
            "removed once"
        );
    }

    #[test]
    fn accepting_one_teammate_leaves_the_pairing_open_for_another_invite() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (w, st, knocks) = pairing_world(&rt, None);
        let ben_invite = w.ana.ok("invite", &json!({"name": "ben"}));
        w.ana.ok("invite", &json!({"name": "cy"}));
        w.ana.refresh();

        let ben_st = syncthing_stand_in(&rt, BEN_ST);
        let ben = device(w.dir.path(), "ben").node(
            &w.team,
            None,
            Some(Syncthing::new(&ben_st.uri(), "k")),
        );
        let carrier = w.dir.path().join("carrier");
        let joined = ben.ok(
            "join",
            &json!({"token": ben_invite["token"], "carrier": carrier.to_string_lossy()}),
        );
        let request = w.ana.ok("requests", &json!({}))[0]["device"].clone();
        w.ana.ok(
            "accept",
            &json!({"device": request, "safety_code": joined["safety_code"]}),
        );

        let folder = syncthing::join_folder_id(&w.team);
        knocks
            .lock()
            .unwrap()
            .knocking
            .push((CY_ST.to_owned(), folder));
        w.ana.refresh();
        assert!(knocks.lock().unwrap().added.contains(CY_ST));
        assert_eq!(requests_to(&rt, &st, "DELETE", "/rest/config/devices/"), 0);
    }

    #[test]
    fn accepting_and_joining_share_only_this_teams_folder_with_a_one_second_watch() {
        const ANA: &str = "MFZWI3D-BONSGYC-YLTMRWG-C43ENR5-QXGZDMM-FZWI3DP-BONSGYY-LTMRWAD";
        const BEN: &str = "P56IOI7-MZJNU2Y-IQGDREY-DM2MGTI-MGL3BXN-PQ6W5BM-TBBZ4TJ-XZWICQ2";
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ana_st = syncthing_stand_in(&rt, ANA);
        let ben_st = syncthing_stand_in(&rt, BEN);
        let w = world_with(None, Some(Syncthing::new(&ana_st.uri(), "k")));
        let (_ben, id, code) = joined(&w, "ben", Some(Syncthing::new(&ben_st.uri(), "k")));
        let answer = w
            .ana
            .ok("accept", &json!({"device": id, "safety_code": code}));
        assert_eq!(answer["syncthing"], "shared");

        let carrier = Carrier::new(
            &std::fs::canonicalize(&w.ana.device.carrier).unwrap(),
            &w.team,
        )
        .unwrap();
        let team_folder = carrier.root().to_string_lossy().into_owned();
        assert_ne!(team_folder, w.ana.device.carrier.to_string_lossy());
        let host_side = shared_folder(&rt, &ana_st, &syncthing::folder_id(&w.team));
        assert_eq!(host_side["path"], team_folder);
        assert_eq!(host_side["fsWatcherDelayS"], 1);
        assert_eq!(
            host_side["devices"],
            json!([{"deviceID": ANA}, {"deviceID": BEN}])
        );
        let joiner_team = shared_folder(&rt, &ben_st, &syncthing::folder_id(&w.team));
        assert_eq!(joiner_team["path"], team_folder);
        assert_eq!(
            joiner_team["devices"],
            json!([{"deviceID": BEN}, {"deviceID": ANA}])
        );
        let joiner_join = shared_folder(&rt, &ben_st, &syncthing::join_folder_id(&w.team));
        assert_eq!(
            joiner_join["path"],
            carrier.join_root().to_string_lossy().into_owned()
        );
    }
}
