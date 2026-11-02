# Test Pruning — Research + Design

**Status:** APPROVED (2026-11-02; TQ1–TQ6 decided as recommended) · **Linear:** epic ITW-94 (see §9)
**Founder brief:** "LLMs produce too many tests and these unit tests quickly become a burden to ongoing work and changes. It is ok for an LLM such as Claude to generate tests but not all of them should be checked in. Build a capability that allows us to prune tests that are created in Gurgeh."

---

## 1. One-line idea

**Generate freely, commit deliberately.** An agent's tests have two jobs: proving the work right now (scaffolding) and guarding behaviour from now on (contract). Only the second job needs to be in the repo. Gurgeh already keeps the *evidence* of the first job, so it can let the scaffolding go.

That last point is the product wedge. Today a team keeps every agent test partly because deleting one feels like deleting the proof that the work was checked. In Gurgeh the proof lives in the per-turn record: the test file, the command that ran it, the observed exit code, red then green. The repo no longer has to be the archive.

## 2. What the research says

The evidence is real but young. Most of it measures test *quality*. Almost nothing measures long-run *maintenance cost* yet, and that gap is something Gurgeh is placed to fill (§6.6).

### 2.1 Agents write more tests, and more fragile ones

| Finding | Source |
|---|---|
| 23% of coding-agent commits touch tests vs 13% of non-agent commits. 36% of agent test commits add mocks vs 26% for humans. The authors conclude agent tests may rely too heavily on mocks. MSR 2026, 1.2M commits, 2,168 repos | [Hora & Robbes, arXiv 2602.00409](https://arxiv.org/abs/2602.00409) |
| 179,732 agent-written vs 24,941 human Python test artifacts. Agents use unrecognised assertion patterns 8× as often (11.58% vs 1.46%) and carry more non-determinism risk (file I/O, unseeded randomness). The authors say long-run maintenance cost of agent suites is unknown and should be tracked through removal/rewrite/disable rates | [Jhanglani et al., arXiv 2607.12068](https://arxiv.org/abs/2607.12068) |
| LLM tests lean on surface cues. Across 8 models and 22,374 program variants, they lose regression-catching power as code evolves. Secondary summaries' figures disagree, so only the direction is cited here | [Haroon et al., arXiv 2603.23443](https://arxiv.org/abs/2603.23443) |
| LLM tests carry the classic smells (Magic Number Test, Assertion Roulette, Lazy Test) at rates that track human code, i.e. they learned our habits | [Ouédraogo et al., arXiv 2410.10628](https://arxiv.org/abs/2410.10628); [Siddiq et al., arXiv 2305.00418](https://arxiv.org/abs/2305.00418) |
| On SWE-bench, agent-generated tests accept patches that later fail the real tests (21.8% overfitting for one Claude 3.7 setup) | [arXiv 2511.16858](https://arxiv.org/pdf/2511.16858) |
| Practitioner reports: asking Claude Code for fewer tests produced more; CLAUDE.md is "advice, not a lock". One small mutation experiment found 4 of 23 Claude tests (17%) killed nothing | [DEV: "Your agent wrote 1,800 tests"](https://dev.to/honeykiran/your-agent-wrote-1800-tests-almost-none-of-them-matter-2487), [ontestautomation.com](https://www.ontestautomation.com/writing-tests-with-claude-code-part-1-initial-results/), [HN thread](https://news.ycombinator.com/item?id=47550902) (anecdotal) |

### 2.2 Most generated tests don't earn a place, even at Meta

Meta's TestGen-LLM is the best industrial evidence for "generate many, keep few". It runs every candidate through objective filters before a human sees it: builds, passes reliably, adds coverage. In the Reels/Stories trial **75% built, 57% passed reliably, 25% increased coverage**. Three in four generated tests were discarded *before* review, and engineers then accepted 73% of what survived. [Alshahwan et al., FSE 2024, arXiv 2402.09171](https://arxiv.org/abs/2402.09171)

Gurgeh's version of this is the same funnel, applied after the agent has already written the tests rather than inside a generator.

### 2.3 What makes a test worth keeping

- **Beck's cost rule:** "I get paid for code that works, not for tests, so my philosophy is to test as little as possible to reach a given level of confidence." Skip tests for mistakes you don't make; be careful with complicated conditionals. ([2010 SO answer, reposted](https://news.obeosoft.com/post/i-get-paid-for-code-that-works-not-for-tests-so-my-philosophy-is-to-test-as-little-as-possible-to))
- **Change-detector tests are harmful** (Google Testing on the Toilet, 2015): tests that mirror the implementation fail on every refactor and catch no bugs. ([testing.googleblog.com](https://testing.googleblog.com/2015/01/testing-on-toilet-change-detector-tests.html))
- **Khorikov's four pillars** (*Unit Testing Principles, Practices, and Patterns*, 2020): protection against regressions × resistance to refactoring × fast feedback × maintainability. The value is a *product*: a test that scores zero on any pillar is worth zero, however good it is on the rest. Change-detectors score zero on resistance to refactoring.
- **Flaky tests have real cost.** Google reported ~16% of its tests showed some flakiness and most pass→fail transitions were flakes (Micco, GTAC/Testing Blog 2016; figures via secondary sources).

### 2.4 How to prune safely

- **Coverage is not enough.** Removing tests whose coverage is subsumed by others can lose real fault detection. Results across studies conflict, and an industrial study (Teamscale 2020) saw >70% size reduction with *substantial* fault-detection loss. ([Teamscale PDF](https://teamscale.com/hubfs/26978363/Publications/2020-test-suite-minimization-swqd.pdf), [arXiv 2408.13517](https://arxiv.org/pdf/2408.13517))
- **Mutation score is the better yardstick.** Reductions that preserve the mutation kill set keep fault detection much better. ([arXiv 2408.13517](https://arxiv.org/pdf/2408.13517); Groce et al. ASE 2016)
- **Mutation testing scales if scoped to the diff.** Google mutates only changed lines, one mutant per line, at code review. Its feedback loop suppressed unhelpful mutants and raised reported usefulness from ~20% to ~80%. ([State of Mutation Testing at Google, ICSE-SEIP 2018](https://research.google/pubs/pub46584/); [Practical Mutation Testing at Scale, TSE 2021](https://homes.cs.washington.edu/~rjust/publ/practical_mutation_testing_tse_2021.pdf))

## 3. How many tests are enough?

Not a number. A **stopping rule**:

> A change has enough tests when every behaviour a caller relies on is pinned by at least one test that **(a) fails when that behaviour breaks** and **(b) still passes when the code is refactored without changing that behaviour.** Any further test must earn its place by catching something no other test catches.

Three keep reasons, and only three:

| Keep reason | What it means | How Gurgeh can tell |
|---|---|---|
| **Contract** | Pins a behaviour at a module boundary that callers depend on (public API, CLI output, file format, wire schema) | Test exercises a public item; survives refactor; kills ≥1 mutant no other test kills |
| **Regression** | Reproduces a bug that actually happened | Observed red in the session *on the pre-fix code*, green after, and the prompt is a fix |
| **Hazard** | Guards a branch-heavy or high-cost-of-failure spot (Beck's "complicated conditionals"; parsers, money, security, redaction) | Unique mutant kills inside a function with high branch count, or path in a configured hazard list (`.gurgeh/tests.toml`) |

Everything else is **scaffold**: valuable while the agent worked, archived afterwards.

### Rules of thumb for one agent change (to be validated by §7)

- **~1 test per new observable behaviour**, at the highest boundary where it's still fast. Deep modules need fewer tests than shallow ones.
- **+1 per bug fixed**, written red-first.
- **Boundary/edge tests only where the code branches on them.** One per branch, not one per imaginable input.
- **0 for trivial code**: getters, constructors, wiring, framework config, "file exists", "returns without error".
- **Agent default should be a budget, not a target.** Meta's funnel kept ~25%. The 17% dead-weight experiment is a floor. The hypothesis was that **40–70% of agent-added tests are scaffold.**
  - **ITW-95 measured about 26%** (95% CI 16–40%, one labeller): 45% among pre-July tests, 11% among ticketed ones, 0% among integration tests. See [the dogfood report](../research/2026-11-test-pruning-dogfood.md).
- **(ITW-95) Fold near-duplicate rows into one table-driven test** rather than archiving them one by one. Near-duplicates are the commonest kind of scaffold.
- **(ITW-95) A test of code nothing ships is worse than no test.** Check that the code under test has a production caller.
- **(ITW-95) Mutation evidence ranks tests of the same behaviour.** It can't say whether a behaviour deserves a test, because derives and some hazards are invisible to it.

### What "too many" costs, so we can measure it

1. **Change friction:** tests edited in a prompt whose *intent* wasn't about that behaviour (change-detector signature).
2. **Review load:** test lines a human must read per prompt; agent-written test volume often exceeds the code under test.
3. **Feedback time:** suite runtime and CI minutes.
4. **False alarms:** flake rate; failing tests "fixed" by editing the assertion rather than the code.
5. **Agent context:** every extra test file is tokens the next agent reads and may "update" needlessly.

## 4. What Gurgeh already has

- Every tool call with file changes per prompt/task (`FileChange`, `DiffHunk`), with jj snapshots per turn.
- Every command with **observed** exit codes and stdout (`CommandExecution`, `ExitCodeSource::Observed`), and test-command detection (`is_test_command`, `crates/gurgeh-reader/src/jsonl.rs:1076`).
- Prompt intent and plan text (QRSPI plan-vs-diff design, `2026-07-31-qrspi-verification-layer-design.md`).
- `gurgeh commit` as the point where agent work becomes team history. **That's where pruning belongs.**
- Content-addressed v3 event log, so archived scaffold tests can be referenced by hash and are tamper-evident.
- Its own suite of **622 tests** (2026-11-02, `cargo test --workspace -- --list`), almost all agent-written: a ready dogfood corpus.

## 5. Design

### 5.1 Principles

1. **Never delete silently.** Gurgeh proposes, a human decides (Gurgeh is the decider). Default action is *propose*.
2. **Observed, not narrated.** Classifications come from runs Gurgeh observed (exit codes, mutation runs), not from the agent's claims about its tests.
3. **Pruned ≠ lost.** Every pruned test is archived with its evidence and restorable with one command.
4. **Mutation over coverage** for any "redundant" verdict (§2.4).
5. **Local-only.** Analysis runs on the developer's machine. No test code or source leaves it (same boundary as ITW-84).
6. **Tooling, not advice**, for steering agents (§2.1: CLAUDE.md is not a lock).

### 5.2 Pipeline

```
capture (exists)          inventory              classify                      decide                 archive / measure
──────────────────    ─────────────────    ─────────────────────────    ───────────────────    ─────────────────────
tool calls, diffs  →  tests added/edited →  evidence per test:        →  keep / prune / rewrite →  pruned tests → blob store
observed commands     per prompt, per        red-first?  smells?          per prompt, at            + evidence, restorable;
jj snapshots          test fn, attributed    unique mutant kills?         `gurgeh commit`           burden metrics over time
                      to agent/human         runtime, flake               (board + CLI)
```

### 5.3 Inventory (per prompt)

`TestArtifact { id, path, name, language, framework, added_in_prompt, author: agent|human, lines, first_seen_snapshot }`

- Detection by path convention + AST-light parsing: Rust `#[test]`/`#[tokio::test]`, `tests/*.rs`; Python `test_*.py` + `def test_`; JS/TS `*.test.*`/`*.spec.*` + `it(`/`test(`; Go `_test.go` + `func Test`.
- Attribution reuses Gurgeh's existing per-tool-call file change attribution.
- Runs: link `CommandExecution`s to tests by parsing runner output (`test foo ... ok`, pytest `PASSED`, jest JSON when available).

### 5.4 Evidence signals

| Signal | Cost | Meaning | Feeds |
|---|---|---|---|
| **Red-first** | free (already captured) | Was this test ever observed failing before the code made it pass? A never-red test has no evidence it *can* fail | Regression keep / scaffold suspicion |
| **Static smells** | cheap | No/weak assertions; tautology (expected value computed by the code under test); mock-of-internal / over-mocking; asserts on private calls/order (change-detector); trivial target (getter, ctor, "exists", "no error"); near-duplicate of another test (token/AST similarity); magic-number + assertion roulette | Scaffold / rewrite |
| **Boundary level** | cheap | Does it exercise a public item (contract) or a private helper? | Contract keep |
| **Unique mutant kills** (diff-scoped) | opt-in, budgeted | Mutate changed lines only, one mutant per line (Google). Kill matrix per test. A test with zero *unique* kills is redundant | Contract/hazard keep vs redundant |
| **Runtime + flake** | free / over time | Observed duration; pass/fail flips without code change | Burden |
| **Churn** | over time | Edited in later prompts whose intent wasn't that behaviour | Change-detector, burden |

Mutation tools: `cargo-mutants` (Rust), `mutmut` (Python), Stryker (JS/TS). Gurgeh orchestrates them and reads their output; it doesn't implement mutation itself.

### 5.5 Verdicts

`Keep(Contract | Regression | Hazard)` · `Prune(Scaffold | Redundant | Trivial)` · `Rewrite(ChangeDetector | Flaky | Smell)` · `Unknown` (insufficient evidence: shown, never auto-pruned).

Each verdict carries its reasons (the signals) so the human sees *why*, in the same frame. That's the Gurgeh pattern, like claim-vs-exit-code.

**Minimal set:** among a prompt's new tests, greedy set cover over the mutant kill matrix, preferring contract-level, faster, smell-free tests. Report "these 6 of 23 kill every mutant the 23 kill".

### 5.6 Decide and harvest, at commit

```
$ gurgeh tests <prompt>            # report: inventory + verdicts + reasons
$ gurgeh tests <prompt> --mutate   # add diff-scoped mutation evidence (opt-in, time-budgeted)
$ gurgeh commit <prompt> --harvest # interactive: keep the proposed set, override per test
$ gurgeh tests restore <test-id>   # bring an archived test back into the working copy
$ gurgeh tests audit [--since]     # backlog: existing agent-authored tests, same verdicts
```

- **Harvest mechanics (jj):** pruned test code is removed from the change being committed. Its content and evidence (runs, exit codes, kill matrix) go into Gurgeh's blob store, keyed by content hash and linked to the prompt. Restore re-applies it. The scaffold tests also remain in the jj op log, but Gurgeh's archive is the durable, searchable copy.
- **Board:** decided 2026-11-02: **behaviour cards** (direction A). Mockup: `design/mockups/tests-view-behaviour-cards.html`.
  - *Entry:* a sidebar "Tests" panel on the prompt page, next to Unexplained changes: "14 new · Keep 6 · Archive 7 · Your call 1 — the kept tests still catch everything the 14 catch".
  - *Tests view:* one card per **behaviour protected**, not per test. The card header is a plain sentence ("Protects: GitHub Enterprise hosts are recognised as GitHub") plus the code under test. Under it, each test shows Gurgeh's recommendation (Keep/Archive, with a sub-reason: contract / regression / duplicate / trivial), a one-line why, and evidence in plain words: "catches N planted bugs no other test catches", "seen failing before the fix, then passing", "same check as X, different input". The test and the code it checks open side by side.
  - *Attention order:* "Your call" (low-confidence) cards come first; everything else can be taken with **Accept suggestions**.
  - *Why:* in the ITW-95 labelling attempt the founder found a bare test (code with no context and no recommendation) impossible to judge. The unit of attention is the behaviour, the same idea as the directory cards in `design/DESIGN_RATIONALE.md`.
  - The `--harvest` terminal flow reuses the same suggestions and wording.
  - Commit trailer: `Gurgeh-Tests: kept=6 archived=7 (sha256:…)`.
  - Implied requirement for ITW-96/97: each test must be mapped to the **function it exercises** and given a one-sentence "protects" description. Generate it from the test name, its asserts and the code under test, and let the reviewer edit it.

### 5.7 Steering the agent (later)

- `.gurgeh/tests.toml`: per-prompt budget, red-first requirement, hazard paths, language toggles.
- Claude Code hooks: `PostToolUse` on a test-file write reports budget status to the agent; optional `Stop` hook summarises "you added 23 tests; 6 are proposed for keep" so the agent can consolidate *before* review.
- Optional emitted guidance for CLAUDE.md/AGENTS.md describing the three keep reasons, but enforcement stays in tooling.

### 5.8 Burden over time

Metrics per repo: tests added/archived/restored per week, churn of agent tests in unrelated prompts, suite runtime trend, flake count, test:code line ratio of agent changes. This answers the open research question in §2.1 (long-run maintenance cost) with real data. It's also an Honesty-Index-style publishable number.

### 5.9 Team sharing tie-in (ITW-84)

When a prompt is published to a team feed, the archive of its scaffold tests and their evidence travels in the encrypted blob, so reviewers see "verified by 23 tests, 6 kept" without the 17 landing in trunk.

## 6. Risks

| Risk | Mitigation |
|---|---|
| Pruning removes a test that would have caught a future bug | Mutation-preserving minimal set; `Unknown` never pruned; hazard paths always keep; restore is one command; §7 measures escape rate |
| Mutation runs are slow | Diff-scoped, one mutant per line, time budget, opt-in, cached by content hash |
| Test-run attribution from stdout is brittle across runners | Start with Rust (`cargo test` libtest output, dogfood) + pytest; prefer machine-readable reporters (`--format json`, junit XML) when the agent used them |
| Developers distrust "delete tests" | Default is *propose*; archive is visible; language is "archive", not "delete"; show evidence |
| Static smell heuristics have false positives | Smells only ever produce `Rewrite`/suspicion, never `Prune` on their own |
| Agents game a budget (giant multi-assert tests) | Assertion-roulette smell + one-behaviour-per-test check |

## 7. Validation first: dogfood on Gurgeh

Before building the UI, measure on Gurgeh's own 622 tests:

1. Inventory + attribution: how many were agent-written, and in which prompts.
2. Run `cargo-mutants` (scoped per crate) to get the kill matrix; compute the minimal mutation-preserving set.
3. Count never-red tests from Gurgeh's own captured sessions.
4. Churn: how often agent tests were edited in unrelated later prompts.
5. Report: % prunable, runtime saved, mutation score retained. Decide from data whether the 40–70% hypothesis holds.

If the numbers are strong, that's also launch content. Only publish what the data shows.

## 8. Decisions (founder review, 2026-11-02)

All six were accepted as recommended.

| # | Question | Decision |
|---|---|---|
| TQ1 | Default action at commit: propose only, or auto-archive scaffold unless overridden? | **Decided:** **Propose only** in v1; revisit after dogfood |
| TQ2 | Where do pruned tests live? Gurgeh blob store / a non-CI `scaffold/` dir in the repo / an abandoned jj sibling change | **Decided:** **Gurgeh blob store** (+ jj op log as backup); a repo dir re-creates the burden |
| TQ3 | Mutation testing: on by default or opt-in? | **Decided:** **Opt-in** (`--mutate`), time-budgeted; static + red-first are free defaults |
| TQ4 | Steer agents with blocking hooks or advisory only? | **Decided:** **Advisory** first; blocking is a team policy option later |
| TQ5 | v1 languages | **Decided:** **Rust + Python**, then JS/TS (Stryker), Go |
| TQ6 | Apply to human-written tests? | **Decided:** **Audit shows them, but verdicts default to Keep** for human-authored tests |

## 9. Linear

Epic **ITW-94** with sub-issues ITW-95 – ITW-102 (validation spike, inventory, red-first + smells, mutation evidence, harvest at commit, board panel, burden metrics + audit, agent steering). See the epic for dependencies.
