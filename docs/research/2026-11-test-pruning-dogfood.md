# ITW-95: Test-pruning dogfood on Gurgeh's own suite

**Date:** 2026-11-02 · **Epic:** ITW-94 · **Design:** [docs/plans/2026-11-02-test-pruning-design.md](../plans/2026-11-02-test-pruning-design.md)
**Repo state measured:** e8ef2ce · **Verdict:** **GO, with six design changes (§6)**

The spike asked whether the design's signals separate the tests worth keeping from scaffold on a real, LLM-heavy codebase. It used three independent passes over Gurgeh's own 622 tests, and a reviewer agent re-derived every headline number from the raw files (§7).

## 1. Summary

| Question | Answer |
|---|---|
| How much scaffold is there? | **About 26%** (13/50 blind-labelled; 95% CI 16–40%; one labeller). Pre-July tests are 45% scaffold, while tests written under ITW tickets are 11%. Integration tests are 0%. The 40–70% prior is not supported, but it is not ruled out either. |
| Does mutation testing find redundancy? | **Yes, among tests of the same behaviour.** One greedy cover of 102 tests (16%) catches every mutant the full suite catches. |
| Is "caught 0 mutants" a safe archive signal? | **No.** 10 of the 37 tests labelled Keep caught nothing, for three reasons: sampling gaps, code cargo-mutants can't mutate (serde derives), and hazards no mutation operator models. |
| Are the tests a maintenance burden? | **Low, and mostly mechanical.** A third of the tests were edited after creation, but 231 of the 280 edits came from three repo-wide sweeps that touched production code too. Of the remaining 49 edits, the recurring cost is updating fixture struct literals after schema changes. |
| How much of the codebase is test code? | **Half:** 16,249 test LOC vs 16,357 non-test LOC. |
| Can "red-first" be observed? | **Not here.** The Claude Code transcripts for Gurgeh's own development have expired (about 30 days), so the Regression keep reason had to come from commit messages. |

## 2. Inventory and history

**Data:** `itw95/history/` (inventory.csv, churn.csv, *_stats.json, run_all.sh).

- **Suite:** 622 tests: 535 unit (inline `#[cfg(test)]`) and 87 integration. One of them is an `#[ignore]` bench.
  - Median size is 16 lines with 2 asserts.
  - 45 tests use mocks (wiremock).
- **Provenance:**
  - 22.5% of tests trace to a commit that names an ITW issue.
  - 196 tests come from commits whose message claims TDD (RED→GREEN), all from July 2026 onward. That is a claim in the commit message, not per-test evidence.
  - Authorship (agent or human) can't be determined: there is one Co-Authored-By trailer in the whole history. Every test is treated as agent-assumed.
- **Do commit messages tell the truth?** Mostly.
  - Of 13 "N new tests" claims, 10 match the diff exactly. The other three are efd1902 (13 vs 15), 36432aa (16 vs 14) and cb9bc9a (46 vs 62).
  - All 22 "N tests green" totals match the suite size at that commit.
- **Churn:**
  - 207 of 622 tests (33.3%) were edited after creation, 280 edits in total.
  - 231 of those edits come from three commits:
    - a83097b, lint adoption: 84 edits
    - 8981aff, rebrand: 77 edits
    - 3dbc486, clippy/rustfmt: 70 edits
  - These sweeps touched production code just as much, so they say nothing specific about tests.
  - That leaves 49 edits: 44 unrelated to the test's intent and 5 related. Only 8 of them touch an assertion. About 28 are struct-literal fixture updates after a schema change.
  - Caveat: only surviving tests are counted, so the cost of tests that were later deleted is not measured.
- **Runtime:** `vendored_gitleaks_ruleset_compiles_rule_for_rule` alone takes 62–79s, most of the suite's runtime. The figure was taken under mutation load, so treat it as approximate. This is a speed problem, not a pruning one.

## 3. Blind labels (50-test sample)

**Data:** `itw95/labels/`. The sample is uniform at random (`random.Random(95)`); the model labelled it without seeing any mutation data.

| Label | n | % |
|---|---|---|
| Contract | 22 | 44% |
| Hazard | 12 | 24% |
| Scaffold | 13 | 26% (CI 15.9–39.6%) |
| Regression | 3 | 6% |

- **Scaffold types:**
  - near-duplicates (6): one-row variants of table-like tests
  - trivial targets (4)
  - substring checks on static assets (3)
  - weak assertions (2)
  - one test of dead code: `parse_project_id_from_remote` has no production caller
- **Plausible range:** the four low-confidence Contract labels could plausibly be Scaffold, and the one low-confidence Scaffold could be Keep. Allowing for both gives 12–17/50, or 24–34%.
- **Weakness:** one labeller, no agreement check. The founder has not reviewed the labels; earlier attempts to review raw labels failed for UI reasons, which is what led to the behaviour-card decision (design §5.6).

## 4. Mutation kill matrix

**Data:** `itw95/mutation/`. Tool: cargo-mutants 27.1.0. Each crate's mutants were tested against every crate that depends on it, dev-dependencies included. That scoping is sound: Cargo.toml confirms only `gurgeh` (cli) depends on storage, app and reader.

| Crate mutated | Mutants run | Caught | Missed | Timeout | Unviable |
|---|---|---|---|---|---|
| storage | 265/265 | 180 | 52 | 0 | 33 |
| app | 23/23 | 23 | 0 | 0 | 0 |
| schema | 27/27 | 23 | 1 | 2 | 1 |
| cli (shards 1–2 of 8) | 170/675 | 87 | 49 | 0 | 34 |
| reader (shards 1–2 of 8) | 208/830 | 129 | 66 | 0 | 13 |
| **total** | **693/1820 (38%)** | **442** | **168** | **2** | **81** |

- **Mutation score:** 72.2% (442/612 viable).
- **Per test:**
  - 405 tests kill at least one mutant.
  - 62 have at least one unique kill; 107 mutants are killed by exactly one test.
  - 216 have zero kills, plus 1 ignored test that never runs.
- **Greedy cover:** 102 tests catch all 442 caught mutants: cli 46, reader 34, storage 16, app 4, schema 2. This is one greedy solution, not a minimum. Ties go to the alphabetically earlier name.
- **Wall time:** about 2h09m for 38% of the mutants, with `-j 4`.

### 4.1 Cross-check: labels × mutation

| Label | Zero kills | Killer | Unique killer |
|---|---|---|---|
| Scaffold (13) | **8** | 4 | 1 |
| Contract+Hazard+Regression (37) | 10 | 22 | 5 |

- **The signals agree on most scaffold:** 8 of the 13 Scaffold-labelled tests caught nothing.
- **One genuine disagreement:** `test_stats_computation`, labelled Scaffold-low, alone kills two mutants (M0255, M0359). The labeller was wrong, and the test should be kept.
- **One false disagreement:** `truncate_short_input_is_unchanged` landed in the cover only through the greedy tie-break. Its multibyte sibling kills the same two mutants.
- **Keep-labelled tests with zero kills, in three groups:**
  1. **Not measured.** 7 of the 10 are cli or reader tests, which saw a 25% sample. For example, `resolve_falls_back_to_remote_when_no_config` is zero only because `resolve_backend_for` wasn't sampled.
  2. **Blind spot in the tool.** cargo-mutants doesn't mutate serde derives or attributes. Schema has 72 tests but only 27 mutants, and 54 schema tests have zero kills. For example, `test_session_id_differs_for_different_inputs`.
  3. **Hazards no operator models.** The danger in `user_globs_extend_but_never_replace_defaults` is someone replacing `DEFAULT_DENY.chain(extra)` with `extra`, which would silently drop the `.env` protection. No mutation operator makes that edit.
- **Mutation can rate a useless test highly:** the 6 `time_ago` tests are among the strongest killers in gurgeh-app (4 of them unique killers). But `time_ago` is a Rust copy of the dashboard's JS `timeAgo()`. Nothing ships it, and it has already drifted: the JS has a "yesterday" case and handles negative ages; the Rust has neither. The tests protect a fork, not the product.

### 4.2 Full run on one behaviour (remote detection)

See §8. It was a full run of every mutant in `remote.rs` (26) and the gitlab `truncate` helper (3), done to check the sampled results on one behaviour.

## 5. What this says about "how many tests are enough"

The stopping rule in design §3 holds, with one correction. **Mutation evidence decides between tests of the same behaviour. It does not decide whether a behaviour deserves a test at all.** That second question belongs to the keep reason (Contract, Regression or Hazard), plus a new check that the code under test is reachable from production.

Rules of thumb, updated with data:
- **Unit tests, especially older ones, are where most scaffold sits:** 32% of inline unit tests, versus 0% of the 9 integration tests sampled.
- **Near-duplicate rows are the commonest scaffold type.** These are best handled by **Rewrite** into one table-driven test, not by archiving them one by one.
- **Tests of copies, mirrors and dead code are worse than none:** they make a fork look trustworthy.
- **Churn comes from fixtures, not from test count.** A `Default`-based fixture builder would have prevented about 28 of the 49 non-sweep edits.

## 6. Go / no-go: GO, with these changes to the design

1. **Three evidence states, not one number.** Every evidence line says either *measured*, *not measured* (code not mutated), or *tool can't see this* (derive, attribute, or a hazard with no operator). A "caught 0" reading is shown only when it was actually measured.
2. **Keep reason first, mutation second.** Pruning only ever proposes Archive when **both** are true: no keep reason applies, and diff-scoped mutation shows a sibling test covers everything this test catches. Diff-scoped runs are cheap: 26 mutants for all of `remote.rs` finished in minutes. So at harvest time, run every mutant on the diff, never a sample.
3. **New signal: is the code under test reachable from production?** A test whose target has no non-test caller (`time_ago`, `parse_project_id_from_remote`) gets a "tests unused code" card. It proposes archiving the function and its tests together.
4. **New Rewrite reasons:** *table-ify near-duplicates* and *literal fixture* (suggest a shared builder). These address the churn data better than archiving does.
5. **Gurgeh must keep its own copy of transcripts.** Red-first evidence couldn't be observed here because the agent's transcripts were gone. This is already implied by ITW-84's encrypted blob store; ITW-97 should depend on it.
6. **Tooling:** the analyser must key tests by full path (`crate::module::name`), not bare name. There were no collisions today, but a future duplicate would be silently merged. Add a second-labeller agreement check before quoting any scaffold rate externally.

## 7. Review

A reviewer agent recomputed every number from the raw CSV and JSON files. Its corrections are applied above:
- 216 + 1 ignored zero-kill tests (not 217)
- 10 of 13 "N new tests" claims match exactly (not 10 of 14)
- "TDD" is worded as a claim made in commit messages, not per-test evidence
- churn is "low, mostly mechanical" rather than a burden
- the greedy cover is "one solution, not a minimum"
- the scaffold CI is reported honestly

## 8. Full run: remote detection and truncate

**Data:** `itw95/mutation/cards/`.

**Scope:** every mutant in these two places, no sampling.
- `remote.rs`: 26 mutants, finished in a few minutes.
  - 18 caught, 4 missed, 4 unviable.
  - All 4 misses are in `read_origin_remote()` (shells out to `git remote get-url`). No test checks it, even though `remote.rs` has 22 tests.
- gitlab `truncate`: 3 of 3 caught, by both truncate tests.

**Per test, compared with the 25% sample:**

| Test | 25% sample | Full run | Card |
|---|---|---|---|
| detect_github_enterprise | 2 kills, 2 unique | 5 kills, **3 unique** | Keep |
| resolve_falls_back_to_remote_when_no_config | 0 kills | **5 kills, 0 unique** | Your call (contract vs fully covered) |
| detect_gitlab_self_hosted_https | 2 kills | 7 kills, 0 unique | Your call, leaning archive |
| detect_github_ssh | 0 kills | 5 kills, 0 unique | Archive (table row) |
| write_then_read_round_trips_github_backend | 0 kills | 4 kills, 0 unique, same set as its GitLab twin | Archive |

**Conclusions:**
- **Full diff-scoped runs are cheap.** They turn "0 kills" into either measured redundancy or a measured unique kill.
- **The Tests view should show gaps** (missed mutants on the diff) as well as surplus tests.
- The cards are rendered in `design/mockups/tests-view-real-evidence.html`.
