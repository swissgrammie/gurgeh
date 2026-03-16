# Unexplained Changes Detector

> Flag file modifications not discussed in the conversation or referenced specs.

## Crate

`crates/chronicle-reader` (module: `unexplained`) — the SLC keyword version
`crates/chronicle-ai` (module: `unexplained`) — the v2 semantic version

## SLC Version (keyword matching, no LLM)

Three-layer check for each file in files_changed:

**Layer 1 — Conversation text.** Does the filename or parent directory appear in any conversation message? "Modified src/auth/jwt.rs" → search for "jwt.rs", "jwt", "auth/jwt", "src/auth".

**Layer 2 — Referenced specs.** If this is a Ralph iteration, the first user message contains PROMPT.md, which references specs ("Read spec: /specs/capture-jsonl-reader.md"). Load that spec. Does it mention the file or its module? A spec that says "implement streaming JSONL parser in crates/chronicle-reader" explains changes to files in that directory.

**Layer 3 — Implementation plan.** Load IMPLEMENTATION_PLAN.md. Does the current task description mention the file or directory?

If ANY layer matches → `discussed_in_conversation = true`.
If NONE match → `discussed_in_conversation = false` (flagged as unexplained).

## v2 Version (LLM-assisted, supplements the above)

For files not caught by keyword matching, ask the API: "Was this file change implied by the context?" Catches: package-lock.json after "add lodash", .gitignore updates when creating new file types, etc.

## Acceptance Criteria

1. File mentioned by name in conversation → not flagged.
2. File not mentioned anywhere → flagged.
3. Ralph iteration: file in the spec's directory but not in conversation → not flagged (caught by Layer 2).
4. Ralph iteration: file in unrelated directory, not in spec → flagged.
5. SLC version runs in under 50ms per session (no LLM).
