# AI Triage Scoring

> Score sessions on risk, novelty, coverage to prioritize review.

## Crate

`crates/chronicle-ai` (module: `triage`)

## Dependencies

- /specs/session-schema.md — TriageScore, Session
- /specs/ai-intent-extraction.md — ExtractedIntent for coverage
- /specs/session-storage.md — session history for novelty

## Scoring

**Risk (0-100):** Security-sensitive files, DB migrations, infra files, large changes, destructive commands, many compactions → high. Test-only, docs-only, small focused change → low.

**Novelty (0-100):** Files never touched in previous sessions, new deps, new file types → high. Same files as recent sessions → low. Requires session history query.

**Coverage (0-100):** All mentioned files modified, tests added, agent completed, tests passed → high. Mentioned files untouched, abrupt end, tests not run → low. Requires ExtractedIntent.

**Priority = risk×0.5 + novelty×0.2 + (100-coverage)×0.3**

**needsHumanReview = priority > 50 OR risk > 70 OR coverage < 40**

### Two Stages

Stage 1 — heuristic (instant, no API): risk + novelty from file patterns and session history.
Stage 2 — LLM-assisted (async): coverage from intent vs changes comparison.

### jj Changes as Triage Signal

The number and pattern of jj hook commits adds signal:
- Many small commits with test passes → systematic, lower risk.
- Few large commits → big leaps, higher risk.
- Commits with no test runs → no backpressure, higher risk.
- Commits that revert previous work → agent was struggling, higher risk/novelty.

## Acceptance Criteria

1. Test-only changes → risk < 30.
2. Auth + .env changes → risk > 70, needs_human_review=true.
3. First time touching src/payments/ → novelty > 60.
4. Heuristic stage under 50ms per session.
