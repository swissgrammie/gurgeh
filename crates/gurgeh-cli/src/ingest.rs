use std::path::Path;

use gurgeh_reader::{
    group_sessions_into_prompts, group_sessions_into_runs, merge_jj_into_sessions,
    parse_jsonl_file, JjStatus,
};
use gurgeh_storage::{LocalStore, SessionStore};

pub struct IngestResult {
    pub sessions: u32,
    pub runs: u32,
    pub prompts: u32,
    pub unexplained: u32,
    /// What the jj probe found for this project — the honest name for the
    /// snapshot-detail degradation (jj-less golden path). Not available ⇒
    /// sessions carry no per-turn jj snapshots.
    pub jj_status: JjStatus,
}

/// What single-session ingest did (the Stop-hook path).
#[derive(Debug)]
pub struct IngestOutcome {
    /// Store id (UUIDv5) of the ingested session.
    pub session_id: uuid::Uuid,
    /// Runs saved after regrouping this session with its stored siblings.
    pub runs: u32,
    /// Prompts saved after regrouping.
    pub prompts: u32,
    /// Hook-spool events that matched transcript tool calls (0 when no spool).
    pub hook_events_matched: usize,
    /// Correlation-eligible spool events that matched nothing.
    pub hook_events_unmatched: usize,
    /// What the jj probe found (see [`IngestResult::jj_status`]). The hook
    /// handler stays silent about it — hooks never print — but the fact is
    /// carried so callers can surface it.
    pub jj_status: JjStatus,
}

/// The one-line jj-less nudge for an interactive ingest invocation, or
/// `None` when every probed project had jj. Rate limit: this is called once
/// per invocation with ALL probed statuses, so the nudge is printed at most
/// once — never once per session or per project. A missing binary
/// (installable) outranks a repo that merely lacks a jj workspace.
///
/// Callers must print this to STDERR and only from interactive commands —
/// the Stop-hook ingest path is silent by contract.
pub fn jj_degradation_notice(statuses: &[JjStatus]) -> Option<String> {
    const LOST_AND_KEPT: &str = "snapshot-level detail (per-turn diffs in the dashboard, \
         per-task commit splitting) is unavailable; you still get prompts, observed outcomes, \
         review states, and unexplained-change detection from the transcript";
    if statuses.contains(&JjStatus::BinaryMissing) {
        Some(format!(
            "note: jj not found — {LOST_AND_KEPT}. Install jj: \
             https://jj-vcs.github.io/jj/latest/install-and-setup/"
        ))
    } else if statuses.contains(&JjStatus::NotAJjRepo) {
        Some(format!(
            "note: no jj workspace in this repo — {LOST_AND_KEPT}. Enable it: \
             run `jj git init --colocate` in the repo."
        ))
    } else {
        None
    }
}

/// Ingest ONE transcript file — the synchronous Stop-hook path (design
/// §Single-session ingest): parse the transcript, merge jj changes, merge the
/// session's hook-event spool from `events_dir`, regroup the session's
/// runs/prompts against the already-stored sibling sessions of the same
/// project, and save through the review-preserving save paths.
///
/// Never writes to stdout (callers include the hook handler, where stdout is
/// interpreted by Claude Code).
pub fn ingest_session_file(
    store: &LocalStore,
    transcript_path: &Path,
    events_dir: &Path,
) -> Result<IngestOutcome, Box<dyn std::error::Error>> {
    // Project identity comes from the transcript itself (its `cwd` field) —
    // exactly how `gurgeh ingest --all` derives it — so the session's UUIDv5
    // id matches the batch-ingest derivation AND the spool file key.
    let project_path = extract_cwd_from_transcript(transcript_path).ok_or_else(|| {
        format!(
            "no cwd field found in transcript {}",
            transcript_path.display()
        )
    })?;

    let mut session = parse_jsonl_file(transcript_path, &project_path)?;
    if session.source_session_id.is_empty() {
        return Err(format!(
            "transcript {} has no session records",
            transcript_path.display()
        )
        .into());
    }

    // Merge jj changes (graceful no-op when jj isn't available; the status
    // is carried in the outcome so the degradation is named, not silent).
    let jj_status = merge_jj_into_sessions(std::slice::from_mut(&mut session), &project_path);

    // Merge the hook-event spool. A missing spool file means hooks never fired
    // for this session — skip the merge entirely so the result is
    // byte-identical to pre-hooks ingest (no empty summary in source_meta).
    let spool_path = events_dir.join(format!("{}.jsonl", session.id));
    let mut hook_events_matched = 0;
    let mut hook_events_unmatched = 0;
    if spool_path.exists() {
        let spool = gurgeh_reader::read_spool(&spool_path);
        let report = gurgeh_reader::merge_hook_events(&mut session, &spool);
        hook_events_matched = report.matched;
        hook_events_unmatched = report.unmatched;
    }

    // Regroup this session's runs/prompts against the already-stored sibling
    // sessions of the same project. Grouping is a whole-project function
    // (Ralph loops and teams span sessions), and run/prompt ids are
    // deterministic over their session-id sets, so regrouping the same
    // sessions is idempotent and the review-preserving save paths keep any
    // existing review decisions.
    // Serialize the load→regroup→save→prune critical section per project:
    // without this, a concurrent Stop hook that listed siblings before we
    // saved would compute its "live set" without our session and PRUNE our
    // freshly saved run/prompt (orphaning the session on the dashboard).
    // The guard's file lock releases when it drops — including on panic.
    let _lock = acquire_project_ingest_lock(store, &project_path)?;

    let sibling_entries = store.list_sessions(gurgeh_storage::SessionFilter {
        project_path: Some(project_path.clone()),
        ..Default::default()
    })?;
    let mut sessions = Vec::with_capacity(sibling_entries.len() + 1);
    for entry in sibling_entries {
        if entry.id == session.id {
            continue; // the fresh parse replaces the stored copy
        }
        match store.get_session(entry.id)? {
            Some(sibling) => sessions.push(sibling),
            // Indexed but unreadable sibling: regrouping without it would
            // silently narrow any prompt spanning it (and prune the wider,
            // possibly-approved one). A damaged store needs a human, not a
            // guess.
            None => {
                return Err(format!(
                    "session {} is in the index but its session file is missing or unreadable; \
                     aborting regroup to avoid narrowing spanning prompts — \
                     run `gurgeh ingest` to rebuild after investigating",
                    entry.id
                )
                .into())
            }
        }
    }
    // Grouping only mutates run_id/prompt_id on sessions. Record the
    // siblings' assignments as loaded so only genuinely re-assigned siblings
    // are re-saved — re-writing unchanged siblings from possibly-stale
    // in-memory copies is a clobber window when two Stop hooks from the same
    // project run concurrently.
    let prior_assignment: std::collections::HashMap<
        uuid::Uuid,
        (Option<uuid::Uuid>, Option<uuid::Uuid>),
    > = sessions
        .iter()
        .map(|s| (s.id, (s.run_id, s.prompt_id)))
        .collect();
    let session_id = session.id;
    sessions.push(session);
    sessions.sort_by_key(|s| s.started_at);

    let runs = group_sessions_into_runs(&mut sessions, &project_path);
    let prompts = group_sessions_into_prompts(&mut sessions, &project_path);

    for s in &sessions {
        let assignment_changed = prior_assignment
            .get(&s.id)
            .is_none_or(|&(run_id, prompt_id)| run_id != s.run_id || prompt_id != s.prompt_id);
        if s.id == session_id || assignment_changed {
            store.save_session(s)?;
        }
    }
    for run in &runs {
        store.save_run(run)?;
    }
    for prompt in &prompts {
        store.save_prompt(prompt)?;
    }
    prune_stale_groupings(store, &project_path, &runs, &prompts)?;

    Ok(IngestOutcome {
        session_id,
        runs: runs.len() as u32,
        prompts: prompts.len() as u32,
        hook_events_matched,
        hook_events_unmatched,
        jj_status,
    })
}

/// Take the project's advisory ingest lock (blocking). The returned file
/// holds an exclusive OS lock released when it drops; hook-level timeouts
/// are the backstop against a wedged holder.
fn acquire_project_ingest_lock(
    store: &LocalStore,
    project_path: &str,
) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let ph = gurgeh_storage::project_hash(project_path);
    let path = store.layout().ingest_lock_path(&ph);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    file.lock()?;
    Ok(file)
}

/// Delete this project's stored runs/prompts whose deterministic ids the
/// regroup no longer produces. Run/prompt ids are UUIDv5 over their
/// session-id SET, so when sessions regroup into a different set (a Ralph
/// loop growing by one iteration), the old ids become stale duplicates —
/// worse, a stale prompt keeps its review state while the live one sits
/// pending. Regrouping is whole-project, so the freshly produced sets are
/// the complete live sets for the project.
fn prune_stale_groupings(
    store: &LocalStore,
    project_path: &str,
    runs: &[gurgeh_schema::Run],
    prompts: &[gurgeh_schema::Prompt],
) -> Result<(), Box<dyn std::error::Error>> {
    let live_runs: std::collections::HashSet<uuid::Uuid> = runs.iter().map(|r| r.id).collect();
    let live_prompts: std::collections::HashSet<uuid::Uuid> =
        prompts.iter().map(|p| p.id).collect();

    for entry in store.list_runs(gurgeh_storage::RunFilter {
        project_path: Some(project_path.to_string()),
        ..Default::default()
    })? {
        if !live_runs.contains(&entry.id) {
            store.delete_run(project_path, entry.id)?;
        }
    }
    for entry in store.list_prompts(gurgeh_storage::PromptFilter {
        project_path: Some(project_path.to_string()),
        ..Default::default()
    })? {
        if !live_prompts.contains(&entry.id) {
            store.delete_prompt(project_path, entry.id)?;
        }
    }
    Ok(())
}

/// First `cwd` value found in the transcript's JSONL records (scans the whole
/// file; unparseable lines are skipped, mirroring the parser's tolerance).
fn extract_cwd_from_transcript(path: &Path) -> Option<String> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::new(file);
    for line in reader.lines().map_while(|l| l.ok()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()) {
                return Some(cwd.to_string());
            }
        }
    }
    None
}

/// Ingest all JSONL files from a Claude Code project directory.
///
/// `events_dir` is the hook-event spool directory (`~/.gurgeh/events` in
/// production): each parsed session's spool is merged exactly as the
/// Stop-hook path does, so a batch re-ingest can never regress observed
/// exit codes back to inferred ones.
pub fn ingest_project(
    store: &LocalStore,
    project_path: &str,
    project_dir: &Path,
    events_dir: &Path,
) -> Result<IngestResult, Box<dyn std::error::Error>> {
    let mut sessions = Vec::new();

    // The lock must cover everything from file discovery onward: the parsed
    // file set becomes the prune live-set, so a session whose Stop-hook
    // ingest lands between our parse and our prune would otherwise be
    // pruned into an orphan.
    let _lock = acquire_project_ingest_lock(store, project_path)?;

    // Find all .jsonl files
    let jsonl_files = find_jsonl_files(project_dir)?;
    if jsonl_files.is_empty() {
        return Ok(IngestResult {
            sessions: 0,
            runs: 0,
            prompts: 0,
            unexplained: 0,
            jj_status: gurgeh_reader::jj_status(project_path),
        });
    }

    // Parse each JSONL file into a Session, merging its hook-event spool
    // (observed execution facts) exactly like the Stop-hook path.
    for path in &jsonl_files {
        match parse_jsonl_file(path, project_path) {
            Ok(mut session) => {
                if !session.source_session_id.is_empty() {
                    let spool_path = events_dir.join(format!("{}.jsonl", session.id));
                    if spool_path.exists() {
                        let spool = gurgeh_reader::read_spool(&spool_path);
                        gurgeh_reader::merge_hook_events(&mut session, &spool);
                    }
                    sessions.push(session);
                }
            }
            Err(e) => {
                eprintln!("  Warning: skipping {}: {}", path.display(), e);
            }
        }
    }

    if sessions.is_empty() {
        return Ok(IngestResult {
            sessions: 0,
            runs: 0,
            prompts: 0,
            unexplained: 0,
            jj_status: gurgeh_reader::jj_status(project_path),
        });
    }

    // Sort by start time
    sessions.sort_by_key(|s| s.started_at);

    // Merge jj changes into sessions (extracts commits from jj history).
    // The probe status is carried in the result: the jj-less degradation
    // must be nameable by the caller, never silent.
    let jj_status = merge_jj_into_sessions(&mut sessions, project_path);

    // Group into runs
    let runs = group_sessions_into_runs(&mut sessions, project_path);

    // v2: Also create prompts
    let prompts = group_sessions_into_prompts(&mut sessions, project_path);

    let session_count = sessions.len() as u32;
    let run_count = runs.len() as u32;
    let prompt_count = prompts.len() as u32;
    let unexplained_count: u32 = runs.iter().map(|r| r.unexplained_files.len() as u32).sum();

    for session in &sessions {
        store.save_session(session)?;
    }
    for run in &runs {
        store.save_run(run)?;
    }
    for prompt in &prompts {
        store.save_prompt(prompt)?;
    }
    // Batch re-ingest regroups the whole project too — same stale-id
    // pruning applies (a grouping change leaves old ids behind otherwise).
    prune_stale_groupings(store, project_path, &runs, &prompts)?;

    Ok(IngestResult {
        sessions: session_count,
        runs: run_count,
        prompts: prompt_count,
        unexplained: unexplained_count,
        jj_status,
    })
}

fn find_jsonl_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    if !dir.exists() {
        return Ok(files);
    }

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use gurgeh_schema::{
        ConversationMessage, ExitCodeSource, MessageRole, ReviewStatus, Session, SessionOutcome,
    };
    use gurgeh_storage::{PromptFilter, RunFilter, SessionFilter};
    use tempfile::TempDir;

    /// The repo transcript fixture: session a1b2c3d4-…-111111111111 in project
    /// /home/user/gurgeh, one Bash call (toolu_bash_001, `cargo test`) whose
    /// output text looks like success → inferred exit 0, Success outcome.
    const FIXTURE_SOURCE_ID: &str = "a1b2c3d4-5678-9abc-def0-111111111111";
    const FIXTURE_PROJECT: &str = "/home/user/gurgeh";

    fn fixture_transcript() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test-data")
            .join("jsonl")
            .join("sample-session-basic.jsonl")
    }

    fn fixture_session_id() -> uuid::Uuid {
        Session::new(FIXTURE_SOURCE_ID.to_string(), FIXTURE_PROJECT.to_string()).id
    }

    struct Harness {
        _store_dir: TempDir,
        _events_dir: TempDir,
        store: LocalStore,
        events: std::path::PathBuf,
    }

    fn harness() -> Harness {
        let store_dir = TempDir::new().unwrap();
        let events_dir = TempDir::new().unwrap();
        let store = LocalStore::open(store_dir.path()).unwrap();
        let events = events_dir.path().to_path_buf();
        Harness {
            _store_dir: store_dir,
            _events_dir: events_dir,
            store,
            events,
        }
    }

    // ── (a) fresh session stored ────────────────────────────────────

    #[test]
    fn fresh_session_is_stored_with_run_and_prompt() {
        let h = harness();

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert_eq!(outcome.session_id, fixture_session_id());
        assert_eq!(outcome.runs, 1);
        assert_eq!(outcome.prompts, 1);

        let stored = h
            .store
            .get_session(fixture_session_id())
            .unwrap()
            .expect("session stored");
        assert_eq!(stored.source_session_id, FIXTURE_SOURCE_ID);
        assert_eq!(stored.project_path, FIXTURE_PROJECT);
        assert!(stored.run_id.is_some(), "session belongs to a run");
        assert!(stored.prompt_id.is_some(), "session belongs to a prompt");
        assert_eq!(
            h.store.list_runs(RunFilter::default()).unwrap().len(),
            1,
            "one interactive run"
        );
        assert_eq!(
            h.store.list_prompts(PromptFilter::default()).unwrap().len(),
            1,
            "one prompt"
        );
    }

    // ── (b) re-ingest after approval preserves review state ─────────

    #[test]
    fn reingest_after_approval_preserves_review_state_and_never_duplicates() {
        let h = harness();
        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();
        let prompts = h.store.list_prompts(PromptFilter::default()).unwrap();
        assert_eq!(prompts.len(), 1);
        let prompt_id = prompts[0].id;
        h.store.approve_prompt(prompt_id, "graham").unwrap();

        // Stop fires on every turn end: re-ingesting the same transcript must
        // neither reset the approval nor duplicate anything.
        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        let stored = h.store.get_prompt(prompt_id).unwrap().unwrap();
        assert_eq!(
            stored.review.status,
            ReviewStatus::Approved,
            "re-ingest must never reset an approved prompt"
        );
        let session = h.store.get_session(fixture_session_id()).unwrap().unwrap();
        assert_eq!(session.review.status, ReviewStatus::Approved);
        assert_eq!(
            h.store.list_prompts(PromptFilter::default()).unwrap().len(),
            1,
            "no duplicate prompts"
        );
        assert_eq!(
            h.store
                .list_sessions(SessionFilter::default())
                .unwrap()
                .len(),
            1,
            "no duplicate sessions"
        );
        assert_eq!(
            h.store.list_runs(RunFilter::default()).unwrap().len(),
            1,
            "no duplicate runs"
        );
    }

    // ── (c) spool present → observed exit codes land in the store ───

    #[test]
    fn session_with_spool_gets_observed_exit_codes_and_corrected_outcome() {
        let h = harness();
        // The hook saw `cargo test` exit 1 even though its stdout text looks
        // like success — the exact failure mode observed capture solves.
        let envelope = serde_json::json!({
            "received_at": "2026-07-02T10:00:00Z",
            "hook_event": "post-tool-use",
            "payload": {
                "session_id": FIXTURE_SOURCE_ID,
                "cwd": FIXTURE_PROJECT,
                "hook_event_name": "PostToolUse",
                "tool_use_id": "toolu_bash_001",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 1, "stdout": "test result: ok. 5 passed"}
            }
        });
        std::fs::write(
            h.events.join(format!("{}.jsonl", fixture_session_id())),
            format!("{envelope}\n"),
        )
        .unwrap();

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert_eq!(outcome.hook_events_matched, 1);
        assert_eq!(outcome.hook_events_unmatched, 0);
        let stored = h.store.get_session(fixture_session_id()).unwrap().unwrap();
        let cmd = stored
            .commands
            .iter()
            .find(|c| c.tool_use_id.as_deref() == Some("toolu_bash_001"))
            .expect("fixture bash command stored");
        assert_eq!(cmd.exit_code, Some(1), "observed exit code wins");
        assert_eq!(cmd.exit_code_source, Some(ExitCodeSource::Observed));
        assert_eq!(
            stored.outcome,
            SessionOutcome::TestFailure,
            "outcome re-derived from the observed code"
        );
        assert!(
            stored.source_meta.get("hook_events_summary").is_some(),
            "merge summary recorded in source_meta"
        );
    }

    // ── (d) no spool → ingests exactly as before ────────────────────

    #[test]
    fn session_without_spool_ingests_exactly_as_before() {
        let h = harness();

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert_eq!(outcome.hook_events_matched, 0);
        assert_eq!(outcome.hook_events_unmatched, 0);
        let stored = h.store.get_session(fixture_session_id()).unwrap().unwrap();
        let cmd = stored
            .commands
            .iter()
            .find(|c| c.tool_use_id.as_deref() == Some("toolu_bash_001"))
            .expect("fixture bash command stored");
        assert_eq!(cmd.exit_code, Some(0), "text-inferred exit code kept");
        assert_eq!(
            cmd.exit_code_source,
            Some(ExitCodeSource::Inferred),
            "nothing observed, nothing claimed as observed"
        );
        assert_eq!(stored.outcome, SessionOutcome::Success);
        assert!(
            stored.source_meta.get("hook_events_summary").is_none(),
            "no spool → no merge summary (identical to pre-hooks ingest)"
        );
    }

    // ── regrouping against already-stored siblings ──────────────────

    #[test]
    fn regroups_against_stored_sibling_sessions_of_same_project() {
        let h = harness();
        // A sibling interactive session of the SAME project already in the
        // store (from an earlier ingest).
        let mut sibling = Session::new("sibling-src-id".to_string(), FIXTURE_PROJECT.to_string());
        sibling.started_at = Utc.with_ymd_and_hms(2026, 3, 14, 9, 0, 0).unwrap();
        sibling.ended_at = Utc.with_ymd_and_hms(2026, 3, 14, 9, 30, 0).unwrap();
        sibling.outcome = SessionOutcome::Success;
        sibling.conversation = vec![ConversationMessage {
            index: 0,
            source_uuid: "u-sib".to_string(),
            role: MessageRole::User,
            timestamp: sibling.started_at,
            text: "Fix the flaky test".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }];
        h.store.save_session(&sibling).unwrap();

        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        // Both sessions present, each in its own interactive run/prompt.
        assert_eq!(
            h.store
                .list_sessions(SessionFilter::default())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(h.store.list_runs(RunFilter::default()).unwrap().len(), 2);
        assert_eq!(
            h.store.list_prompts(PromptFilter::default()).unwrap().len(),
            2
        );
        let stored_sibling = h.store.get_session(sibling.id).unwrap().unwrap();
        assert!(
            stored_sibling.run_id.is_some(),
            "sibling regrouped into a run, not orphaned"
        );
    }

    // ── stale groupings are pruned on regroup ───────────────────────
    // Deterministic run/prompt ids are v5 over their session-id SET, so when
    // a later ingest regroups sessions into a larger set (Ralph iterations),
    // the old smaller-set ids are no longer produced — they must be DELETED,
    // or the store accumulates stale duplicates (worse: a stale prompt keeps
    // its Approved state while the live one sits pending).

    fn write_ralph_transcript(
        dir: &std::path::Path,
        source_id: &str,
        hh_mm: (u32, u32),
    ) -> std::path::PathBuf {
        let path = dir.join(format!("{source_id}.jsonl"));
        let (h, m) = hh_mm;
        let user_ts = format!("2026-03-15T{h:02}:{m:02}:00.000Z");
        let asst_ts = format!("2026-03-15T{h:02}:{m:02}:30.000Z");
        std::fs::write(
            &path,
            format!(
                concat!(
                    r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"{uts}","uuid":"{sid}-u1","parentUuid":null,"message":{{"role":"user","content":"ralph loop iteration: fix the failing tests"}}}}"#,
                    "\n",
                    r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"{ats}","uuid":"{sid}-a1","parentUuid":"{sid}-u1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                    "\n",
                ),
                sid = source_id,
                proj = FIXTURE_PROJECT,
                uts = user_ts,
                ats = asst_ts,
            ),
        )
        .unwrap();
        path
    }

    #[test]
    fn ralph_reingest_prunes_stale_prompt_and_run() {
        let h = harness();
        let dir = TempDir::new().unwrap();
        // Two Ralph iterations: identical first user text, 5-minute gap
        // (inside the 10-minute Ralph grouping window) → one prompt {A,B}.
        let ta = write_ralph_transcript(dir.path(), "ralph-aaaa", (10, 0));
        let tb = write_ralph_transcript(dir.path(), "ralph-bbbb", (10, 5));

        // Stop hook fires after iteration A: prompt/run over {A} alone.
        ingest_session_file(&h.store, &ta, &h.events).unwrap();
        let prompts_after_a = h.store.list_prompts(PromptFilter::default()).unwrap();
        let runs_after_a = h.store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(prompts_after_a.len(), 1);
        assert_eq!(runs_after_a.len(), 1);
        let stale_prompt_id = prompts_after_a[0].id;
        let stale_run_id = runs_after_a[0].id;

        // Stop hook fires after iteration B: regroup produces {A,B}; the
        // {A}-only prompt/run ids are no longer generated and must be gone.
        ingest_session_file(&h.store, &tb, &h.events).unwrap();

        let prompts = h.store.list_prompts(PromptFilter::default()).unwrap();
        let runs = h.store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(
            prompts.len(),
            1,
            "one live prompt for the loop, stale {{A}}-only prompt pruned"
        );
        assert_eq!(runs.len(), 1, "stale {{A}}-only run pruned");
        assert_ne!(prompts[0].id, stale_prompt_id, "the live prompt is {{A,B}}");
        assert_ne!(runs[0].id, stale_run_id);
        assert!(
            h.store.get_prompt(stale_prompt_id).unwrap().is_none(),
            "stale prompt file+row deleted"
        );
        assert!(h.store.get_run(stale_run_id).unwrap().is_none());
        // Both sessions point at the live prompt.
        let live = h.store.get_prompt(prompts[0].id).unwrap().unwrap();
        assert_eq!(live.session_ids.len(), 2);
    }

    // ── batch ingest honors the spool too (observed-wins everywhere) ─
    // `gurgeh ingest` re-parses transcripts from scratch; if it skips the
    // spool, every batch re-ingest silently overwrites hook-observed exit
    // codes with text-inferred ones — observed data must never regress to
    // inferred, whichever ingest path ran last.

    #[test]
    fn batch_ingest_merges_spool_observed_exit_codes() {
        let h = harness();
        // A "project dir" holding the fixture transcript, as ~/.claude/projects would.
        let project_dir = TempDir::new().unwrap();
        std::fs::copy(
            fixture_transcript(),
            project_dir.path().join("session.jsonl"),
        )
        .unwrap();
        // Spool: the hook observed exit 2 for the fixture's Bash call whose
        // stdout text looks like success (inferred 0).
        let spool_line = serde_json::json!({
            "received_at": "2026-07-02T10:00:00Z",
            "hook_event": "post-tool-use",
            "payload": {
                "session_id": FIXTURE_SOURCE_ID,
                "cwd": FIXTURE_PROJECT,
                "hook_event_name": "PostToolUse",
                "tool_use_id": "toolu_bash_001",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 2, "stderr": "error: linker failed"}
            }
        });
        std::fs::write(
            h.events.join(format!("{}.jsonl", fixture_session_id())),
            format!("{spool_line}\n"),
        )
        .unwrap();

        ingest_project(&h.store, FIXTURE_PROJECT, project_dir.path(), &h.events).unwrap();

        let stored = h.store.get_session(fixture_session_id()).unwrap().unwrap();
        let cmd = stored
            .commands
            .iter()
            .find(|c| c.tool_use_id.as_deref() == Some("toolu_bash_001"))
            .unwrap();
        assert_eq!(
            cmd.exit_code,
            Some(2),
            "observed code survives batch ingest"
        );
        assert_eq!(cmd.exit_code_source, Some(ExitCodeSource::Observed));
    }

    // ── concurrent Stop hooks must not orphan each other ────────────
    // The race: hook A lists siblings before hook B saves; A's prune then
    // computes the project's "live set" without B and deletes B's freshly
    // saved run/prompt. The per-project ingest lock serializes the whole
    // load→regroup→save→prune critical section across processes.

    #[test]
    fn concurrent_same_project_ingests_leave_no_orphans() {
        let store_dir = TempDir::new().unwrap();
        let events_dir = TempDir::new().unwrap();
        let dir = TempDir::new().unwrap();
        let ta = write_ralph_transcript(dir.path(), "race-aaaa", (10, 0));
        let tb = write_ralph_transcript(dir.path(), "race-bbbb", (10, 5));

        // Each thread opens its OWN store on the same root — the same shape
        // as two concurrent Stop-hook processes.
        let mk = |t: std::path::PathBuf, root: std::path::PathBuf, ev: std::path::PathBuf| {
            std::thread::spawn(move || {
                let store = LocalStore::open(&root).unwrap();
                ingest_session_file(&store, &t, &ev).unwrap();
            })
        };
        let h1 = mk(
            ta,
            store_dir.path().to_path_buf(),
            events_dir.path().to_path_buf(),
        );
        let h2 = mk(
            tb,
            store_dir.path().to_path_buf(),
            events_dir.path().to_path_buf(),
        );
        h1.join().unwrap();
        h2.join().unwrap();

        let store = LocalStore::open(store_dir.path()).unwrap();
        // Whichever order the lock granted, the last regroup saw both
        // sessions: exactly one live Ralph prompt/run over {A,B}, and every
        // session's assignment points at an entity that exists.
        let prompts = store.list_prompts(PromptFilter::default()).unwrap();
        let runs = store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(prompts.len(), 1, "one live prompt, nothing stale");
        assert_eq!(runs.len(), 1);
        for entry in store.list_sessions(SessionFilter::default()).unwrap() {
            let s = store.get_session(entry.id).unwrap().unwrap();
            let p = s.prompt_id.expect("session grouped");
            assert!(
                store.get_prompt(p).unwrap().is_some(),
                "session {} points at a prompt that exists (not orphaned by a racing prune)",
                s.id
            );
            let r = s.run_id.expect("session in a run");
            assert!(store.get_run(r).unwrap().is_some());
        }
    }

    // ── a damaged store must abort, not silently narrow prompts ─────

    #[test]
    fn missing_sibling_file_aborts_regroup_instead_of_narrowing() {
        let h = harness();
        let dir = TempDir::new().unwrap();
        let ta = write_ralph_transcript(dir.path(), "dmg-aaaa", (10, 0));
        let tb = write_ralph_transcript(dir.path(), "dmg-bbbb", (10, 5));
        ingest_session_file(&h.store, &ta, &h.events).unwrap();
        let prompts_before = h.store.list_prompts(PromptFilter::default()).unwrap();
        assert_eq!(prompts_before.len(), 1);

        // Damage the store: sibling A's index row survives but its session
        // file is gone. Regrouping without A would produce a {B}-only prompt
        // and PRUNE the existing one — silently losing its review state.
        let session_a = Session::new("dmg-aaaa".to_string(), FIXTURE_PROJECT.to_string()).id;
        let ph = gurgeh_storage::project_hash(FIXTURE_PROJECT);
        std::fs::remove_file(h.store.layout().session_path(&ph, &session_a)).unwrap();

        let err = ingest_session_file(&h.store, &tb, &h.events).unwrap_err();

        assert!(
            err.to_string().contains("session file"),
            "error names the damage: {err}"
        );
        // Nothing was narrowed or pruned.
        let prompts_after = h.store.list_prompts(PromptFilter::default()).unwrap();
        assert_eq!(prompts_after.len(), 1);
        assert_eq!(prompts_after[0].id, prompts_before[0].id);
    }

    // ── unchanged siblings are not rewritten (clobber-window fix) ───

    #[test]
    fn unchanged_sibling_files_are_not_rewritten_on_single_session_ingest() {
        let h = harness();
        let dir = TempDir::new().unwrap();
        // Two INDEPENDENT interactive sessions: regrouping B leaves A's
        // run/prompt assignment identical, so A's file must not be re-saved
        // (re-saving stale in-memory copies is the concurrent-Stop clobber
        // window the review flagged).
        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();
        let sibling_id = fixture_session_id();

        // Age the sibling's stored file so a rewrite is detectable.
        let ph = gurgeh_storage::project_hash(FIXTURE_PROJECT);
        let sibling_path = h.store.layout().session_path(&ph, &sibling_id);
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let f = std::fs::File::options()
            .write(true)
            .open(&sibling_path)
            .unwrap();
        f.set_modified(old).unwrap();
        drop(f);

        let tb = write_ralph_transcript(dir.path(), "solo-bbbb", (18, 0));
        ingest_session_file(&h.store, &tb, &h.events).unwrap();

        let mtime = std::fs::metadata(&sibling_path)
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime, old,
            "sibling with unchanged run/prompt assignment was rewritten"
        );
        // Sanity: the new session itself was saved and grouped.
        assert_eq!(
            h.store.list_prompts(PromptFilter::default()).unwrap().len(),
            2
        );
    }

    // ── error shapes ────────────────────────────────────────────────

    // ── jj-less golden path: degradation is named, never silent ──────
    // The fixture project path (/home/user/gurgeh) does not exist on the
    // machine running the tests, so the jj probe must report NotAJjRepo —
    // and ingest must carry that fact instead of dropping it.

    #[test]
    fn single_session_ingest_reports_jj_unavailable_for_jj_less_project() {
        let h = harness();

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert_eq!(outcome.jj_status, gurgeh_reader::JjStatus::NotAJjRepo);
        assert!(!outcome.jj_status.is_available());
    }

    #[test]
    fn batch_ingest_reports_jj_unavailable_for_jj_less_project() {
        let h = harness();
        let project_dir = TempDir::new().unwrap();
        std::fs::copy(
            fixture_transcript(),
            project_dir.path().join("session.jsonl"),
        )
        .unwrap();

        let result =
            ingest_project(&h.store, FIXTURE_PROJECT, project_dir.path(), &h.events).unwrap();

        assert_eq!(result.jj_status, gurgeh_reader::JjStatus::NotAJjRepo);
    }

    #[test]
    fn batch_ingest_reports_jj_available_in_a_jj_workspace() {
        // Skip (not fail) on machines without the jj binary.
        let probe = std::process::Command::new("jj").arg("--version").output();
        if !probe.map(|o| o.status.success()).unwrap_or(false) {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let h = harness();
        let repo = TempDir::new().unwrap();
        let init = std::process::Command::new("jj")
            .args(["git", "init"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(init.status.success(), "jj git init failed");
        let project_dir = TempDir::new().unwrap();
        write_ralph_transcript(project_dir.path(), "jjrepo-aaaa", (10, 0));

        let result = ingest_project(
            &h.store,
            repo.path().to_str().unwrap(),
            project_dir.path(),
            &h.events,
        )
        .unwrap();

        assert_eq!(result.jj_status, gurgeh_reader::JjStatus::Available);
    }

    // ── the nudge line: once per invocation, names the loss + the fix ─

    #[test]
    fn nudge_is_none_when_every_project_has_jj() {
        use gurgeh_reader::JjStatus::*;
        assert_eq!(jj_degradation_notice(&[]), None);
        assert_eq!(jj_degradation_notice(&[Available, Available]), None);
    }

    #[test]
    fn nudge_for_missing_binary_names_the_loss_and_the_install_url() {
        use gurgeh_reader::JjStatus::*;
        let line = jj_degradation_notice(&[BinaryMissing]).expect("nudge expected");
        assert!(line.starts_with("note: jj not found"), "got: {line}");
        assert!(
            line.contains("per-turn diffs"),
            "names what is lost: {line}"
        );
        assert!(
            line.contains("https://jj-vcs.github.io/jj/latest/install-and-setup/"),
            "names how to get it: {line}"
        );
        assert!(!line.contains('\n'), "one line, exactly: {line:?}");
    }

    #[test]
    fn nudge_for_non_jj_repo_names_the_colocate_fix() {
        use gurgeh_reader::JjStatus::*;
        let line = jj_degradation_notice(&[NotAJjRepo]).expect("nudge expected");
        assert!(
            line.contains("jj git init --colocate"),
            "names the fix: {line}"
        );
        assert!(!line.contains('\n'), "one line, exactly: {line:?}");
    }

    #[test]
    fn nudge_is_one_line_even_across_many_jj_less_projects() {
        use gurgeh_reader::JjStatus::*;
        // `gurgeh ingest --all` over many projects: the nudge is rate-limited
        // to one line per invocation, and BinaryMissing (installable) wins
        // over NotAJjRepo when both appear.
        let line =
            jj_degradation_notice(&[NotAJjRepo, BinaryMissing, NotAJjRepo, Available]).unwrap();
        assert!(!line.contains('\n'), "one line, exactly: {line:?}");
        assert!(line.starts_with("note: jj not found"), "got: {line}");
    }

    #[test]
    fn transcript_without_cwd_is_an_error() {
        let h = harness();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("no-cwd.jsonl");
        std::fs::write(
            &path,
            r#"{"type":"user","sessionId":"s1","timestamp":"2026-03-15T10:00:05.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}"#,
        )
        .unwrap();

        let err = ingest_session_file(&h.store, &path, &h.events).unwrap_err();
        assert!(
            err.to_string().contains("cwd"),
            "error names the missing field: {err}"
        );
    }

    #[test]
    fn empty_transcript_is_an_error() {
        let h = harness();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("empty.jsonl");
        std::fs::write(&path, "").unwrap();

        assert!(ingest_session_file(&h.store, &path, &h.events).is_err());
    }
}
