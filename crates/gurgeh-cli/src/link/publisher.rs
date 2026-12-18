//! The publisher: follows Infinitary's task changes for one project and
//! appends the cleaned bulletin and logbook entries to the team feed.
//! Sessions are never published here; `share::append` accepts no other kinds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use gurgeh_feed::canonical::sha256_prefixed;
use gurgeh_feed::entry::kind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::acl::{project, Detail};
use super::clean::Cleaner;
use crate::team::{load_config, team_dir, TeamCtx};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What the publisher needs from `infinitary-axi`; a fake stands in for tests.
pub trait Axi {
    /// Pushes on `channels` after `cursor`, waiting up to `wait_secs`; other channels are not returned.
    fn watch(&self, channels: &[&str], cursor: Option<&str>, wait_secs: u32) -> Result<Value>;
    /// Infinitary reads a task by its id, not its key.
    fn detail(&self, id: &str) -> Result<Value>;
    fn board(&self) -> Result<Value>;
}

#[derive(Debug)]
pub struct CommandAxi {
    pub program: PathBuf,
}

/// Infinitary pushes the whole board on `inf:tasks`, not a delta, when rows vanish or the record resets.
const WATCHED: [&str; 2] = ["inf:tasks:delta", "inf:tasks"];

fn watch_args(channels: &[&str], cursor: Option<&str>, wait_secs: u32) -> Vec<String> {
    let mut args: Vec<String> = [
        "watch",
        "--json",
        "--channel",
        &channels.join(","),
        "--for",
        &wait_secs.to_string(),
    ]
    .map(str::to_owned)
    .into();
    if let Some(cursor) = cursor {
        args.extend(["--after".to_owned(), cursor.to_owned()]);
    }
    args
}

impl CommandAxi {
    fn run<S: AsRef<std::ffi::OsStr>>(&self, args: &[S]) -> Result<Value> {
        let output = Command::new(&self.program).args(args).output()?;
        if !output.status.success() {
            return Err(format!(
                "{} {} failed: {}",
                self.program.display(),
                args.first()
                    .map(|a| a.as_ref().to_string_lossy())
                    .unwrap_or_default(),
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

impl Axi for CommandAxi {
    fn watch(&self, channels: &[&str], cursor: Option<&str>, wait_secs: u32) -> Result<Value> {
        self.run(&watch_args(channels, cursor, wait_secs))
    }

    fn detail(&self, id: &str) -> Result<Value> {
        self.run(&["api", "inf:tasks:detail", id, "--string", "--json"])
            .map(|answer| answer.get("value").cloned().unwrap_or(Value::Null))
    }

    fn board(&self) -> Result<Value> {
        self.run(&["api", "inf:tasks:board", "--json"])
            .map(|answer| answer.get("value").cloned().unwrap_or(Value::Null))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TaskState {
    bulletin: String,
    logbook: BTreeSet<String>,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub bulletins: u64,
    pub logbook: u64,
    pub withheld_goal_tasks: BTreeSet<String>,
    /// Entries refused on the task's latest read, by task key.
    pub refused: BTreeMap<String, usize>,
    pub tasks_without_board_item: BTreeSet<String>,
    pub tasks_with_board_item: BTreeSet<String>,
    pub bulletin_only_tasks: BTreeSet<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    cursor: Option<String>,
    tasks: BTreeMap<String, TaskState>,
    counts: Counts,
}

#[derive(Debug)]
pub struct Publisher<'a, A: Axi> {
    ctx: &'a TeamCtx,
    team_id: String,
    who: String,
    project: String,
    project_ids: BTreeSet<String>,
    cleaner: Cleaner,
    axi: A,
    state_path: PathBuf,
    state: State,
}

fn digest(value: &Value) -> String {
    sha256_prefixed(value.to_string().as_bytes())
}

fn save_state(path: &Path, state: &State) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or("state path has no folder")?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec_pretty(state)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

impl<'a, A: Axi> Publisher<'a, A> {
    /// `project` is the trial project's key, name or id; nothing else is followed.
    pub fn new(
        ctx: &'a TeamCtx,
        team_id: &str,
        project: &str,
        cleaner: Cleaner,
        axi: A,
    ) -> Result<Self> {
        let cfg = load_config(ctx, team_id)?;
        let state_path = ctx
            .layout
            .team_dir(team_dir(team_id)?)
            .join("infinitary-publisher.json");
        let state = match std::fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            ctx,
            team_id: team_id.to_owned(),
            who: cfg.member_name,
            project: project.to_owned(),
            project_ids: BTreeSet::from([project.to_owned()]),
            cleaner,
            axi,
            state_path,
            state,
        })
    }

    pub fn counts(&self) -> &Counts {
        &self.state.counts
    }

    fn learn_projects(&mut self, projects: &Value) {
        for row in projects.as_array().into_iter().flatten() {
            let field = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default();
            let id = field("id");
            let matches = [id, field("key"), field("name")]
                .iter()
                .any(|v| v.eq_ignore_ascii_case(&self.project));
            if matches && !id.is_empty() {
                self.project_ids.insert(id.to_owned());
            }
        }
    }

    /// Ids of the rows in the trial project; Infinitary reads a task by id.
    fn task_ids(&mut self, payload: &Value, rows: &str) -> Vec<String> {
        if let Some(projects) = payload.get("projects") {
            self.learn_projects(projects);
        }
        let ids: BTreeSet<String> = payload
            .get(rows)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| {
                let project = row
                    .get("projectId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.project_ids.contains(project)
            })
            .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        ids.into_iter().collect()
    }

    /// True when the board no longer lists the task, so an unreadable record is no failure.
    fn task_gone(&self, id: &str) -> bool {
        self.axi.board().is_ok_and(|board| {
            !board
                .get("tasks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|row| row.get("id").and_then(Value::as_str) == Some(id))
        })
    }

    /// Publish what changed for one task; returns how many entries were appended.
    pub fn publish_task(&mut self, id: &str) -> Result<usize> {
        let value = match self.axi.detail(id) {
            Ok(value) => value,
            Err(_) if self.task_gone(id) => return Ok(0),
            Err(error) => return Err(error),
        };
        let detail: Detail = serde_json::from_value(value)?;
        if !self.project_ids.contains(&detail.project_id) {
            return Ok(0);
        }
        let projection = project(&detail, &self.who, &self.cleaner);
        let counts = &mut self.state.counts;
        let key = &detail.key;
        counts.refused.insert(key.clone(), projection.refused.len());
        counts.refused.retain(|_, n| *n > 0);
        let (into, out_of) = if projection.board_item.is_some() {
            (
                &mut counts.tasks_with_board_item,
                &mut counts.tasks_without_board_item,
            )
        } else {
            (
                &mut counts.tasks_without_board_item,
                &mut counts.tasks_with_board_item,
            )
        };
        into.insert(key.clone());
        out_of.remove(key);
        for (set, held) in [
            (&mut counts.withheld_goal_tasks, projection.goal_withheld),
            (&mut counts.bulletin_only_tasks, projection.bulletin_only),
        ] {
            if held {
                set.insert(key.clone());
            } else {
                set.remove(key);
            }
        }
        let mut published = 0_usize;
        if let Some(bulletin) = projection.bulletin {
            let hash = digest(&bulletin);
            let seen = self.state.tasks.entry(detail.key.clone()).or_default();
            if seen.bulletin != hash {
                crate::share::append(self.ctx, &self.team_id, kind::BULLETIN, bulletin)?;
                self.state.counts.bulletins = self.state.counts.bulletins.saturating_add(1);
                self.state
                    .tasks
                    .entry(detail.key.clone())
                    .or_default()
                    .bulletin = hash;
                save_state(&self.state_path, &self.state)?;
                published = published.saturating_add(1);
            }
        }
        for item in projection.logbook {
            let seen = self.state.tasks.entry(detail.key.clone()).or_default();
            if seen.logbook.contains(&item.id) {
                continue;
            }
            let mut body = item.body;
            if let Some(fields) = body.as_object_mut() {
                fields.insert("item".to_owned(), Value::String(item.id.clone()));
            }
            crate::share::append(self.ctx, &self.team_id, kind::LOGBOOK, body)?;
            self.state.counts.logbook = self.state.counts.logbook.saturating_add(1);
            self.state
                .tasks
                .entry(detail.key.clone())
                .or_default()
                .logbook
                .insert(item.id);
            save_state(&self.state_path, &self.state)?;
            published = published.saturating_add(1);
        }
        save_state(&self.state_path, &self.state)?;
        Ok(published)
    }

    /// Publish every trial-project task already on the board.
    pub fn catch_up(&mut self) -> Result<usize> {
        let board = self.axi.board()?;
        let ids = self.task_ids(&board, "tasks");
        let mut published = 0_usize;
        for id in ids {
            published = published.saturating_add(self.publish_task(&id)?);
        }
        Ok(published)
    }

    /// Wait for one batch of changes and publish them; returns entries appended.
    pub fn follow_once(&mut self, wait_secs: u32) -> Result<usize> {
        let answer = self
            .axi
            .watch(&WATCHED, self.state.cursor.as_deref(), wait_secs)?;
        let mut ids = BTreeSet::new();
        let reloaded = answer.get("reloaded").and_then(Value::as_bool) == Some(true);
        for change in answer
            .get("changes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let rows = match change.get("channel").and_then(Value::as_str) {
                Some("inf:tasks") => "tasks",
                _ => "upserts",
            };
            if let Some(payload) = change.get("payload") {
                ids.extend(self.task_ids(payload, rows));
            }
        }
        let mut published: usize = if reloaded { self.catch_up()? } else { 0 };
        for id in ids {
            published = published.saturating_add(self.publish_task(&id)?);
        }
        if let Some(cursor) = answer.get("cursor").and_then(Value::as_str) {
            self.state.cursor = Some(cursor.to_owned());
        }
        save_state(&self.state_path, &self.state)?;
        Ok(published)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use gurgeh_storage::StorageLayout;
    use serde_json::json;

    use super::*;
    use crate::keystore::FileKeyStore;
    use crate::link::model::Model;

    #[derive(Default)]
    struct FakeAxi {
        board: Value,
        details: BTreeMap<String, Value>,
        pushes: Mutex<VecDeque<Value>>,
        detail_calls: Mutex<Vec<String>>,
    }

    /// Answers like Infinitary: a task is read by id, and a key finds nothing.
    impl Axi for &FakeAxi {
        fn watch(&self, channels: &[&str], _cursor: Option<&str>, _wait: u32) -> Result<Value> {
            let mut answer = self
                .pushes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(json!({"changes": []}));
            if let Some(changes) = answer["changes"].as_array_mut() {
                changes.retain(|c| channels.contains(&c["channel"].as_str().unwrap_or_default()));
            }
            Ok(answer)
        }
        fn detail(&self, id: &str) -> Result<Value> {
            self.detail_calls.lock().unwrap().push(id.to_owned());
            self.details
                .get(id)
                .cloned()
                .ok_or_else(|| "no such task".into())
        }
        fn board(&self) -> Result<Value> {
            Ok(self.board.clone())
        }
    }

    const LIST: &str = r#"{"computers": ["Studio Mac"], "accounts": [], "signIns": [],
        "customers": ["Acme Mutual"], "customerRepos": [], "licenceFileNames": [], "licenceKeyPatterns": []}"#;

    fn setup() -> (tempfile::TempDir, TeamCtx, String) {
        let home = tempfile::tempdir().unwrap();
        let ctx = TeamCtx {
            layout: StorageLayout::new(home.path().join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join("keys"))),
        };
        let cfg = crate::team::init(&ctx, "trial", "ann", &home.path().join("carrier")).unwrap();
        (home, ctx, cfg.team_id)
    }

    fn publisher<'a>(ctx: &'a TeamCtx, team: &str, axi: &'a FakeAxi) -> Publisher<'a, &'a FakeAxi> {
        Publisher::new(ctx, team, "HED", Cleaner::from_json(LIST).unwrap(), axi).unwrap()
    }

    fn task(key: &str, project: &str, goal: &str, status: &str) -> Value {
        json!({"key": key, "projectId": project, "title": format!("Work on {key}"), "goal": goal,
               "status": status,
               "events": [{"id": 1, "at": 1, "kind": "report", "text": "progress"}]})
    }

    fn row(key: &str, project: &str) -> Value {
        json!({"id": format!("i-{key}"), "key": key, "projectId": project})
    }

    fn fixture() -> FakeAxi {
        let mut axi = FakeAxi {
            board: json!({
                "projects": [{"id": "p-hed", "key": "HED", "name": "Heirloom"},
                             {"id": "p-oth", "key": "OTH", "name": "Other"}],
                "tasks": [row("EXA-1", "p-hed"), row("EXA-2", "p-hed"), row("OTH-1", "p-oth")],
            }),
            ..FakeAxi::default()
        };
        for (key, project, goal) in [
            ("EXA-1", "p-hed", "Do it https://linear.app/e/issue/EXA-9"),
            ("EXA-2", "p-hed", "No board link"),
            ("OTH-1", "p-oth", "Other project"),
        ] {
            axi.details
                .insert(format!("i-{key}"), task(key, project, goal, "active"));
        }
        axi
    }

    fn published(ctx: &TeamCtx, team: &str) -> Model {
        crate::share::sync(ctx, team).unwrap();
        Model::load(ctx, team).unwrap()
    }

    fn delta(ids: &[(&str, &str)]) -> Value {
        let upserts: Vec<_> = ids.iter().map(|(k, p)| row(k, p)).collect();
        json!({"cursor": "e-7", "changes": [{"channel": "inf:tasks:delta", "payload": {
            "projects": [{"id": "p-hed", "key": "HED", "name": "Heirloom"}], "upserts": upserts}}]})
    }

    #[test]
    fn catch_up_publishes_only_the_trial_project_and_counts_tasks_without_a_board_item() {
        let (_home, ctx, team) = setup();
        let axi = fixture();
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.catch_up().unwrap(), 4);
        assert_eq!(*axi.detail_calls.lock().unwrap(), ["i-EXA-1", "i-EXA-2"]);
        assert_eq!(
            p.counts().tasks_without_board_item,
            BTreeSet::from(["EXA-2".to_owned()])
        );
        assert_eq!(
            p.counts().tasks_with_board_item,
            BTreeSet::from(["EXA-1".to_owned()])
        );
        let now = published(&ctx, &team).team_now();
        assert!(
            now.contains("EXA-1") && now.contains("EXA-2") && !now.contains("OTH-1"),
            "{now}"
        );
        assert!(now.contains("board https://linear.app/e/issue/EXA-9"));
    }

    #[test]
    fn a_task_whose_record_says_another_project_is_never_published() {
        let (_home, ctx, team) = setup();
        let axi = fixture();
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.publish_task("i-OTH-1").unwrap(), 0);
        assert!(!published(&ctx, &team).team_now().contains("OTH-1"));
    }

    #[test]
    fn republishing_an_unchanged_task_appends_nothing() {
        let (_home, ctx, team) = setup();
        let axi = fixture();
        let mut p = publisher(&ctx, &team, &axi);
        p.catch_up().unwrap();
        assert_eq!(p.catch_up().unwrap(), 0);
        assert_eq!(publisher(&ctx, &team, &axi).catch_up().unwrap(), 0);
    }

    #[test]
    fn a_delta_publishes_the_changed_task_and_keeps_the_cursor() {
        let (_home, ctx, team) = setup();
        let first = fixture();
        publisher(&ctx, &team, &first).catch_up().unwrap();
        let mut axi = fixture();
        axi.details.insert(
            "i-EXA-1".into(),
            task(
                "EXA-1",
                "p-hed",
                "Do it https://linear.app/e/issue/EXA-9",
                "done",
            ),
        );
        axi.pushes
            .lock()
            .unwrap()
            .push_back(delta(&[("EXA-1", "p-hed"), ("OTH-1", "p-oth")]));
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.follow_once(0).unwrap(), 1);
        assert_eq!(*axi.detail_calls.lock().unwrap(), ["i-EXA-1"]);
        assert_eq!(p.state.cursor.as_deref(), Some("e-7"));
        assert!(!published(&ctx, &team).team_now().contains("EXA-1"));
    }

    #[test]
    fn the_watch_command_names_both_task_channels_and_the_cursor() {
        assert_eq!(
            watch_args(&WATCHED, Some("e-3"), 25),
            [
                "watch",
                "--json",
                "--channel",
                "inf:tasks:delta,inf:tasks",
                "--for",
                "25",
                "--after",
                "e-3"
            ]
        );
    }

    #[test]
    fn a_whole_board_push_publishes_a_changed_task() {
        let (_home, ctx, team) = setup();
        let first = fixture();
        publisher(&ctx, &team, &first).catch_up().unwrap();
        let mut axi = fixture();
        axi.details.insert(
            "i-EXA-2".into(),
            task("EXA-2", "p-hed", "No board link", "done"),
        );
        axi.pushes
            .lock()
            .unwrap()
            .push_back(json!({"cursor": "e-9", "changes": [
            {"channel": "inf:tasks", "payload": {"projects": axi.board["projects"].clone(),
                "tasks": [row("EXA-2", "p-hed")]}}]}));
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.follow_once(0).unwrap(), 1);
        assert!(!published(&ctx, &team).team_now().contains("EXA-2"));
    }

    #[test]
    fn a_task_removed_from_the_board_is_skipped_but_a_real_read_failure_stops() {
        let (_home, ctx, team) = setup();
        let mut axi = fixture();
        axi.details.remove("i-EXA-2");
        axi.board["tasks"] = json!([row("EXA-1", "p-hed")]);
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.publish_task("i-EXA-2").unwrap(), 0);
        axi.board["tasks"] = json!([row("EXA-1", "p-hed"), row("EXA-2", "p-hed")]);
        let mut p = publisher(&ctx, &team, &axi);
        assert!(p.publish_task("i-EXA-2").is_err());
    }

    #[test]
    fn what_the_licence_list_holds_never_reaches_the_feed_and_counts_do_not_grow_on_re_reads() {
        let (_home, ctx, team) = setup();
        let mut axi = fixture();
        axi.details.insert(
            "i-EXA-1".into(),
            json!({"key": "EXA-1", "projectId": "p-hed",
            "title": "Fix the Acme Mutual import", "goal": "Run on Studio Mac", "status": "active",
            "events": [{"id": 1, "at": 1, "kind": "report", "text": "Tested on Studio Mac"}]}),
        );
        let mut p = publisher(&ctx, &team, &axi);
        p.catch_up().unwrap();
        p.catch_up().unwrap();
        assert_eq!(
            p.counts().refused,
            BTreeMap::from([("EXA-1".to_owned(), 3)])
        );
        let model = published(&ctx, &team);
        let shown = format!(
            "{} {}",
            model.team_now(),
            model.entries_for_board_item("EXA-1")
        );
        assert!(
            !shown.contains("Acme") && !shown.contains("Studio"),
            "{shown}"
        );
        assert!(
            !shown.contains("EXA-1"),
            "a refused task has no bulletin: {shown}"
        );
    }

    #[test]
    fn a_task_that_loses_its_board_item_moves_between_the_counts() {
        let (_home, ctx, team) = setup();
        let first = fixture();
        publisher(&ctx, &team, &first).catch_up().unwrap();
        let mut axi = fixture();
        axi.details.insert(
            "i-EXA-1".into(),
            task("EXA-1", "p-hed", "link removed", "active"),
        );
        let mut p = publisher(&ctx, &team, &axi);
        p.catch_up().unwrap();
        assert!(p.counts().tasks_with_board_item.is_empty());
        assert!(p.counts().tasks_without_board_item.contains("EXA-1"));
    }

    #[test]
    fn a_reloaded_watch_reads_the_board_again() {
        let (_home, ctx, team) = setup();
        let axi = fixture();
        axi.pushes
            .lock()
            .unwrap()
            .push_back(json!({"reloaded": true, "cursor": "n-1", "changes": []}));
        let mut p = publisher(&ctx, &team, &axi);
        assert_eq!(p.follow_once(0).unwrap(), 4);
    }
}
