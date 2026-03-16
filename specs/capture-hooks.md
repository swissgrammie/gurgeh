# Claude Code Hooks Integration

> Hooks that trigger Chronicle's processing pipeline on session lifecycle events.

## Overview

Chronicle uses two hook layers:

1. **Your existing jj hooks** (on-stop.sh, on-test-pass.sh) — these create jj commit boundaries. They are NOT Chronicle-specific; they run regardless of whether Chronicle is installed. They are the data source.

2. **Chronicle's processing hooks** — these trigger Chronicle to ingest a session when it ends. They are installed by `chronicle hooks install`.

This spec covers the second layer. The first layer is already in place (see .claude/hooks/ in the project template).

## Crate

`crates/chronicle-cli` (module: `hooks`)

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
      └─ chronicle-on-stop fires → ingests the session
          ├─ JSONL reader: parses ~/.claude/projects/ transcript
          ├─ jj reader: harvests all jj commits in session's time range
          └─ Stores assembled Session in ~/.chronicle/sessions/
```

## Chronicle Hook: chronicle-on-stop

Installed alongside the existing hooks (does not replace them).

Added to .claude/settings.json by `chronicle hooks install`:

```json
{
  "hooks": {
    "Stop": [
      {
        "matcher": "",
        "hooks": [
          { "type": "command", "command": "./.claude/hooks/on-stop.sh" },
          { "type": "command", "command": "chronicle hook-handler stop", "timeout": 30 }
        ]
      }
    ]
  }
}
```

The existing on-stop.sh fires first (creates the final jj commit), then chronicle hook-handler fires (ingests the session with all the jj boundaries included).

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
1. Snapshot current jj operation ID (stored in ~/.chronicle/jj-snapshots/{session_id}).
2. Output advisory context: "Chronicle is recording this session."
3. Exit 0.

## Installation / Uninstallation

```bash
chronicle hooks install     # adds Chronicle hooks alongside existing hooks
chronicle hooks uninstall   # removes only Chronicle hooks, preserves existing
```

## Acceptance Criteria

1. Install adds Chronicle hooks without removing existing on-stop.sh and on-test-pass.sh hooks.
2. Uninstall removes only Chronicle hooks.
3. hook-handler stop completes in under 10 seconds typical.
4. stop_hook_active=true → immediate exit 0, no processing.
5. Concurrent sessions: two Stop events for different session_ids → both processed independently.

## Test Scenarios

1. Install on fresh settings.json with existing hooks. Verify all hooks preserved.
2. Stop handler fires. Verify JSONL reader + jj reader triggered, Session produced.
3. Stop handler with stop_hook_active=true. Verify instant exit.
4. Uninstall. Verify only Chronicle hooks removed.
