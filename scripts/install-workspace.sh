#!/usr/bin/env bash
# install-workspace.sh — set up gurgeh for a WORKSPACE directory: a plain
# directory containing many git clones (e.g. ~/Downloads/heirloomx), where
# Claude Code sessions start at the workspace root and touch several repos.
#
# What it does (idempotent, re-run any time to pick up new clones):
#   1. Workspace root: `gurgeh hooks install --create` so sessions started
#      there are captured (.claude/settings.json at the workspace root).
#   2. Every immediate child directory with .git/:
#        - `jj git init --colocate`   (skipped if .jj/ exists) — local-only,
#          git behavior unchanged, reversible by deleting .jj/
#        - `gurgeh hooks install --create` (sessions started inside the
#          clone are captured too)
#        - appends .claude/ .gurgeh/ .jj/ to .git/info/exclude so the
#          clone's `git status` stays clean and nothing gurgeh-related can
#          ever be committed or pushed upstream
#
# Usage: install-workspace.sh [--dry-run] <workspace-dir>

set -euo pipefail

DRY_RUN=0
WORKSPACE=""

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=1 ;;
    -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
    *) WORKSPACE="$arg" ;;
  esac
done

if [[ -z "$WORKSPACE" ]]; then
  echo "usage: $(basename "$0") [--dry-run] <workspace-dir>" >&2
  exit 2
fi
if [[ ! -d "$WORKSPACE" ]]; then
  echo "error: $WORKSPACE is not a directory" >&2
  exit 2
fi
WORKSPACE="$(cd "$WORKSPACE" && pwd)"

# ── preflight ────────────────────────────────────────────────────────────
missing=0
if ! command -v gurgeh >/dev/null 2>&1; then
  echo "error: gurgeh not found on PATH." >&2
  echo "  fix: cargo install --path crates/gurgeh-cli   (from the gurgeh repo)" >&2
  missing=1
fi
if ! command -v jj >/dev/null 2>&1; then
  echo "error: jj not found on PATH (needed for per-turn snapshot capture)." >&2
  echo "  fix: brew install jj   — or see https://jj-vcs.github.io/jj/latest/install-and-setup/" >&2
  missing=1
fi
[[ "$missing" -eq 1 ]] && exit 1

install_hooks() { # $1 = dir
  # `gurgeh hooks install` is idempotent (merge preserves existing hooks).
  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "  [dry-run] (cd $1 && gurgeh hooks install --create)"
  else
    (cd "$1" && gurgeh hooks install --create >/dev/null)
    echo "  hooks: installed (.claude/settings.json)"
  fi
}

exclude_gurgeh_paths() { # $1 = repo dir
  local exclude="$1/.git/info/exclude"
  # .git can be a file (worktree/submodule) — leave those alone.
  [[ -d "$1/.git" ]] || { echo "  exclude: skipped ($1/.git is not a directory)"; return 0; }
  for entry in ".claude/" ".gurgeh/" ".jj/"; do
    if [[ -f "$exclude" ]] && grep -qxF "$entry" "$exclude"; then
      continue
    fi
    if [[ "$DRY_RUN" -eq 1 ]]; then
      echo "  [dry-run] append '$entry' to .git/info/exclude"
    else
      mkdir -p "$(dirname "$exclude")"
      echo "$entry" >> "$exclude"
    fi
  done
}

# ── workspace root ───────────────────────────────────────────────────────
echo "workspace root: $WORKSPACE"
install_hooks "$WORKSPACE"

# ── each clone ───────────────────────────────────────────────────────────
count=0
for dir in "$WORKSPACE"/*/; do
  dir="${dir%/}"
  [[ -e "$dir/.git" ]] || continue
  count=$((count + 1))
  echo "repo: $(basename "$dir")"

  if [[ -d "$dir/.jj" ]]; then
    echo "  jj: already colocated"
  elif [[ "$DRY_RUN" -eq 1 ]]; then
    echo "  [dry-run] (cd $dir && jj git init --colocate)"
  else
    (cd "$dir" && jj git init --colocate >/dev/null)
    echo "  jj: colocated (.jj/ created, git untouched)"
  fi

  install_hooks "$dir"
  exclude_gurgeh_paths "$dir"
done

echo
echo "done: workspace root + $count repos."
echo "Start a Claude Code session anywhere under $WORKSPACE — prompts land in gurgeh"
echo "automatically at every turn end. View them:  cd $WORKSPACE && gurgeh"
