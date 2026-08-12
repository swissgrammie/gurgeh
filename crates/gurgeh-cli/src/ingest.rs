use std::path::Path;

use gurgeh_reader::event_capture::derive_v3_events;
use gurgeh_reader::hook_events::SpoolRead;
use gurgeh_reader::redaction::EngineRedactor;
use gurgeh_reader::{
    group_sessions_into_prompts, group_sessions_into_runs, merge_jj_into_sessions,
    parse_jsonl_file, JjStatus,
};
use gurgeh_schema::event::Redactor;
use gurgeh_storage::{LocalStore, SessionStore};

#[derive(Debug)]
pub struct IngestResult {
    pub sessions: u32,
    pub runs: u32,
    pub prompts: u32,
    pub unexplained: u32,
    /// v3 events appended to the append-only logs across all sessions.
    pub events_appended: usize,
    /// SQ4: sessions whose event re-derivation was skipped because the
    /// project's pinned redaction policy differs from this binary's. Rerun
    /// with `--policy-bump` to cross the boundary explicitly. Never silent:
    /// the ingest summary and serve-time output print this (audit §4.2 item 2).
    pub policy_boundary_skipped: usize,
    /// Sessions `merge_jj_into_sessions` skipped because their transcript
    /// timestamps were unreadable and fell back to ingest time. Their window
    /// would be fabricated, so they get no jj snapshots and unexplained
    /// changes drop to the transcript tier — named, never silent
    /// (audit §5.3 / itw18-h5).
    pub jj_attribution_skipped: usize,
    /// What the jj probe found for this project — the honest name for the
    /// snapshot-detail degradation (jj-less golden path). Not available ⇒
    /// sessions carry no per-turn jj snapshots.
    pub jj_status: JjStatus,
}

/// What single-session ingest did (the Stop-hook path).
#[derive(Debug)]
pub struct IngestOutcome {
    /// Store id (`UUIDv5`) of the ingested session.
    pub session_id: uuid::Uuid,
    /// Runs saved after regrouping this session with its stored siblings.
    pub runs: u32,
    /// Prompts saved after regrouping.
    pub prompts: u32,
    /// Hook-spool events that matched transcript tool calls (0 when no spool).
    pub hook_events_matched: usize,
    /// Correlation-eligible spool events that matched nothing.
    pub hook_events_unmatched: usize,
    /// v3 events appended to this session's append-only log (SQ5: inline).
    pub events_appended: usize,
    /// SQ3: the spool was pruned after its events were logged (gated).
    pub spool_pruned: bool,
    /// SQ4: event re-derivation was skipped because the project's pinned
    /// redaction policy differs from this binary's — rerun with
    /// `--policy-bump` to cross the boundary explicitly.
    pub policy_boundary_skipped: bool,
    /// This session's jj attribution was skipped because its transcript
    /// timestamps fell back to ingest time (see
    /// [`IngestResult::jj_attribution_skipped`]).
    pub jj_attribution_skipped: bool,
    /// What the jj probe found (see [`IngestResult::jj_status`]). The hook
    /// handler stays silent about it — hooks never print — but the fact is
    /// carried so callers can surface it.
    pub jj_status: JjStatus,
}

/// Knobs for the founder-decided escape hatches (SQ3, SQ4).
#[derive(Debug, Clone, Copy, Default)]
pub struct IngestOptions {
    /// SQ3: retain the spool even when the prune gates pass.
    pub keep_spool: bool,
    /// SQ4: explicitly cross a redaction-policy boundary — re-derivation
    /// under a new policy mints new event ids, so it never happens
    /// implicitly.
    pub policy_bump: bool,
}

/// What emission did for one session (internal summary).
struct EmissionSummary {
    events_appended: usize,
    spool_pruned: bool,
    policy_boundary_skipped: bool,
}

/// Fingerprint of everything a session's derivation depends on: redaction
/// policy, deriving code version, transcript bytes, spool bytes ("" once
/// pruned). Identical fingerprint ⇒ identical derivation (§4.2), so
/// re-ingest skips the derive+hash+append work entirely — and, crucially,
/// a re-ingest AFTER the SQ3 prune cannot re-derive a spool-less shadow
/// event set for a session whose observed lane is already logged.
fn source_fingerprint(policy_version: &str, transcript_path: &Path, spool_path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(policy_version.as_bytes());
    hasher.update([0]);
    hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    hasher.update([0]);
    hasher.update(std::fs::read(transcript_path).unwrap_or_default());
    hasher.update([0]);
    hasher.update(std::fs::read(spool_path).unwrap_or_default());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len().saturating_mul(2));
    for b in &digest {
        use std::fmt::Write;
        write!(hex, "{b:02x}").expect("writing to a String cannot fail");
    }
    hex
}

/// Derive + append this session's v3 events (SQ5: inline), then apply the
/// SQ3 prune gate and the SQ4 policy-boundary guard. Callers hold the
/// project ingest lock.
///
/// Boundary guard (SQ4): fresh captures always redact under the CURRENT
/// policy — but re-derivation of already-logged sources across a policy
/// version change requires an explicit `--policy-bump`, which appends an
/// `ingest.noted` boundary event and advances the pin. "Already logged" is
/// per project: any project with a pin recorded under another version.
///
/// Prune gate (SQ3): the spool is deleted only when the session ended
/// (spool carries session-end), every event appended with the chain head
/// mirrored into index.db, and there were zero corrupt/unmatched lines.
/// Anomalous spools are retained and logged as `ingest.noted`.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "emission counters bounded by spool size"
)]
fn emit_session_events(
    store: &LocalStore,
    session: &gurgeh_schema::Session,
    spool: &SpoolRead,
    unmatched: usize,
    transcript_path: &Path,
    spool_path: &Path,
    opts: IngestOptions,
) -> Result<EmissionSummary, Box<dyn std::error::Error>> {
    let redactor = EngineRedactor;
    let current_policy = redactor.policy_version().to_string();
    let ph = gurgeh_storage::project_hash(&session.project_path);
    let pin_path = store.layout().project_log_dir(&ph).join(".policy_version");
    let pinned: Option<String> = std::fs::read_to_string(&pin_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let crossing_boundary = pinned.as_deref().is_some_and(|p| p != current_policy);
    if crossing_boundary && !opts.policy_bump {
        return Ok(EmissionSummary {
            events_appended: 0,
            spool_pruned: false,
            policy_boundary_skipped: true,
        });
    }

    // Unchanged sources ⇒ unchanged derivation (§4.2): skip the whole
    // derive+hash+append pass. This is what keeps the recurring auto-ingest
    // path (bare `gurgeh` on every launch) at pre-event-log speed — and
    // what makes re-ingest after the SQ3 prune provably inert.
    let fp_path = store
        .layout()
        .project_log_dir(&ph)
        .join(format!("{}.src", session.id));
    let fingerprint = source_fingerprint(&current_policy, transcript_path, spool_path);
    if std::fs::read_to_string(&fp_path).is_ok_and(|recorded| recorded.trim() == fingerprint) {
        // Emission already done for these exact sources. The prune gate
        // still applies (a --keep-spool run may precede a pruning one).
        let spool_pruned = try_prune_spool(store, session, spool, unmatched, spool_path, opts)?;
        if spool_pruned {
            let repruned = source_fingerprint(&current_policy, transcript_path, spool_path);
            std::fs::write(&fp_path, format!("{repruned}\n"))?;
        }
        return Ok(EmissionSummary {
            events_appended: 0,
            spool_pruned,
            policy_boundary_skipped: false,
        });
    }

    let mut events = Vec::new();
    if crossing_boundary {
        // The boundary crossing is itself an event — appended once, at bump
        // time (so a wall-clock timestamp is correct here: this is an
        // action, not a re-derivable fact).
        events.push(gurgeh_schema::event::EventRecord {
            schema: gurgeh_schema::event::EVENT_SCHEMA_V3.to_string(),
            kind: "ingest.noted".to_string(),
            session: gurgeh_schema::event::SessionRef {
                source_session_id: session.source_session_id.clone(),
                project_path: session.project_path.clone(),
                session_uuid: session.id,
            },
            occurred_at: chrono::Utc::now(),
            attribution: gurgeh_schema::event::Attribution::Observed {
                channel: "gurgeh-ingest".to_string(),
            },
            redactions: vec![],
            body: serde_json::json!({
                "note": "policy-boundary",
                "from": pinned.as_deref().unwrap_or_default(),
                "to": current_policy,
            }),
        });
    }
    events.extend(derive_v3_events(session, spool, transcript_path, &redactor));

    // Unmatched spool events are anomalies: recorded, never dropped — and
    // they hold the spool back from pruning below.
    if unmatched > 0 {
        if let Some(last) = spool.events.last() {
            events.push(gurgeh_schema::event::EventRecord {
                schema: gurgeh_schema::event::EVENT_SCHEMA_V3.to_string(),
                kind: "ingest.noted".to_string(),
                session: gurgeh_schema::event::SessionRef {
                    source_session_id: session.source_session_id.clone(),
                    project_path: session.project_path.clone(),
                    session_uuid: session.id,
                },
                occurred_at: last.received_at,
                attribution: gurgeh_schema::event::Attribution::Observed {
                    channel: "gurgeh-ingest".to_string(),
                },
                redactions: vec![],
                body: serde_json::json!({
                    "note": "unmatched-spool-events",
                    "count": unmatched,
                }),
            });
        }
    }

    let report = store.append_events(&events)?;

    // Pin the policy the project's events were redacted under (first
    // emission), or advance it across an explicit bump.
    if pinned.is_none() || (crossing_boundary && opts.policy_bump) {
        if let Some(parent) = pin_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&pin_path, format!("{current_policy}\n"))?;
    }

    // SQ3 prune gate, then record the fingerprint of what was derived —
    // recomputed after the prune so the recorded state matches what a
    // future re-ingest will actually read (no spool).
    let spool_pruned = try_prune_spool(store, session, spool, unmatched, spool_path, opts)?;
    let final_fingerprint = if spool_pruned {
        source_fingerprint(&current_policy, transcript_path, spool_path)
    } else {
        fingerprint
    };
    std::fs::write(&fp_path, format!("{final_fingerprint}\n"))?;

    Ok(EmissionSummary {
        events_appended: report.appended,
        spool_pruned,
        policy_boundary_skipped: false,
    })
}

/// The SQ3 prune gate: delete the spool only when the session ended (spool
/// carries session-end), the merge was clean (zero corrupt/unmatched), and
/// the chain head is mirrored into index.db. Anomalous spools are retained.
fn try_prune_spool(
    store: &LocalStore,
    session: &gurgeh_schema::Session,
    spool: &SpoolRead,
    unmatched: usize,
    spool_path: &Path,
    opts: IngestOptions,
) -> Result<bool, Box<dyn std::error::Error>> {
    let session_ended = spool
        .events
        .iter()
        .any(|e| gurgeh_reader::event_capture::is_session_end_event(&e.hook_event));
    let head_mirrored = store.event_log_head(&session.id)?.is_some();
    let clean = spool.corrupt_lines == 0 && unmatched == 0;
    if !opts.keep_spool && session_ended && clean && head_mirrored && spool_path.exists() {
        std::fs::remove_file(spool_path)?;
        return Ok(true);
    }
    Ok(false)
}

/// Append one SQ5 timing line (`<RFC3339> session=<uuid> emit_ms=<n>
/// appended=<n>`) to `<events_dir>/emission.log`, best effort — the canary
/// computes the p95 tripwire from these.
fn log_emission_time_best_effort(
    events_dir: &Path,
    session_id: uuid::Uuid,
    elapsed_ms: u128,
    appended: usize,
) {
    use std::io::Write;
    if let Err(io_err) = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(events_dir)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(events_dir.join("emission.log"))?;
        writeln!(
            file,
            "{} session={} emit_ms={} appended={}",
            chrono::Utc::now().to_rfc3339(),
            session_id,
            elapsed_ms,
            appended
        )
    })() {
        // Best effort — a missing emission log must not fail ingest.
        let _ = io_err;
    }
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
    ingest_session_file_opts(store, transcript_path, events_dir, IngestOptions::default())
}

/// [`ingest_session_file`] with explicit SQ3/SQ4 knobs.
#[allow(
    clippy::too_many_lines,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "one ingest pass over a transcript; counters/len-casts bounded by real data sizes"
)]
pub fn ingest_session_file_opts(
    store: &LocalStore,
    transcript_path: &Path,
    events_dir: &Path,
    opts: IngestOptions,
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
    let jj_attribution_skipped = session.timestamps_fell_back;

    // Merge the hook-event spool. A missing spool file means hooks never fired
    // for this session — skip the merge entirely so the result is
    // byte-identical to pre-hooks ingest (no empty summary in source_meta).
    let spool_path = events_dir.join(format!("{}.jsonl", session.id));
    let mut hook_events_matched = 0;
    let mut hook_events_unmatched = 0;
    let spool = if spool_path.exists() {
        let spool = gurgeh_reader::read_spool(&spool_path);
        let report = gurgeh_reader::merge_hook_events(&mut session, &spool);
        hook_events_matched = report.matched;
        hook_events_unmatched = report.unmatched;
        spool
    } else {
        SpoolRead::default()
    };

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

    // v3 event emission — SQ5: inline in the Stop path, wall time recorded
    // so the canary can enforce the pre-agreed p95 < 100 ms tripwire.
    let emit_started = std::time::Instant::now();
    let emission = emit_session_events(
        store,
        &session,
        &spool,
        hook_events_unmatched,
        transcript_path,
        &spool_path,
        opts,
    )?;
    log_emission_time_best_effort(
        events_dir,
        session.id,
        emit_started.elapsed().as_millis(),
        emission.events_appended,
    );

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
        events_appended: emission.events_appended,
        spool_pruned: emission.spool_pruned,
        policy_boundary_skipped: emission.policy_boundary_skipped,
        jj_attribution_skipped,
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
/// regroup no longer produces. Run/prompt ids are `UUIDv5` over their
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
    for entry in store.list_prompts(&gurgeh_storage::PromptFilter {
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
    for line in reader.lines().map_while(std::result::Result::ok) {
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
    ingest_project_opts(
        store,
        project_path,
        project_dir,
        events_dir,
        IngestOptions::default(),
    )
}

/// [`ingest_project`] with explicit SQ3/SQ4 knobs.
#[allow(
    clippy::too_many_lines,
    clippy::excessive_nesting,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "one ingest pass over the project; counters/len-casts bounded by real data sizes"
)]
pub fn ingest_project_opts(
    store: &LocalStore,
    project_path: &str,
    project_dir: &Path,
    events_dir: &Path,
    opts: IngestOptions,
) -> Result<IngestResult, Box<dyn std::error::Error>> {
    let mut sessions = Vec::new();
    // Per-session emission inputs, aligned by session id: the transcript
    // path (message.recorded pointers) and the spool (observed lane).
    let mut emission_inputs: std::collections::HashMap<
        uuid::Uuid,
        (std::path::PathBuf, SpoolRead, usize),
    > = std::collections::HashMap::new();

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
            events_appended: 0,
            policy_boundary_skipped: 0,
            jj_attribution_skipped: 0,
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
                    let (spool, unmatched) = if spool_path.exists() {
                        let spool = gurgeh_reader::read_spool(&spool_path);
                        let report = gurgeh_reader::merge_hook_events(&mut session, &spool);
                        (spool, report.unmatched)
                    } else {
                        (SpoolRead::default(), 0)
                    };
                    emission_inputs.insert(session.id, (path.clone(), spool, unmatched));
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
            events_appended: 0,
            policy_boundary_skipped: 0,
            jj_attribution_skipped: 0,
            jj_status: gurgeh_reader::jj_status(project_path),
        });
    }

    // Sort by start time
    sessions.sort_by_key(|s| s.started_at);

    // Merge jj changes into sessions (extracts commits from jj history).
    // The probe status is carried in the result: the jj-less degradation
    // must be nameable by the caller, never silent.
    let jj_status = merge_jj_into_sessions(&mut sessions, project_path);
    let jj_attribution_skipped = sessions.iter().filter(|s| s.timestamps_fell_back).count();

    // v3 event emission per session (after the jj merge so snapshots are
    // present) — same pipeline as the Stop-hook path, so a batch re-ingest
    // appends nothing new (§4.2).
    let mut events_appended = 0usize;
    let mut policy_boundary_skipped = 0usize;
    for session in &sessions {
        if let Some((transcript_path, spool, unmatched)) = emission_inputs.get(&session.id) {
            let spool_path = events_dir.join(format!("{}.jsonl", session.id));
            let emission = emit_session_events(
                store,
                session,
                spool,
                *unmatched,
                transcript_path,
                &spool_path,
                opts,
            )?;
            events_appended += emission.events_appended;
            if emission.policy_boundary_skipped {
                policy_boundary_skipped += 1;
            }
        }
    }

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
        events_appended,
        policy_boundary_skipped,
        jj_attribution_skipped,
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
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use gurgeh_schema::{
        ConversationMessage, ExitCodeSource, MessageRole, ReviewStatus, Session, SessionOutcome,
    };
    use gurgeh_storage::{PromptFilter, RunFilter, SessionFilter};
    use tempfile::TempDir;

    /// The repo transcript fixture: session a1b2c3d4-…-111111111111 in project
    /// /home/user/gurgeh, one Bash call (`toolu_bash_001`, `cargo test`) whose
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

    // ── v3 event emission (ITW-28: SQ5 inline, SQ3 prune, SQ4 pin) ──

    fn fixture_log_path(h: &Harness) -> std::path::PathBuf {
        let ph = gurgeh_storage::project_hash(FIXTURE_PROJECT);
        h.store
            .layout()
            .session_log_path(&ph, &fixture_session_id())
    }

    /// A spool whose events match the fixture transcript cleanly and end
    /// the session: post-tool-use for `toolu_bash_001` + session-end.
    fn clean_ended_spool_lines() -> String {
        let post = serde_json::json!({
            "received_at": "2026-07-02T10:00:00Z",
            "hook_event": "post-tool-use",
            "payload": {
                "session_id": FIXTURE_SOURCE_ID,
                "cwd": FIXTURE_PROJECT,
                "hook_event_name": "PostToolUse",
                "tool_use_id": "toolu_bash_001",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_response": {"interrupted": false, "stdout": "ok", "stderr": ""}
            }
        });
        let end = serde_json::json!({
            "received_at": "2026-07-02T10:05:00Z",
            "hook_event": "session-end",
            "payload": {
                "session_id": FIXTURE_SOURCE_ID,
                "cwd": FIXTURE_PROJECT,
                "hook_event_name": "SessionEnd",
                "reason": "other"
            }
        });
        format!("{post}\n{end}\n")
    }

    fn write_fixture_spool(h: &Harness, lines: &str) -> std::path::PathBuf {
        let path = h.events.join(format!("{}.jsonl", fixture_session_id()));
        std::fs::write(&path, lines).unwrap();
        path
    }

    #[test]
    fn ingest_emits_v3_events_inline_and_mirrors_the_head() {
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert!(outcome.events_appended > 0, "SQ5: emission is inline");
        let log = gurgeh_storage::event_log::read_log(&fixture_log_path(&h));
        let kinds: Vec<&str> = log
            .envelopes
            .iter()
            .map(|e| e.record.kind.as_str())
            .collect();
        assert!(
            kinds.contains(&"tool.completed"),
            "observed lane: {kinds:?}"
        );
        assert!(kinds.contains(&"session.ended"));
        assert!(
            kinds.contains(&"message.recorded"),
            "derived lane: {kinds:?}"
        );
        assert!(kinds.contains(&"outcome.derived"));
        let verify = gurgeh_storage::event_log::verify_log(&fixture_log_path(&h));
        assert!(verify.chain_ok);
        assert!(
            h.store
                .event_log_head(&fixture_session_id())
                .unwrap()
                .is_some(),
            "chain head mirrored into index.db"
        );
    }

    #[test]
    fn reingest_appends_no_new_events_byte_for_byte() {
        let h = harness();
        // keep the spool so the second ingest re-reads identical sources
        let opts = IngestOptions {
            keep_spool: true,
            ..Default::default()
        };
        write_fixture_spool(&h, &clean_ended_spool_lines());
        ingest_session_file_opts(&h.store, &fixture_transcript(), &h.events, opts).unwrap();
        let before = std::fs::read(fixture_log_path(&h)).unwrap();

        let outcome =
            ingest_session_file_opts(&h.store, &fixture_transcript(), &h.events, opts).unwrap();

        assert_eq!(outcome.events_appended, 0, "re-ingest is a no-op (§4.2)");
        let after = std::fs::read(fixture_log_path(&h)).unwrap();
        assert_eq!(before, after);
    }

    // ── SQ3: prune-after-log, gated ─────────────────────────────────

    #[test]
    fn clean_ended_spool_is_pruned_after_logging() {
        let h = harness();
        let spool_path = write_fixture_spool(&h, &clean_ended_spool_lines());

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert!(outcome.spool_pruned);
        assert!(
            !spool_path.exists(),
            "session ended + all events logged + head mirrored + zero \
             corrupt/unmatched ⇒ the spool is local hygiene, prune it"
        );
        assert!(fixture_log_path(&h).exists(), "the LOG is never pruned");
    }

    #[test]
    fn keep_spool_escape_hatch_retains_the_spool() {
        let h = harness();
        let spool_path = write_fixture_spool(&h, &clean_ended_spool_lines());
        let opts = IngestOptions {
            keep_spool: true,
            ..Default::default()
        };

        let outcome =
            ingest_session_file_opts(&h.store, &fixture_transcript(), &h.events, opts).unwrap();

        assert!(!outcome.spool_pruned);
        assert!(spool_path.exists());
    }

    #[test]
    fn spool_without_session_end_is_retained() {
        // The session is still growing — its spool is still the write
        // buffer, not prunable history.
        let h = harness();
        let only_post = clean_ended_spool_lines()
            .lines()
            .next()
            .unwrap()
            .to_string()
            + "\n";
        let spool_path = write_fixture_spool(&h, &only_post);

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert!(!outcome.spool_pruned);
        assert!(spool_path.exists());
    }

    #[test]
    fn anomalous_spool_is_retained_and_noted() {
        let h = harness();
        let with_corrupt = format!("not json {{\n{}", clean_ended_spool_lines());
        let spool_path = write_fixture_spool(&h, &with_corrupt);

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert!(!outcome.spool_pruned, "anomalous spools are never pruned");
        assert!(spool_path.exists());
        let log = gurgeh_storage::event_log::read_log(&fixture_log_path(&h));
        assert!(
            log.envelopes
                .iter()
                .any(|e| e.record.kind == "ingest.noted"),
            "the anomaly is logged as ingest.noted, not silently tolerated"
        );
    }

    #[test]
    fn reingest_after_prune_appends_no_shadow_events() {
        // The spool is gone after a clean prune; re-deriving from the
        // transcript alone would mint command.executed shadows for commands
        // whose observed events are already in the log. The source
        // fingerprint makes re-ingest of unchanged sources a true no-op.
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());
        let first = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();
        assert!(first.spool_pruned, "precondition: clean prune happened");
        let before = std::fs::read(fixture_log_path(&h)).unwrap();

        let second = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert_eq!(
            second.events_appended, 0,
            "re-ingest after prune must not re-derive a different event set"
        );
        let after = std::fs::read(fixture_log_path(&h)).unwrap();
        assert_eq!(before, after, "the log is byte-identical");
    }

    // ── Timestamp-fallback guard visibility (audit §5.3 / itw18-h5) ──

    /// A transcript whose timestamps cannot be parsed gets a fabricated time
    /// window, so `merge_jj_into_sessions` skips it. That costs the user
    /// per-turn jj snapshots and the VCS-baseline unexplained-changes tier,
    /// so the count has to reach the caller that prints the ingest summary.
    #[test]
    fn ingest_counts_sessions_whose_jj_attribution_was_skipped() {
        let h = harness();
        let project_dir = TempDir::new().unwrap();

        std::fs::write(
            project_dir.path().join("unreadable-times.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"bad-1\",\"timestamp\":\"NOT-A-DATE\",\"uuid\":\"u1\",\"parentUuid\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();
        std::fs::write(
            project_dir.path().join("good-times.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"good-1\",\"timestamp\":\"2026-03-15T10:00:00.000Z\",\"uuid\":\"u1\",\"parentUuid\":null,\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();

        let result = ingest_project_opts(
            &h.store,
            FIXTURE_PROJECT,
            project_dir.path(),
            &h.events,
            IngestOptions::default(),
        )
        .unwrap();

        assert_eq!(result.sessions, 2, "both transcripts ingest normally");
        assert_eq!(
            result.jj_attribution_skipped, 1,
            "only the fabricated-window session is skipped, and the fact is reported"
        );
    }

    #[test]
    fn single_session_ingest_reports_its_own_jj_attribution_skip() {
        let h = harness();
        let transcript_dir = TempDir::new().unwrap();
        let transcript = transcript_dir.path().join("unreadable-times.jsonl");
        std::fs::write(
            &transcript,
            format!("{{\"type\":\"user\",\"sessionId\":\"bad-1\",\"timestamp\":\"NOT-A-DATE\",\"uuid\":\"u1\",\"parentUuid\":null,\"cwd\":\"{FIXTURE_PROJECT}\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n"),
        )
        .unwrap();

        let outcome = ingest_session_file(&h.store, &transcript, &h.events).unwrap();

        assert!(
            outcome.jj_attribution_skipped,
            "the Stop-hook path carries the fact too, so its callers can surface it"
        );
    }

    // ── SQ4: policy_version pin per project ─────────────────────────

    fn pin_path(h: &Harness) -> std::path::PathBuf {
        let ph = gurgeh_storage::project_hash(FIXTURE_PROJECT);
        h.store
            .layout()
            .project_log_dir(&ph)
            .join(".policy_version")
    }

    #[test]
    fn first_emission_pins_the_current_policy_version() {
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());

        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        let pinned = std::fs::read_to_string(pin_path(&h)).unwrap();
        assert_eq!(
            pinned.trim(),
            gurgeh_reader::redaction::DETECTOR_VERSION,
            "fresh captures pin the policy they were redacted under"
        );
    }

    #[test]
    fn policy_boundary_without_bump_skips_rederivation() {
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());
        std::fs::create_dir_all(pin_path(&h).parent().unwrap()).unwrap();
        std::fs::write(pin_path(&h), "some-older-policy-v0\n").unwrap();

        let outcome = ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        assert!(outcome.policy_boundary_skipped);
        assert_eq!(
            outcome.events_appended, 0,
            "re-derivation never crosses a policy boundary implicitly (SQ4)"
        );
        assert!(!fixture_log_path(&h).exists());
        assert_eq!(
            std::fs::read_to_string(pin_path(&h)).unwrap().trim(),
            "some-older-policy-v0",
            "the pin is not silently advanced"
        );
        // The regular (non-event) ingest still happened — the dashboard
        // lanes never stall on the boundary guard.
        assert!(h.store.get_session(fixture_session_id()).unwrap().is_some());
    }

    #[test]
    fn policy_bump_appends_boundary_event_and_advances_the_pin() {
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());
        std::fs::create_dir_all(pin_path(&h).parent().unwrap()).unwrap();
        std::fs::write(pin_path(&h), "some-older-policy-v0\n").unwrap();
        let opts = IngestOptions {
            policy_bump: true,
            ..Default::default()
        };

        let outcome =
            ingest_session_file_opts(&h.store, &fixture_transcript(), &h.events, opts).unwrap();

        assert!(!outcome.policy_boundary_skipped);
        assert!(outcome.events_appended > 0);
        let log = gurgeh_storage::event_log::read_log(&fixture_log_path(&h));
        let boundary = log
            .envelopes
            .iter()
            .find(|e| e.record.kind == "ingest.noted" && e.record.body["note"] == "policy-boundary")
            .expect("the boundary crossing is itself an event");
        assert_eq!(boundary.record.body["from"], "some-older-policy-v0");
        assert_eq!(
            boundary.record.body["to"],
            gurgeh_reader::redaction::DETECTOR_VERSION
        );
        assert_eq!(
            std::fs::read_to_string(pin_path(&h)).unwrap().trim(),
            gurgeh_reader::redaction::DETECTOR_VERSION
        );
    }

    // ── SQ5: per-turn emission wall time recorded ────────────────────

    #[test]
    fn emission_wall_time_is_recorded_in_the_hook_log() {
        let h = harness();
        write_fixture_spool(&h, &clean_ended_spool_lines());

        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();

        let log = std::fs::read_to_string(h.events.join("emission.log")).unwrap();
        let line = log.lines().next().expect("one emission line per Stop");
        assert!(
            line.contains("emit_ms=") && line.contains(&fixture_session_id().to_string()),
            "the canary computes p95 from these lines (SQ5 tripwire): {line}"
        );
    }

    // ── batch ingest emits too ───────────────────────────────────────

    #[test]
    fn batch_ingest_emits_v3_events_for_each_session() {
        let h = harness();
        let project_dir = TempDir::new().unwrap();
        std::fs::copy(
            fixture_transcript(),
            project_dir.path().join("session.jsonl"),
        )
        .unwrap();
        write_fixture_spool(&h, &clean_ended_spool_lines());

        let result =
            ingest_project(&h.store, FIXTURE_PROJECT, project_dir.path(), &h.events).unwrap();

        assert!(result.events_appended > 0);
        let verify = gurgeh_storage::event_log::verify_log(&fixture_log_path(&h));
        assert!(verify.chain_ok);
        assert!(verify.events > 0);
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
            h.store
                .list_prompts(&PromptFilter::default())
                .unwrap()
                .len(),
            1,
            "one prompt"
        );
    }

    // ── (b) re-ingest after approval preserves review state ─────────

    #[test]
    fn reingest_after_approval_preserves_review_state_and_never_duplicates() {
        let h = harness();
        ingest_session_file(&h.store, &fixture_transcript(), &h.events).unwrap();
        let prompts = h.store.list_prompts(&PromptFilter::default()).unwrap();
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
            h.store
                .list_prompts(&PromptFilter::default())
                .unwrap()
                .len(),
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
            h.store
                .list_prompts(&PromptFilter::default())
                .unwrap()
                .len(),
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
        let prompts_after_a = h.store.list_prompts(&PromptFilter::default()).unwrap();
        let runs_after_a = h.store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(prompts_after_a.len(), 1);
        assert_eq!(runs_after_a.len(), 1);
        let stale_prompt_id = prompts_after_a[0].id;
        let stale_run_id = runs_after_a[0].id;

        // Stop hook fires after iteration B: regroup produces {A,B}; the
        // {A}-only prompt/run ids are no longer generated and must be gone.
        ingest_session_file(&h.store, &tb, &h.events).unwrap();

        let prompts = h.store.list_prompts(&PromptFilter::default()).unwrap();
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
        let prompts = store.list_prompts(&PromptFilter::default()).unwrap();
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
        let prompts_before = h.store.list_prompts(&PromptFilter::default()).unwrap();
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
        let prompts_after = h.store.list_prompts(&PromptFilter::default()).unwrap();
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
            h.store
                .list_prompts(&PromptFilter::default())
                .unwrap()
                .len(),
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
        if !probe.is_ok_and(|o| o.status.success()) {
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
