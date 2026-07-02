# CI + Install Story Implementation Plan (Phase 0)

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Stand up the greenfield CI + release pipeline from BUSINESS_PLAN.md §9 Phase 0: GitHub Actions matrix (build/test/clippy/fmt on macOS+Linux), cargo-dist producing `gurgeh` binaries via GitHub Releases + `curl | sh` installer, and a rewritten STARTUP.md install section.

**Architecture:** The GitHub repo `swissgrammie/chronicle` is renamed to `swissgrammie/gurgeh` and flipped **private** (founder decision 2026-07-02: local history contains the business plan/pitch deck/playbooks; repo goes public at Phase 1 launch). CI is a single workflow with an OS matrix; releases are tag-driven via cargo-dist's generated workflow. Homebrew tap and macOS notarization are explicitly deferred (see Out of Scope).

**Tech Stack:** GitHub Actions, `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2`, cargo-dist (axodotdev), jj (colocated git).

**Founder decisions already made (do not re-ask):**
- Repo → private now, public at Phase 1 launch.
- Repo → renamed `gurgeh` (GitHub auto-redirects `chronicle` URLs).

**Out of scope (state in commit messages / docs where relevant):**
- **macOS signing + notarization** — requires Apple Developer enrollment (founder action, lead time budgeted in plan). cargo-dist config gains signing later.
- **Homebrew tap** — a tap formula fetches release tarballs, which 404 for outsiders on a private repo. Wire it when the repo goes public (one-line `installers` addition + tap repo creation). Leave a TODO in `dist-workspace.toml`.
- **Windows** — explicitly Phase 2 per BUSINESS_PLAN.md (`HOME` env + browser-open are Unix-only).

**Verification model:** CI configs can't be TDD'd locally; the test is the pipeline itself. Every task ends with an observable check (local command output, `gh run watch` green, or a downloaded artifact executing). Do not claim a task done without its check.

---

### Task 1: Rename + privatize the GitHub repo, update local references

**Files:**
- Modify: `Cargo.toml` (workspace `repository` field)
- Modify: `docs/STARTUP.md` (any `chronicle` URLs)

**Step 1: Rename the repo on GitHub**

```bash
gh repo rename gurgeh --repo swissgrammie/chronicle --yes
```
Expected: `✓ Renamed repository swissgrammie/gurgeh`

**Step 2: Flip visibility to private**

```bash
gh repo edit swissgrammie/gurgeh --visibility private --accept-visibility-change-consequences
```
Expected: no error. Verify: `gh repo view swissgrammie/gurgeh --json visibility` → `"PRIVATE"`.

**Step 3: Update the local git remote URL**

```bash
git remote set-url origin https://github.com/swissgrammie/gurgeh.git
git ls-remote origin HEAD
```
Expected: `ls-remote` returns a hash (auth + rename both work).

**Step 4: Update Cargo.toml repository field**

In root `Cargo.toml`, change:
```toml
repository = "https://github.com/swissgrammie/chronicle"
```
to:
```toml
repository = "https://github.com/swissgrammie/gurgeh"
```

**Step 5: Sweep remaining chronicle URLs in docs**

```bash
grep -rn "swissgrammie/chronicle" --include="*.md" --include="*.toml" .
```
Replace each hit with `swissgrammie/gurgeh` (skip `target/`, skip historical notes like `docs/NAME-DECISION.md` if the reference is deliberately historical — read context before editing).

**Step 6: Commit**

```bash
jj describe -m "chore: rename GitHub repo chronicle->gurgeh, flip private for Phase 0, update repository URLs"
jj new
```

---

### Task 2: Fix clippy warnings + rustfmt drift so strict CI can pass

CI will run `cargo clippy -- -D warnings` and `cargo fmt --check`; both currently fail (9 unique clippy warnings across gurgeh-cli/reader/storage; fmt drift in `crates/gurgeh-app/src/lib.rs` and possibly elsewhere).

**Step 1: Auto-fix clippy**

```bash
cargo clippy --workspace --all-targets --fix --allow-dirty
```

**Step 2: Verify zero warnings**

```bash
cargo clippy --workspace --all-targets -- -D warnings
```
Expected: exits 0. If any warning survives the auto-fix, fix it by hand (they're all trivial: `push_str` single-char, collapsible-if, useless-vec, consecutive `str::replace`, unit let-binding, borrow-trait, `if let` over Ok-only iterator).

**Step 3: Format**

```bash
cargo fmt
cargo fmt --check
```
Expected: second command exits 0 with no diff.

**Step 4: Full test suite still green**

```bash
cargo test --workspace
```
Expected: 339 tests pass, 0 failures. Clippy `--fix` occasionally changes semantics — if any test fails, inspect that fix by hand before proceeding.

**Step 5: Commit**

```bash
jj describe -m "chore: fix clippy warnings + rustfmt drift ahead of strict CI (-D warnings, fmt --check)"
jj new
```

---

### Task 3: CI workflow (build/test/clippy/fmt, macOS + Linux matrix)

**Files:**
- Create: `.github/workflows/ci.yml`

**Step 1: Write the workflow**

```yaml
name: CI

on:
  push:
    branches: [main]
  pull_request:

env:
  CARGO_TERM_COLOR: always

jobs:
  test:
    name: test (${{ matrix.os }})
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2
      - name: rustfmt
        run: cargo fmt --check
      - name: clippy
        run: cargo clippy --workspace --all-targets -- -D warnings
      - name: test
        run: cargo test --workspace
```

Notes for the implementer:
- One job with fmt/clippy/test as steps (not separate jobs) keeps the compile cache warm and is the right size for a 5-crate workspace; split later if wall-clock hurts.
- `fail-fast: false` so a macOS-only failure still shows Linux results.
- No `--locked`: verify `Cargo.lock` is committed (`git ls-files Cargo.lock`); if it is, add `--locked` to the test step.

**Step 2: Validate YAML locally**

```bash
ruby -ryaml -e 'YAML.load_file(".github/workflows/ci.yml"); puts "ok"' 2>/dev/null || python3 -c 'import yaml,sys; yaml.safe_load(open(".github/workflows/ci.yml")); print("ok")'
```
Expected: `ok`

**Step 3: Commit**

```bash
jj describe -m "ci: GitHub Actions matrix (macOS+Linux): fmt --check, clippy -D warnings, cargo test --workspace"
jj new
```

---

### Task 4: Push main and watch CI go green

The local `main` bookmark still points at the stale March commit; move it to the current head and push. **This publishes all local history to the (now private) repo — that's the approved decision.**

**Step 1: Move the main bookmark to the committed head**

```bash
jj bookmark set main -r @-
jj log -r main --no-graph -T 'change_id.short() ++ " " ++ description.first_line()'
```
Expected: main points at the Task 3 CI commit.

**Step 2: Push**

```bash
jj git push --bookmark main
```
Expected: push succeeds (rename redirect or updated URL both fine).

**Step 3: Watch the CI run**

```bash
gh run list --repo swissgrammie/gurgeh --limit 3
gh run watch --repo swissgrammie/gurgeh --exit-status
```
Expected: `CI` run completes with ✓ on both matrix legs. If a leg fails, fix forward (new commit, re-push) — the failure output tells you what the runner environment disagrees about (most likely candidates: a test assuming local `~/.claude/projects` state, or `HOME`-dependent paths).

---

### Task 5: cargo-dist release pipeline (`gurgeh` binaries, curl|sh installer)

**Files:**
- Create: `dist-workspace.toml` (generated, then edited)
- Create: `.github/workflows/release.yml` (generated)

**Step 1: Install cargo-dist**

```bash
cargo install cargo-dist --locked
dist --version || cargo dist --version
```
Expected: a version ≥ 0.25. (Binary may be `dist` or `cargo-dist` depending on version; use whichever responds.)

**Step 2: Initialize**

```bash
dist init --yes || cargo dist init --yes
```
Then edit the generated `dist-workspace.toml` so the config contains:

```toml
[dist]
cargo-dist-version = "<whatever init wrote>"
ci = "github"
installers = ["shell"]
# TODO(Phase 1 launch): add "homebrew" + tap = "swissgrammie/homebrew-gurgeh" when repo goes public
targets = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
]
install-updater = false
```

Notes:
- Only `gurgeh-cli` has a `[[bin]]` (named `gurgeh`), so dist should pick it up automatically; confirm with `dist plan` (next step). If dist complains about the workspace, set `dist = true` only in `crates/gurgeh-cli/Cargo.toml`'s `[package.metadata.dist]` (older-style) or the `packages` key init generates.
- `dist init` regenerates `.github/workflows/release.yml` — accept it, don't hand-edit the generated job topology.

**Step 3: Check the plan locally**

```bash
dist plan || cargo dist plan
```
Expected: lists artifacts for all 4 targets, app name `gurgeh`, version 0.1.0, a shell installer artifact.

**Step 4: Build a local release artifact as a smoke test**

```bash
dist build || cargo dist build
ls target/distrib/
```
Expected: a `gurgeh-<host-triple>.tar.xz` (or similar) exists. Extract and run `./gurgeh --version` from it.

**Step 5: Commit**

```bash
jj describe -m "ci: cargo-dist release pipeline — 4-target gurgeh binaries, GitHub Releases, curl|sh shell installer; homebrew deferred until repo is public"
jj new
```

**Step 6: Push and cut the validation release**

```bash
jj bookmark set main -r @- && jj git push --bookmark main
git tag v0.1.0 "$(git rev-parse HEAD~0)" 2>/dev/null || git tag v0.1.0 $(jj log -r @- --no-graph -T 'commit_id')
git push origin v0.1.0
gh run watch --repo swissgrammie/gurgeh --exit-status
```
Expected: the `Release` workflow runs green and `gh release view v0.1.0 --repo swissgrammie/gurgeh` shows binaries for all 4 targets + `gurgeh-installer.sh`.

**Step 7: Verify an artifact actually runs**

```bash
gh release download v0.1.0 --repo swissgrammie/gurgeh --pattern "*aarch64-apple-darwin*" --dir /tmp/gurgeh-release-test
cd /tmp/gurgeh-release-test && tar xf *.tar.* && ./gurgeh*/gurgeh --version
```
Expected: prints the gurgeh version. (Use the matching host triple if not on Apple Silicon.)

---

### Task 6: Rewrite STARTUP.md install section

**Files:**
- Modify: `docs/STARTUP.md` (Step 1 — Build and install, ~line 19)

**Step 1: Rewrite the install section**

Replace the cargo-only install step with, in order:

1. **Prebuilt binary (preferred):**
   ```bash
   curl --proto '=https' --tlsv1.2 -LsSf https://github.com/swissgrammie/gurgeh/releases/latest/download/gurgeh-installer.sh | sh
   ```
   With an honest callout: *"The repo is private during Phase 0 — this URL requires collaborator access (`gh auth`) until the public launch. Design partners: ask for access or grab a binary directly from a maintainer."* Do not pretend the repo is public.
2. **From source (works today for anyone with repo access):** the existing `cargo install --path crates/gurgeh-cli` flow, kept as the fallback.

Keep the rest of the doc's flow (10-minute promise, jj-optional note) intact. The binary is `gurgeh` — the doc already says so post-correctness-gate; don't reintroduce `gurgeh-cli`.

**Step 2: Check the BUSINESS_PLAN.md checklist item**

In `docs/BUSINESS_PLAN.md`, find the unchecked box `- [ ] STARTUP.md: rewrite install section when Phase 0 install story ships...` (~line 333) and mark it `- [x]` with a parenthetical `(shipped 2026-07-02)`.

**Step 3: Commit and push**

```bash
jj describe -m "docs: STARTUP.md install story — curl|sh installer first (private-repo caveat stated), cargo install fallback; check off BUSINESS_PLAN item"
jj new
jj bookmark set main -r @- && jj git push --bookmark main
```

---

### Task 7: Final verification sweep

**Step 1:** `gh run list --repo swissgrammie/gurgeh --limit 5` — latest CI run green on main.
**Step 2:** `gh release view v0.1.0 --repo swissgrammie/gurgeh` — 4 target archives + installer script present.
**Step 3:** `cargo test --workspace` locally — 339+ green.
**Step 4:** `gh repo view swissgrammie/gurgeh --json visibility,name` — `PRIVATE`, `gurgeh`.
**Step 5:** Report results honestly, including anything deferred (notarization, Homebrew, Windows) and anything that failed.
