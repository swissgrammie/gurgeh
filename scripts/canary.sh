#!/usr/bin/env bash
# Canary: run a LIVE headless Claude Code session against a scratch project
# with gurgeh hooks installed, then assert the entire capture path:
#
#   transcript written -> gurgeh ingest -> prompt extracted -> hook-event
#   spool populated -> observed exit codes merged into the store (including
#   the deliberate `false` -> exit_code 1, exit_code_source "observed").
#
# This is both the transcript-format tripwire and the hooks integration test
# against the latest Claude Code release (design: docs/plans/
# 2026-07-02-hooks-capture-spike-design.md).
#
# Runs locally (macOS: uses your existing Claude Code install + keychain
# auth) and in CI (ubuntu: ANTHROPIC_API_KEY env, claude installed by the
# workflow or by this script's uname-guarded fallback).
#
# Environment knobs:
#   CANARY_HOME  isolated $HOME for the run (default: fresh mktemp dir).
#                Everything the run produces lives under it: .claude/projects
#                (transcript), .gurgeh/events (spool), .gurgeh (store).
#   GURGEH_BIN   gurgeh binary (default: <repo>/target/release/gurgeh,
#                built if missing).
#
# Exit codes (each assertion gets its own so a red run names the failure):
#    2  prerequisite missing (claude/jq/binary build)
#    3  headless claude session failed
#   10  no transcript under $HOME/.claude/projects
#   11  gurgeh ingest failed
#   12  no prompt extracted
#   13  spool missing or no post-tool-use event line
#   14  no observed exit code in the merged store
#   15  the deliberate `false` did not record exit_code 1 / observed

set -euo pipefail

say() { printf '\n=== %s\n' "$*"; }
fail() {
  local code=$1
  shift
  printf '\nCANARY FAIL (exit %s): %s\n' "$code" "$*" >&2
  exit "$code"
}

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

# ── Prerequisites (resolved BEFORE the HOME switch: cargo caches and the
#    claude install live in the real home) ────────────────────────────────

GURGEH_BIN="${GURGEH_BIN:-$REPO_ROOT/target/release/gurgeh}"
if [[ ! -x "$GURGEH_BIN" ]]; then
  say "gurgeh binary not found at $GURGEH_BIN — building"
  (cd "$REPO_ROOT" && cargo build -p gurgeh --release) ||
    fail 2 "cargo build -p gurgeh --release failed"
fi
say "gurgeh: $GURGEH_BIN ($("$GURGEH_BIN" version))"

command -v jq >/dev/null 2>&1 || fail 2 "jq is required"

if ! command -v claude >/dev/null 2>&1; then
  if [[ "$(uname)" == "Linux" ]]; then
    say "claude not on PATH — installing latest Claude Code (official installer)"
    curl -fsSL https://claude.ai/install.sh | bash ||
      fail 2 "Claude Code installer failed"
    export PATH="$HOME/.local/bin:$PATH"
    command -v claude >/dev/null 2>&1 ||
      fail 2 "claude still not on PATH after install"
  else
    fail 2 "claude not on PATH — install Claude Code first (macOS: https://code.claude.com/docs)"
  fi
fi

# Prominent: a red run must name the Claude Code release under test.
say "CLAUDE CODE VERSION UNDER TEST: $(claude --version)"

# ── Isolated environment ─────────────────────────────────────────────────
# One HOME for everything: claude writes transcripts to $HOME/.claude/projects,
# the hook handler spools to $HOME/.gurgeh/events, ingest stores to $HOME/.gurgeh.
# CLAUDE_CONFIG_DIR is unset so claude agrees with gurgeh about $HOME/.claude.

CANARY_HOME="${CANARY_HOME:-$(mktemp -d "${TMPDIR:-/tmp}/gurgeh-canary.XXXXXX")}"
mkdir -p "$CANARY_HOME"
CANARY_HOME="$(cd "$CANARY_HOME" && pwd -P)" # physical path: claude + gurgeh must agree
export HOME="$CANARY_HOME"
# Pin explicitly (defeats ambient wrappers); same location gurgeh scans.
export CLAUDE_CONFIG_DIR="$HOME/.claude"
mkdir -p "$CLAUDE_CONFIG_DIR"
# Skip first-run onboarding in the fresh HOME (headless runs have no TTY).
# Only seed when absent: a local (macOS) runner without ANTHROPIC_API_KEY can
# pre-seed subscription auth into $CANARY_HOME/.claude/ instead:
#   .claude.json      {"hasCompletedOnboarding":true, "oauthAccount": <copied
#                      from your real .claude.json>}
#   .credentials.json the OAuth credential blob (macOS: `security
#                      find-generic-password -s "Claude Code-credentials-<first
#                      8 hex of sha256(your CLAUDE_CONFIG_DIR)>" -w`)
# (Keychain lookup breaks under an overridden HOME; the file fallback works.)
if [[ ! -f "$CLAUDE_CONFIG_DIR/.claude.json" ]]; then
  echo '{"hasCompletedOnboarding": true}' >"$CLAUDE_CONFIG_DIR/.claude.json"
fi
# API-key auth (CI): pre-approve the key so headless mode never prompts.
if [[ -n "${ANTHROPIC_API_KEY:-}" ]]; then
  jq --arg tail "${ANTHROPIC_API_KEY: -20}" \
    '.customApiKeyResponses.approved = ((.customApiKeyResponses.approved // []) + [$tail] | unique)' \
    "$CLAUDE_CONFIG_DIR/.claude.json" >"$CLAUDE_CONFIG_DIR/.claude.json.tmp"
  mv "$CLAUDE_CONFIG_DIR/.claude.json.tmp" "$CLAUDE_CONFIG_DIR/.claude.json"
fi
say "isolated HOME: $CANARY_HOME"

# ── Scratch project with gurgeh hooks installed ──────────────────────────

SCRATCH="$CANARY_HOME/project"
mkdir -p "$SCRATCH"
cd "$SCRATCH"
SCRATCH="$(pwd -P)"
git init -q
echo "canary scratch project" >README.md

# Mark the scratch project trusted: untrusted workspaces have parts of their
# project .claude/settings.json ignored in headless mode.
jq --arg p "$SCRATCH" \
  '.projects[$p] = ((.projects[$p] // {}) + {hasTrustDialogAccepted: true})' \
  "$CLAUDE_CONFIG_DIR/.claude.json" >"$CLAUDE_CONFIG_DIR/.claude.json.tmp"
mv "$CLAUDE_CONFIG_DIR/.claude.json.tmp" "$CLAUDE_CONFIG_DIR/.claude.json"

say "installing gurgeh hooks into $SCRATCH/.claude/settings.json"
"$GURGEH_BIN" hooks install --create

# PATH inside hook execution isn't guaranteed — rewrite the installed
# commands to the absolute gurgeh binary path.
jq --arg bin "$GURGEH_BIN" '
  .hooks |= with_entries(
    .value |= map(
      .hooks |= map(
        if ((.command? // "") | startswith("gurgeh hook-handler"))
        then .command = $bin + ((.command) | ltrimstr("gurgeh"))
        else .
        end
      )
    )
  )
' .claude/settings.json >.claude/settings.json.tmp
mv .claude/settings.json.tmp .claude/settings.json
say "hook commands absolutized:"
jq -r '.hooks | to_entries[] | "  \(.key): \(.value[].hooks[].command)"' .claude/settings.json

# ── Live headless session ────────────────────────────────────────────────
# Same scripted session as the Task 7 spike: two Bash calls (one with the
# deliberate nonzero exit — `false`) and one file write.

PROMPT="Run 'echo hello && exit 0', then run 'false', then create a file named canary.txt containing 'hi'"
say "running headless session: claude -p (allowedTools: Bash,Write)"
CLAUDE_LOG="$CANARY_HOME/claude-output.txt"
if ! claude -p "$PROMPT" --allowedTools "Bash,Write" >"$CLAUDE_LOG" 2>&1; then
  cat "$CLAUDE_LOG" >&2
  fail 3 "headless claude session exited nonzero"
fi
say "claude session output:"
cat "$CLAUDE_LOG"

# ── Assertion 1: transcript exists under $HOME/.claude/projects ──────────

say "assert: transcript file exists under $HOME/.claude/projects/"
TRANSCRIPTS=$(find "$HOME/.claude/projects" -type f -name '*.jsonl' 2>/dev/null || true)
[[ -n "$TRANSCRIPTS" ]] ||
  fail 10 "no transcript .jsonl found under $HOME/.claude/projects — format/location changed?"
printf 'found:\n%s\n' "$TRANSCRIPTS"

# ── Assertion 2: gurgeh ingest succeeds ──────────────────────────────────
# (The Stop hook already ingested synchronously; batch ingest over the same
# session must also succeed and is the canary for the batch path.)

say "assert: gurgeh ingest succeeds AND finds the session (from $SCRATCH)"
INGEST_LOG="$CANARY_HOME/ingest-output.txt"
(cd "$SCRATCH" && "$GURGEH_BIN" ingest) >"$INGEST_LOG" 2>&1 ||
  { cat "$INGEST_LOG" >&2; fail 11 "gurgeh ingest failed"; }
cat "$INGEST_LOG"
# Exit 0 with zero sessions is a vacuous pass (first canary run: the project
# dir encoder disagreed with Claude Code's about `_`, ingest looked in a
# nonexistent dir, and only the Stop hook's single-session ingest saved us).
# Batch ingest must actually locate the transcript's project dir.
if grep -q "No Claude Code sessions found" "$INGEST_LOG"; then
  fail 11 "gurgeh ingest exited 0 but found no sessions — project-dir encoding mismatch with Claude Code?"
fi

# ── Assertion 3: at least one prompt extracted ───────────────────────────

say "assert: >=1 prompt extracted into the store"
PROMPT_COUNT=$(find "$HOME/.gurgeh/prompts" -type f -name '*.json' 2>/dev/null | wc -l | tr -d ' ')
[[ "$PROMPT_COUNT" -ge 1 ]] ||
  fail 12 "no prompt JSON under $HOME/.gurgeh/prompts — extraction broke"
echo "prompts extracted: $PROMPT_COUNT"

# ── Assertion 4: spool populated with post-tool-use events ───────────────
# NOTE (Task 7 addendum): the failing `false` arrives as post-tool-use-FAILURE,
# not post-tool-use; the successful echo/Write calls provide the post-tool-use
# lines this assertion requires.

say "assert: hook-event spool exists with >=1 post-tool-use line"
EVENTS_DIR="$HOME/.gurgeh/events"
SPOOL_FILES=$(find "$EVENTS_DIR" -type f -name '*.jsonl' 2>/dev/null || true)
[[ -n "$SPOOL_FILES" ]] ||
  fail 13 "no spool .jsonl under $EVENTS_DIR — hooks did not fire headlessly"
# shellcheck disable=SC2086
POST_TOOL_USE=$(cat $SPOOL_FILES | jq -s '[.[] | select(.hook_event == "post-tool-use")] | length')
# shellcheck disable=SC2086
echo "spool event counts: $(cat $SPOOL_FILES | jq -s 'group_by(.hook_event) | map({(.[0].hook_event): length}) | add')"
[[ "$POST_TOOL_USE" -ge 1 ]] ||
  fail 13 "spool has no post-tool-use events (files: $SPOOL_FILES)"
if [[ -f "$EVENTS_DIR/errors.log" ]]; then
  say "WARNING: hook handler logged errors:"
  cat "$EVENTS_DIR/errors.log"
fi

# ── Assertions 5+6: observed exit codes merged into the store ────────────

SESSION_FILES=$(find "$HOME/.gurgeh/sessions" -type f -name '*.json' 2>/dev/null || true)
[[ -n "$SESSION_FILES" ]] || fail 14 "no session JSON under $HOME/.gurgeh/sessions"

say "assert: merged store has >=1 observed exit code"
# shellcheck disable=SC2086
OBSERVED=$(cat $SESSION_FILES | jq -s '[.[] | .commands[]? | select(.exit_code_source == "observed")] | length')
echo "commands with observed exit codes: $OBSERVED"
[[ "$OBSERVED" -ge 1 ]] ||
  fail 14 "no command has exit_code_source=observed — spool merge did not apply"

# The session's LAST command may legitimately succeed, so we do NOT assert
# on the derived outcome; we assert the deliberate `false` specifically.
say "assert: the deliberate 'false' recorded exit_code 1 / exit_code_source observed"
# shellcheck disable=SC2086
FALSE_OBSERVED=$(cat $SESSION_FILES | jq -s '
  [.[] | .commands[]?
   | select((.command | test("(^|[;&|]\\s*)false\\s*$")))
   | select(.exit_code == 1 and .exit_code_source == "observed")
  ] | length')
if [[ "$FALSE_OBSERVED" -lt 1 ]]; then
  # shellcheck disable=SC2086
  echo "store command records were:" >&2
  # shellcheck disable=SC2086
  cat $SESSION_FILES | jq -s '[.[] | .commands[]? | {command, exit_code, exit_code_source}]' >&2
  fail 15 "'false' is not recorded with exit_code 1 + observed"
fi
echo "found $FALSE_OBSERVED matching command record(s)"

say "CANARY PASS — Claude Code $(claude --version) capture path verified end-to-end"
