# Unexplained Changes Detector

> Flag file modifications not discussed in the conversation or visible in the transcript.

## Crate

`crates/gurgeh-reader` (module: `unexplained`) — the shipped gate-#3 definition.

## Shipped definition (gate #3, BUSINESS_PLAN §8 Phase 0 item 3)

**"Unexplained = VCS-diff files minus transcript-visible changes, word-boundary matching."**
`unexplained_files_for` (unexplained.rs) switches on whether the session set
carries jj snapshots:

### VCS tier (`vcs_tier`)

When jj snapshots exist for the session set, the jj diff is the baseline:

1. Collect every jj change file across the sessions (repo-root scoped; each
   change is tagged with the root it came from, ITW-62).
2. A file is **explained** if it is:
   - **transcript-visible** — present in `files_changed` (an Edit/Write call or
     a bash-extracted file op, so the reviewer can see the change in the
     transcript), or
   - **prose-mentioned** — the discussed haystack mentions its path or stem.
3. Everything else in the jj diff is flagged unexplained.

Word-boundary matching is implemented as path-token-boundary + mutual path-suffix
matching (`text_mentions_path`, jsonl.rs), plus stem matching with strict
boundaries (`stem.len() >= 3`). The discussed haystack is conversation prose plus
the explicit targets of NON-mutating tool calls (Read/Grep/...) — a mutating call
(Edit/Write/Bash) never explains the very file it changed, which would make the
flag self-defeating (`discussed_haystack`, jsonl.rs).

### Transcript tier (`transcript_tier`) — degraded, no VCS data

Without a VCS baseline the feature is best-effort: `files_changed` entries whose
`discussed_in_conversation == Some(false)` and whose path was never mentioned in
prose or targeted by a non-mutating tool call. Scoped to the repo: writes to
`/tmp`, `~/.gstack` state, memory dirs and other out-of-repo locations are not
code-review material and never flag.

A session set uses the transcript tier when **no** session has jj snapshots
(any session with jj changes upgrades the whole set to the VCS tier).

## Timestamp-fallback guard

Session windows built from fabricated times (unparseable transcript timestamps
falling back to ingest-time `Utc::now()`) would attribute unrelated jj commits —
bogus VCS-baseline flags. Sessions whose timestamps fell back
(`Session::timestamps_fell_back`, set by the jsonl parser) are skipped by
`merge_jj_into_sessions` and therefore never enter the VCS tier (audit §5.3).

The skip is never silent: the ingest summary and the serve-time auto-ingest
print how many sessions lost jj attribution and why, and the flag is carried on
the session API (`GET /api/sessions/{id}` and `GET /api/prompts/{id}/sessions`)
so the dashboard can label the degraded tier per session.

## Superseded Layers 2/3 (test-only, not production)

An earlier spec draft defined three "layers" of explanation: conversation text
(Layer 1), referenced spec files (Layer 2), and IMPLEMENTATION_PLAN.md (Layer 3).
Production implements the approved gate-#3 definition above instead.

**Layers 2/3 are superseded**: `check_specs_for_files` / `extract_spec_references`
(jsonl.rs) are implemented and unit-tested but have **no production caller** —
they exist only as test fixtures for the historical acceptance criteria. The
approved gate-#3 definition (VCS baseline + transcript degraded tier) replaces
them; do not wire spec-file awareness into the production path without a new
decision. This paragraph is the marker of that supersession.

## Acceptance Criteria (shipped behavior)

1. File mentioned by name in conversation prose → not flagged (VCS tier: prose
   mention explains a jj-diff file; transcript tier: `discussed == true`).
2. File changed by a transcript-visible Edit/Write/Bash → not flagged in the VCS
   tier (visible by construction), even when never named in prose.
3. jj-diff file with no transcript trace and no prose mention → flagged (the
   headline VCS-tier flag).
4. Mutating tool calls never explain the file they changed.
5. Out-of-repo writes (`/tmp`, state dirs) → never flagged.
6. Stem mention ("Created SearchBar component") explains SearchBar.tsx; a
   substring inside a longer token ("reconfig.rsync" ⊅ "config.rs") does not.
7. SLC version runs without an LLM call.

## Historical acceptance criteria (Layers 2/3 — superseded, kept for tests)

4. Ralph iteration: file in the spec's directory but not in conversation → not
   flagged (caught by Layer 2). — *test-only today; see supersession above.*
5. Ralph iteration: file in unrelated directory, not in spec → flagged.
   — *test-only today.*
