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
  # Fallback: categorize by changed files (agent should have set description via jj describe)
  changed_files=$(jj diff --summary 2>/dev/null | awk '{print $2}')
  src_files=$(echo "$changed_files" | grep -E "(^src/|/src/)" | head -3 | xargs 2>/dev/null | sed 's/ /, /g')
  test_files=$(echo "$changed_files" | grep -E "(test|spec|_test\.)" | head -2 | xargs 2>/dev/null | sed 's/ /, /g')
  static_files=$(echo "$changed_files" | grep -E "(static/|\.html$|\.js$|\.css$)" | head -2 | xargs 2>/dev/null | sed 's/ /, /g')

  if [ -n "$src_files" ] && [ -n "$test_files" ]; then
    msg="impl+test: $src_files"
  elif [ -n "$test_files" ]; then
    msg="test: $test_files"
  elif [ -n "$static_files" ] && [ -z "$src_files" ]; then
    msg="ui: $static_files"
  elif [ -n "$src_files" ]; then
    msg="impl: $src_files"
  else
    other=$(echo "$changed_files" | head -3 | xargs | sed 's/ /, /g')
    msg="modified: $other"
  fi

  msg=$(echo "$msg" | cut -c1-72)
  jj commit -m "$msg" 2>/dev/null
  echo "[jj] Committed: $msg"
  echo "[jj] WARNING: No description was set by agent. Set one with: jj describe -m 'message'"
fi
