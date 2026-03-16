# AI Summary Generation

> One-paragraph human-readable summary per Session.

## Crate

`crates/chronicle-ai` (module: `summary`)

## Dependencies

- /specs/session-schema.md — Session.summary
- /specs/ai-intent-extraction.md — ExtractedIntent

## Output

A string, 50-300 characters. Must mention: what was asked, what was produced, notable issues (failed tests, unexplained changes, compaction). Should mention specific file names.

Example: "Added cursor-based pagination to the session list API. Modified 4 files (SessionController, SessionService, tests, types). All tests passed. One unexplained change to .eslintrc."

## Acceptance Criteria

1. Summary between 50 and 300 characters.
2. Mentions at least one changed file.
3. Mentions failed tests if present.
4. Completes within 15 seconds.
