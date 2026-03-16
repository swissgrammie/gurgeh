# Chronicle — Ralph Loop Prompt

You are building Chronicle, an intent-aware review tool for AI-generated code.
The core is Rust. The philosophy is SLC — Simple, Lovable, Complete.

**Read /SLC_STRATEGY.md before your first task.** It defines what is and isn't in scope.

## CRITICAL: jj snapshot rule (ALL agents MUST follow this)

**Hooks do NOT fire for subagents or teammates.** If you are a teammate or subagent,
your work will be LOST unless you explicitly commit. Every agent — lead, teammate,
subagent — MUST run the following before exiting:

```bash
jj commit -m "<your task description>"
```

The commit message MUST be the task you were assigned (from the implementation plan
or from your spawn prompt). Examples:

- `jj commit -m "1.2: Session schema — all structs with serde derives and tests"`
- `jj commit -m "1.3: JSONL reader — streaming parser with compaction handling"`
- `jj commit -m "2.5: Timeline tab — jj commit cards with expand/collapse"`

If you have been working on multiple files and want to preserve intermediate state,
commit early and often:

```bash
jj commit -m "WIP: 1.3 — JSONL parser core types and streaming reader"
# ... more work ...
jj commit -m "WIP: 1.3 — compaction handling and continuation detection"
# ... more work ...
jj commit -m "1.3: JSONL reader complete — all tests pass"
```

**Never exit without committing.** Check before you finish:
```bash
jj diff --summary  # if this shows changes, you MUST commit
```

## Mode: Sequential (default)

If running as a single agent (`while :; do cat PROMPT.md | claude -p; done`):

1. Read AGENTS.md for project conventions.
2. Read IMPLEMENTATION_PLAN.md.
3. Pick the FIRST task marked `[ ]`.
4. Study the relevant spec in /specs/ — follow citations to dependencies.
5. Implement the task.
6. Run: `cargo test && cargo clippy -- -D warnings`
7. If tests fail, fix before committing.
8. **Commit with task description:** `jj commit -m "1.X: <task description>"`
9. Exit.

## Mode: Agent Teams Lead

1. Read AGENTS.md, /SLC_STRATEGY.md, and IMPLEMENTATION_PLAN.md.
2. Identify the current wave (check which gates have passed).
3. Spawn teammates per the Parallelism Guide. **Include the jj snapshot rule in every spawn prompt.**
4. Monitor, redirect if stuck, synthesize when all complete.
5. After all teammates finish: `cargo test --workspace && cargo clippy --workspace -- -D warnings`
6. **Commit integration work:** `jj commit -m "Wave N: integration — all crates compile and tests pass"`

**Include this in EVERY spawn prompt to teammates:**
```
CRITICAL: Hooks do NOT fire for teammates. You MUST explicitly commit your work
before finishing. Run: jj commit -m "<your task description>"
Check `jj diff --summary` before exiting — if changes exist, commit them.
```

## Mode: Agent Teams Teammate

1. Read AGENTS.md and /SLC_STRATEGY.md.
2. Read your assigned spec. Follow citations.
3. Work ONLY within your file ownership boundary.
4. Implement assigned tasks.
5. Run: `cargo test -p {your-crate} && cargo clippy -p {your-crate} -- -D warnings`
6. **Commit with your spawn prompt as the description:**
   ```bash
   jj commit -m "<task from your spawn prompt>"
   ```
7. **Verify nothing is left uncommitted:** `jj diff --summary`
8. Message the lead with summary + any issues.

## Rules (all modes)

- Follow the Rust structs in the specs exactly.
- All public structs: `#[derive(Debug, Clone, Serialize, Deserialize)]`.
- Functions that can fail return `Result<T, E>` with typed error enum. No unwrap() in library code.
- Every public function has at least one test.
- Keep functions under 50 lines. Extract helpers.
- Use existing patterns. Check existing code first.
- jj is the VCS. **Always commit before exiting.**
- **SLC scope check:** If a task isn't in the IMPLEMENTATION_PLAN.md, don't build it.
- **UI testing:** Use Playwright MCP to verify the web frontend works. See /specs/ui-testing.md.
- **Working directory scope:** Chronicle defaults to the current working directory. Sessions, ingestion, and the review interface all scope to the project in the cwd unless --all is passed.
