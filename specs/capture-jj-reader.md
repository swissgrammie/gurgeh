# jj Operation Log Reader

> Extracts diffs, change boundaries, and file history from jj.

## Crate

`crates/gurgeh-reader` (module: `jj`)

## Dependencies

- /specs/session-schema.md — DiffHunk, FileChange, JjChange
- /specs/capture-jsonl-reader.md — session timestamps + file ownership for attribution

## How Your Hooks Create the Data

`on-stop.sh` and `on-test-pass.sh` run `jj commit` every time Claude pauses or a Bash command completes with file changes. Each commit gets a description, timestamp, and the exact set of files changed.

## Functional Requirements

### Per-Session: Extract JjChanges

For a given session's time range:
```bash
jj log --no-graph -T 'change_id ++ "\t" ++ commit_id ++ "\t" ++ description ++ "\t" ++ committer.timestamp() ++ "\n"' -r 'committer_date(after:"{start}") & committer_date(before:"{end}")'
```

For each change: extract diff via `jj diff -r {change_id} --git`.

### Per-Run: Aggregate Diff

For a Run, compute the total diff from run start to run end:
```bash
# Find the jj state at run start and run end
# Diff between them — this is the aggregate change
jj diff --from {first_change_before_run_start} --to {last_change_in_run} --git
```

This is the "what actually changed from beginning to end" view, collapsing all intermediate steps. Exposed as `GET /api/runs/:id/diff`.

### Agent Team Attribution

**Problem:** When Agent Team teammates run simultaneously in the same repo, their jj commits overlap in time. Timestamp-based attribution is ambiguous.

**Solution: use file ownership boundaries.**

```
1. From each teammate's AgentTeamInfo, extract file_ownership (e.g., "crates/gurgeh-reader/**")
2. For each jj commit in the team run's time range:
   a. Get the list of files changed in that commit
   b. Match against each teammate's ownership glob
   c. If all files match one teammate's ownership → attribute to that teammate
   d. If files match multiple teammates → attribute to the lead (likely integration work)
   e. If no ownership matches → attribute to the lead
3. Store the attribution in JjChange (add an attributed_session_id field)
```

**Fallback (no file ownership specified):** Use the jj commit description. Hook descriptions include file paths ("impl: src/reader/jsonl.rs") — match these against teammate file ownership patterns. If still ambiguous, attribute by closest timestamp match to a session's active window.

### Merge with JSONL Data

1. jj-derived changes are authoritative for what actually changed.
2. JSONL-detected changes NOT in jj → likely reverted. Flag.
3. jj-detected changes NOT in JSONL conversation → unexplained under the shipped gate-#3 definition (VCS tier): jj-diff files minus transcript-visible changes minus prose mentions. The historical spec-file check is superseded — implemented and unit-tested but with no production caller (see /specs/ai-unexplained-changes.md).
4. **Timestamp-fallback guard:** sessions whose record timestamps fell back to ingest time (`Session::timestamps_fell_back`, set by the jsonl parser) are skipped by `merge_jj_into_sessions` — no jj_changes, no repo_roots, never the VCS tier — because fabricated windows would attribute unrelated commits (audit §5.3 / itw18-h5). The skip is named in the ingest summary and the serve-time auto-ingest, and the flag is carried on the session API.

## JjChange — Updated Struct

```rust
pub struct JjChange {
    pub change_id: String,
    pub commit_id: String,
    pub description: String,
    pub timestamp: DateTime<Utc>,
    pub files: Vec<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    /// Which session this commit is attributed to. None if ambiguous.
    pub attributed_session_id: Option<Uuid>,
    /// Which Task this snapshot belongs to (correlated by timestamp).
    #[serde(default)]
    pub task_id: Option<String>,
}
```

## Acceptance Criteria

1. 5 jj commits in time range → 5 JjChange structs.
2. No jj → graceful degradation, empty vecs.
3. Aggregate diff for a 40-session Ralph run produces a single correct diff.
4. Agent Team: 3 teammates, each with file ownership. jj commits correctly attributed.
5. Agent Team: commit touching files from 2 teammates → attributed to lead.
6. Diff extraction for 20 changed files in under 3 seconds.

## Test Scenarios

1-6 from previous version, plus:
7. **Aggregate diff for Ralph run.** 10 commits, some modifying same files. Verify aggregate shows net change only.
8. **Team attribution.** Teammate A owns `crates/reader/**`, teammate B owns `crates/storage/**`. Commit modifies `crates/reader/jsonl.rs` → attributed to A.
9. **Ambiguous team attribution.** Commit modifies files from both teammate A and B → attributed to lead.
