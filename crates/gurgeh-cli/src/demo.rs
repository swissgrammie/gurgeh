//! `gurgeh demo`: bundled sample sessions ingested into an ISOLATED demo
//! store, then served through the normal dashboard.
//!
//! Business anchor (`BUSINESS_PLAN.md` §9 Phase 0): without demo data,
//! activation is capped by the fraction of installers who already have
//! Claude Code history in the directory they test from. The bundled
//! fixtures make first insight unconditional and showcase the three
//! wow-moments on one screen:
//!
//! 1. **Caught failure** — an interactive session whose `pytest` output
//!    TEXT says "12 passed" but whose hook spool observed exit 1: the
//!    dashboard shows outcome `TestFailure` with `exit_code_source: observed`.
//! 2. **Ralph loop** — two loop iterations grouped into one prompt/run.
//! 3. **Unexplained change** — the agent silently edits
//!    `src/payments/legacy_reconcile.py`, a file never mentioned in the
//!    conversation; the reader flags it in `unexplained_files`.
//!
//! The demo store lives under `<gurgeh home>/demo` (see [`demo_root`]) and
//! never touches the real `~/.gurgeh` sessions or index. Everything is
//! deterministic (`UUIDv5` ids), so re-running `gurgeh demo` is idempotent.

use std::path::{Path, PathBuf};

use gurgeh_storage::LocalStore;

use crate::ingest;

/// The fake project the demo fixtures live in. Deliberately obviously fake.
pub const DEMO_PROJECT_PATH: &str = "/demo/acme-payments-api";

/// Source session id of the caught-failure story (the guided first click).
pub const CAUGHT_FAILURE_SOURCE_SESSION_ID: &str = "7f3a2b10-91c4-4d6e-8a5f-0d1e2f3a4b01";

/// Source session id of the unexplained-change story.
pub const UNEXPLAINED_SOURCE_SESSION_ID: &str = "9c8b7a65-4321-4f0e-9d8c-0a1b2c3d4e02";

/// One bundled demo session: a Claude Code transcript plus the hook-event
/// spool captured "alongside" it, so demo ingest exercises the same
/// transcript+spool merge as real capture.
#[derive(Debug)]
pub struct DemoFixture {
    pub name: &'static str,
    pub source_session_id: &'static str,
    pub transcript: &'static str,
    pub spool: &'static str,
}

/// The bundled fixtures, embedded in the binary (record shapes copied from
/// test-data/jsonl/; spool payload shapes match the Claude Code 2.1.x
/// empirical addendum in docs/plans/2026-07-02-hooks-capture-spike-design.md:
/// `tool_response` not `tool_output`, failures via `PostToolUseFailure` with
/// `error: "Exit code 1"`, `snake_case` `tool_use_id`).
pub const FIXTURES: &[DemoFixture] = &[
    DemoFixture {
        name: "interactive-caught-failure",
        source_session_id: CAUGHT_FAILURE_SOURCE_SESSION_ID,
        transcript: include_str!("../fixtures/demo/interactive-caught-failure.jsonl"),
        spool: include_str!("../fixtures/demo/interactive-caught-failure.spool.jsonl"),
    },
    DemoFixture {
        name: "interactive-unexplained",
        source_session_id: UNEXPLAINED_SOURCE_SESSION_ID,
        transcript: include_str!("../fixtures/demo/interactive-unexplained.jsonl"),
        spool: include_str!("../fixtures/demo/interactive-unexplained.spool.jsonl"),
    },
    DemoFixture {
        name: "ralph-iteration-1",
        source_session_id: "3d2c1b0a-5e6f-4a7b-8c9d-0e1f2a3b4c03",
        transcript: include_str!("../fixtures/demo/ralph-iteration-1.jsonl"),
        spool: include_str!("../fixtures/demo/ralph-iteration-1.spool.jsonl"),
    },
    DemoFixture {
        name: "ralph-iteration-2",
        source_session_id: "3d2c1b0a-5e6f-4a7b-8c9d-0e1f2a3b4c04",
        transcript: include_str!("../fixtures/demo/ralph-iteration-2.jsonl"),
        spool: include_str!("../fixtures/demo/ralph-iteration-2.spool.jsonl"),
    },
];

/// Where the demo store lives: an isolated subdirectory of the Gurgeh home.
/// `LocalStore::open(demo_root)` then creates its OWN sessions/index under
/// it — the real store at the home root is never touched.
pub fn demo_root(gurgeh_home: &Path) -> PathBuf {
    gurgeh_home.join("demo")
}

/// Store id (`UUIDv5`, same derivation as ingest) for a demo source session —
/// also the spool file key under `<demo_root>/events/`.
pub fn demo_session_id(source_session_id: &str) -> uuid::Uuid {
    gurgeh_schema::Session::new(source_session_id.to_string(), DEMO_PROJECT_PATH.to_string()).id
}

/// What [`prepare_demo_store`] ingested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoReport {
    pub sessions: u32,
    pub runs: u32,
    pub prompts: u32,
    pub unexplained: u32,
}

/// Write the embedded fixtures under `demo_root` (transcripts + hook-event
/// spools) and ingest them into a store rooted THERE. Deterministic ids make
/// re-running idempotent: same sessions, same runs/prompts, review state
/// preserved.
pub fn prepare_demo_store(demo_root: &Path) -> Result<DemoReport, Box<dyn std::error::Error>> {
    let transcripts_dir = demo_root.join("transcripts");
    let events_dir = demo_root.join("events");
    std::fs::create_dir_all(&transcripts_dir)?;
    std::fs::create_dir_all(&events_dir)?;

    for fixture in FIXTURES {
        std::fs::write(
            transcripts_dir.join(format!("{}.jsonl", fixture.source_session_id)),
            fixture.transcript,
        )?;
        // Spool files are keyed by the store's UUIDv5 session id — the same
        // derivation the hook handler uses — so ingest finds and merges them.
        std::fs::write(
            events_dir.join(format!(
                "{}.jsonl",
                demo_session_id(fixture.source_session_id)
            )),
            fixture.spool,
        )?;
    }

    let store = LocalStore::open(demo_root)?;
    let result = ingest::ingest_project(&store, DEMO_PROJECT_PATH, &transcripts_dir, &events_dir)?;

    Ok(DemoReport {
        sessions: result.sessions,
        runs: result.runs,
        prompts: result.prompts,
        unexplained: result.unexplained,
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use gurgeh_schema::{ExitCodeSource, PromptType, ReviewStatus, RunType, SessionOutcome};
    use gurgeh_storage::{PromptFilter, RunFilter, SessionFilter, SessionStore};
    use tempfile::TempDir;

    /// A fake `~/.gurgeh` home with the demo prepared under its demo root.
    fn prepared() -> (TempDir, PathBuf, DemoReport) {
        let home = TempDir::new().unwrap();
        let root = demo_root(home.path());
        let report = prepare_demo_store(&root).unwrap();
        (home, root, report)
    }

    // ── store isolation ─────────────────────────────────────────────

    #[test]
    fn demo_root_is_an_isolated_subdirectory_of_the_gurgeh_home() {
        let home = Path::new("/home/x/.gurgeh");
        let root = demo_root(home);
        assert_eq!(root, Path::new("/home/x/.gurgeh/demo"));
        assert_ne!(root, home, "demo store must not be the real store");
    }

    #[test]
    fn prepare_writes_nothing_outside_the_demo_root() {
        let (home, _root, _report) = prepared();
        // The real store root (the fake gurgeh home) must contain ONLY the
        // demo subdirectory — no sessions/, no index.db, nothing.
        let entries: Vec<String> = std::fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries,
            vec!["demo".to_string()],
            "demo prepared files outside its isolated root: {entries:?}"
        );
    }

    // ── fixtures parse into the expected shape ──────────────────────

    #[test]
    fn fixtures_ingest_into_expected_session_run_prompt_counts() {
        let (_home, _root, report) = prepared();
        assert_eq!(report.sessions, 4, "4 bundled sessions");
        assert_eq!(
            report.runs, 3,
            "2 interactive runs + 1 Ralph run (2 iterations)"
        );
        assert_eq!(report.prompts, 3, "2 interactive prompts + 1 Ralph prompt");
        assert_eq!(report.unexplained, 1, "exactly one unexplained file");
    }

    // ── wow-moment (a): observed exit 1 behind success-looking text ─

    #[test]
    fn caught_failure_session_has_observed_exit_1_and_test_failure_outcome() {
        let (_home, root, _report) = prepared();
        let store = LocalStore::open(&root).unwrap();
        let session = store
            .get_session(demo_session_id(CAUGHT_FAILURE_SOURCE_SESSION_ID))
            .unwrap()
            .expect("caught-failure session stored");

        let pytest = session
            .commands
            .iter()
            .find(|c| c.command.starts_with("pytest"))
            .expect("pytest command stored");
        assert!(
            pytest.stdout.as_deref().unwrap_or("").contains("12 passed"),
            "the transcript text must LOOK like success — that's the demo"
        );
        assert_eq!(pytest.exit_code, Some(1), "hook spool observed exit 1");
        assert_eq!(
            pytest.exit_code_source,
            Some(ExitCodeSource::Observed),
            "exit code attributed to observation, not text inference"
        );
        assert_eq!(session.outcome, SessionOutcome::TestFailure);
    }

    // ── wow-moment (b): Ralph loop grouped into one prompt ──────────

    #[test]
    fn ralph_iterations_group_into_one_two_session_prompt_and_run() {
        let (_home, root, _report) = prepared();
        let store = LocalStore::open(&root).unwrap();

        let ralph_prompts: Vec<_> = store
            .list_prompts(&PromptFilter::default())
            .unwrap()
            .into_iter()
            .filter_map(|entry| store.get_prompt(entry.id).unwrap())
            .filter(|p| matches!(p.prompt_type, PromptType::RalphLoop { .. }))
            .collect();
        assert_eq!(ralph_prompts.len(), 1, "one Ralph prompt");
        assert_eq!(
            ralph_prompts[0].prompt_type,
            PromptType::RalphLoop { iteration_count: 2 }
        );
        assert_eq!(ralph_prompts[0].session_ids.len(), 2);

        let ralph_runs: Vec<_> = store
            .list_runs(RunFilter::default())
            .unwrap()
            .into_iter()
            .filter_map(|entry| store.get_run(entry.id).unwrap())
            .filter(|r| r.run_type == RunType::RalphLoop)
            .collect();
        assert_eq!(ralph_runs.len(), 1, "one Ralph run");
        assert_eq!(ralph_runs[0].session_ids.len(), 2);
    }

    // ── wow-moment (c): genuinely unexplained file change ───────────

    #[test]
    fn unexplained_change_is_flagged_on_its_run() {
        let (_home, root, _report) = prepared();
        let store = LocalStore::open(&root).unwrap();

        let session = store
            .get_session(demo_session_id(UNEXPLAINED_SOURCE_SESSION_ID))
            .unwrap()
            .expect("unexplained-change session stored");
        let run = store
            .get_run(session.run_id.expect("session grouped into a run"))
            .unwrap()
            .expect("run stored");
        assert_eq!(
            run.unexplained_files,
            vec!["src/payments/legacy_reconcile.py".to_string()],
            "the silently edited file — and ONLY it — is flagged"
        );

        // The other two stories must stay clean: exactly one unexplained
        // file across the whole demo store.
        let total: usize = store
            .list_runs(RunFilter::default())
            .unwrap()
            .into_iter()
            .filter_map(|entry| store.get_run(entry.id).unwrap())
            .map(|r| r.unexplained_files.len())
            .sum();
        assert_eq!(total, 1);
    }

    // ── idempotent re-run ───────────────────────────────────────────

    #[test]
    fn re_preparing_the_demo_store_is_idempotent_and_preserves_review_state() {
        let (_home, root, first) = prepared();
        let store = LocalStore::open(&root).unwrap();

        // Review a prompt between runs — re-preparing must not reset it.
        let prompt_id = store.list_prompts(&PromptFilter::default()).unwrap()[0].id;
        store.approve_prompt(prompt_id, "demo-reviewer").unwrap();
        drop(store);

        let second = prepare_demo_store(&root).unwrap();
        assert_eq!(first, second, "identical report on re-run");

        let store = LocalStore::open(&root).unwrap();
        assert_eq!(
            store.list_sessions(SessionFilter::default()).unwrap().len(),
            4,
            "no duplicate sessions"
        );
        assert_eq!(
            store.list_prompts(&PromptFilter::default()).unwrap().len(),
            3,
            "no duplicate prompts (deterministic ids)"
        );
        let reviewed = store
            .get_prompt(prompt_id)
            .unwrap()
            .expect("same id lives on");
        assert_eq!(
            reviewed.review.status,
            ReviewStatus::Approved,
            "re-running the demo must not reset review decisions"
        );
    }
}
