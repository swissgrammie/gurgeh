# Review Workflow

> Review state for Runs and Sessions.

## Crate

`crates/chronicle-storage` (module: `review`)

## Two Levels of Review

**Run-level review (primary):** The reviewer reviews Runs. "Approve this Ralph loop run." This sets the run AND all its sessions to approved.

**Session-level review (drill-down):** For partial failure runs, the reviewer can approve passing sessions and flag failing ones individually.

## State Machine

Same as before: pending → in_review → approved/changes_requested/skipped.

## Batch Operations

```rust
/// Approve the entire run and all its sessions.
fn approve_run(run_id: Uuid, reviewer: &str) -> Result<()>;

/// Approve only sessions in this run with outcome == Success.
/// Returns the count of sessions approved.
fn approve_passing_sessions(run_id: Uuid, reviewer: &str) -> Result<u32>;

/// Skip the entire run and all its sessions.
fn skip_run(run_id: Uuid, reviewer: &str) -> Result<()>;

/// Flag all failing sessions for deeper review.
fn flag_failing_sessions(run_id: Uuid, reviewer: &str) -> Result<u32>;
```

## Acceptance Criteria

1. approve_run sets run + all sessions to approved.
2. approve_passing_sessions approves only Success sessions.
3. flag_failing_sessions sets failing sessions to changes_requested.
4. Run review status reflects aggregate: if any session is changes_requested, run is changes_requested.
