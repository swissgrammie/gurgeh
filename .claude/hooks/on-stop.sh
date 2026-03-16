#!/bin/bash
# .claude/hooks/on-stop.sh
# Commits when Claude pauses - only if there are real file changes

# Only proceed if we're in a jj repo
if ! jj root &>/dev/null; then
  exit 0
fi

# Check for ACTUAL file changes (count modified files, not just stat output)
CHANGES=$(jj diff --summary 2>/dev/null | wc -l)
if [ "$CHANGES" -eq 0 ]; then
  exit 0
fi

# Get current description if set via prompt.sh
current_desc=$(jj log -r @ --no-graph -T 'description' 2>/dev/null | head -1)

if [ -n "$current_desc" ] && [ "$current_desc" != "(no description set)" ]; then
  jj commit -m "$current_desc" 2>/dev/null
  echo "[jj] Committed: $current_desc"
else
  # List changed files for a meaningful message
  changed=$(jj diff --summary 2>/dev/null | awk '{print $2}' | head -3 | xargs | sed 's/ /, /g')
  if [ -n "$changed" ]; then
    jj commit -m "modified: $changed" 2>/dev/null
    echo "[jj] Committed: modified: $changed"
  fi
fi
