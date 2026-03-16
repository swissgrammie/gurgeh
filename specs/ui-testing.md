# UI Testing with Playwright MCP

> Verify the web frontend actually works using Playwright MCP from within Claude Code.

## Overview

Chronicle's frontend is tested using the Microsoft Playwright MCP server, which lets Claude Code drive a real browser. The MCP server is configured at the project level in `.mcp.json`. Tests are run by telling Claude Code to use Playwright MCP to interact with the running `chronicle serve` instance.

This is not a separate test suite — it's part of the development flow. After building a frontend component, the agent uses Playwright MCP to verify it renders and behaves correctly.

## Prerequisites

- Node.js 18+ installed (for npx to run the Playwright MCP server)
- `.mcp.json` in project root (already present in the template)
- `chronicle serve` running in a separate terminal or background process
- Browser binaries (auto-installed by Playwright on first use)

## How to run UI tests

From within Claude Code:

```
1. Start the server: cargo run -p chronicle-cli -- serve --port 3000
2. Use Playwright MCP to verify: "Use Playwright MCP to open http://localhost:3000
   and verify the session list page loads with at least one session card"
```

Say "Playwright MCP" explicitly — Claude Code may otherwise try to run Playwright via Bash.

## Test scenarios (run after each frontend task)

### After 2.3 (Frontend Shell)
- Open http://localhost:3000 — page loads without errors
- Top bar renders with Chronicle branding
- Tab navigation is visible

### After 2.4 (Session List)
- Session list shows cards with slug, time, file count
- Filter tabs (All / Needs Review / Reviewed) are clickable
- Clicking a session card navigates to the detail page
- Search input filters sessions

### After 2.5 (Timeline Tab)
- Session detail opens with jj commit cards
- Cards show description, timestamp, file counts
- Clicking a card expands it to show conversation + diff
- Compaction boundaries are visible as dividers
- Unexplained changes are highlighted in amber

### After 2.6 (Changes Tab)
- Tab switch to Changes works
- Directory card grid renders with correct groupings
- Heatbars show colored segments
- Unexplained changes banner appears above grid
- Filter chips show correct counts and filter on click
- Activity bar renders with colored bars

### After 2.7 (Conversation Tab)
- Tab switch works
- Messages render as user/assistant bubbles
- Tool calls are collapsible

### After 2.8 (Diff Tab)
- Tab switch works
- File list sidebar shows all changed files
- Selecting a file shows its diff with +/- coloring

### After 2.9 (Review Actions)
- Approve button updates review status
- After approving, session shows "approved" badge in list
- Skip button works similarly

### After 2.10 (Adaptive Tabs)
- Session with < 30 files defaults to Timeline tab
- Session with 30+ files defaults to Changes tab

### After 3.1 (Polish)
- Dark mode: toggle system preference, verify colors adapt
- Keyboard: j/k navigates session list, Enter opens, Escape goes back
- Keyboard: 1/2/3/4 switches tabs on detail page
- Empty state: message shown when no sessions exist
- Loading: skeleton shown while API responds

## Implementation Notes

- Playwright MCP runs in headed mode by default (visible browser window).
- Tests are manual — the agent runs them interactively after building each component.
- For CI/CD (v2+), convert to scripted Playwright tests that run headless.
- Keep `chronicle serve` running during the entire frontend development phase.
- If Playwright MCP can't connect, check that Node.js 18+ is installed and .mcp.json exists.
