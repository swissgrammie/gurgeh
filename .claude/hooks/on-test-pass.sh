#!/bin/bash
# .claude/hooks/on-test-pass.sh
# Commits after bash commands - only if there are real file changes
# Creates meaningful commit messages from changed files

# Only proceed if we're in a jj repo
if ! jj root &>/dev/null; then
  exit 0
fi

# Check for ACTUAL file changes
CHANGES=$(jj diff --summary 2>/dev/null | wc -l)
if [ "$CHANGES" -eq 0 ]; then
  exit 0
fi

# Debounce: don't commit if we committed in the last 5 seconds
LAST_COMMIT_TIME=$(jj log -r @ --no-graph -T 'committer.timestamp()' 2>/dev/null | head -1)
if [ -n "$LAST_COMMIT_TIME" ]; then
  NOW=$(date +%s)
  LAST_DESC=$(jj log -r @- --no-graph -T 'description' 2>/dev/null | head -1)
  CURR_DESC=$(jj log -r @ --no-graph -T 'description' 2>/dev/null | head -1)
  if [ "$CURR_DESC" != "(no description set)" ]; then
    exit 0
  fi
fi

# Build commit message from changed files
changed_files=$(jj diff --summary 2>/dev/null | awk '{print $2}')

# Categorize changes (support both src/ and crates/*/src/ layouts)
src_changes=$(echo "$changed_files" | grep -E "(^src/|/src/)" | head -3 | xargs 2>/dev/null | sed 's/ /, /g')
test_changes=$(echo "$changed_files" | grep -E "(test|spec|_test\.)" | head -2 | xargs 2>/dev/null | sed 's/ /, /g')

if [ -n "$src_changes" ] && [ -n "$test_changes" ]; then
  msg="impl+test: $src_changes"
elif [ -n "$test_changes" ]; then
  msg="test: $test_changes"
elif [ -n "$src_changes" ]; then
  msg="impl: $src_changes"
else
  other=$(echo "$changed_files" | head -2 | xargs | sed 's/ /, /g')
  msg="update: $other"
fi

msg=$(echo "$msg" | cut -c1-72)

jj commit -m "$msg" 2>/dev/null
echo "[jj] $msg"
