# Claude Code Hooks Integration

> **Superseded by `docs/plans/2026-07-02-hooks-capture-spike-design.md` (implemented).** That design doc — including its empirical addendum on real payload shapes — is the authority; this spec predates the prompt-centric model and the PostToolUse exit-code discovery and is kept for historical context only.

> Hooks that trigger Gurgeh's processing pipeline on session lifecycle events.

## Overview

Gurgeh uses two hook layers:

1. **Your existing jj hooks** (on-stop.sh, on-test-pass.sh) — these create jj commit boundaries. They are NOT Gurgeh-specific; they run regardless of whether Gurgeh is installed. They are the data source.

2. **Gurgeh's processing hooks** — these trigger Gurgeh to ingest a session when it ends. They are installed by `gurgeh hooks install`.

This spec covers the second layer. The first layer is already in place (see .claude/hooks/ in the project template).

## Crate

`crates/gurgeh-cli` (module: `hooks`)

## Dependencies

- /specs/capture-jsonl-reader.md — triggered by hooks
- /specs/capture-jj-reader.md — triggered by hooks
- /specs/session-schema.md — output format

## How the Two Hook Layers Work Together

```
Claude Code session active
  │
  ├─ Agent pauses / Bash completes
  │   └─ on-stop.sh / on-test-pass.sh fire
  │       └─ jj commit (creates boundary marker)
  │
  ├─ Agent pauses again
  │   └─ hooks fire again → another jj commit
  │
  └─ Session ends (Stop event)
      ├─ on-stop.sh fires → final jj commit
      └─ gurgeh-on-stop fires → ingests the session
          ├─ JSONL reader: parses ~/.claude/projects/ transcript
          ├─ jj reader: harvests all jj commits in session's time range
          └─ Stores assembled Session in ~/.gurgeh/sessions/
```

## Gurgeh Hook: gurgeh-on-stop

Installed alongside the existing hooks (does not replace them).

Added to .claude/settings.json by `gurgeh hooks install`:

```json
{
  "hooks": {
    "Stop": [
      {
        "matcher": "",
        "hooks": [
          { "type": "command", "command": "./.claude/hooks/on-stop.sh" },
          { "type": "command", "command": "gurgeh hook-handler stop", "timeout": 30 }
        ]
      }
    ]
  }
}
```

The existing on-stop.sh fires first (creates the final jj commit), then gurgeh hook-handler fires (ingests the session with all the jj boundaries included).

### hook-handler stop

Receives JSON on stdin: `session_id`, `cwd`, `transcript_path`, `stop_hook_active`.

Actions:
1. Check `stop_hook_active`. If true, exit 0 immediately.
2. Trigger JSONL reader for this session's transcript.
3. Trigger jj reader for this session's time range.
4. Assemble and store Session.
5. If AI pipeline configured, queue for async processing.
6. Exit 0.

Must complete within 30 seconds.

### hook-handler session-start

Actions:
1. Snapshot current jj operation ID (stored in ~/.gurgeh/jj-snapshots/{session_id}).
2. Output advisory context: "Gurgeh is recording this session."
3. Exit 0.

## Installation / Uninstallation

```bash
gurgeh hooks install     # adds Gurgeh hooks alongside existing hooks
gurgeh hooks uninstall   # removes only Gurgeh hooks, preserves existing
```

## Acceptance Criteria

1. Install adds Gurgeh hooks without removing existing on-stop.sh and on-test-pass.sh hooks.
2. Uninstall removes only Gurgeh hooks.
3. hook-handler stop completes in under 10 seconds typical.
4. stop_hook_active=true → immediate exit 0, no processing.
5. Concurrent sessions: two Stop events for different session_ids → both processed independently.

## Test Scenarios

1. Install on fresh settings.json with existing hooks. Verify all hooks preserved.
2. Stop handler fires. Verify JSONL reader + jj reader triggered, Session produced.
3. Stop handler with stop_hook_active=true. Verify instant exit.
4. Uninstall. Verify only Gurgeh hooks removed.
