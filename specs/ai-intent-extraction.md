# AI Intent Extraction

> Parse a Session's conversation and extract the developer's stated goal, constraints, and clarifications.

## Crate

`crates/chronicle-ai` (module: `intent`)

## Dependencies

- /specs/session-schema.md — ExtractedIntent struct, Session input

## Approach

Use the Anthropic API (Claude Sonnet) with a structured prompt. Input: conversation transcript. Output: ExtractedIntent as JSON.

### Context Window Management

- Under 50K tokens: full conversation.
- 50K-150K: user messages full, assistant text truncated to 200 chars each, tool results omitted.
- Over 150K: user messages + compaction summaries only.

### Ralph Loop Sessions

For `is_ralph_iteration: true`, intent is typically the spec being implemented. Extract: "Implementing task X from IMPLEMENTATION_PLAN.md based on spec /specs/Y.md".

## Acceptance Criteria

1. "Add a search bar that filters by name" → goal contains "search" and "filter".
2. "Refactor auth but don't change the public API" → constraints include public API preservation.
3. Vague prompt ("fix the bug") → confidence < 0.5.
4. Detailed spec as first message → confidence > 0.8.
5. Completes within 30 seconds per session.

## Implementation Notes

- Use `reqwest` for HTTP. Target `claude-sonnet-4-20250514` for cost efficiency.
- Prompt stored in `prompts/intent-extraction.md` for iteration without recompile.
- Cache: hash conversation content, skip re-extraction if unchanged.
- Parse JSON response with serde. Retry once on parse failure.
