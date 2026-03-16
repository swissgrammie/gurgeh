# Overview & Timeline Spec Gaps — Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Close all 6 gaps between the spec and the current Overview/Timeline implementation.

**Architecture:** All changes are frontend-only (app.js + style.css). The commits data (`/api/runs/{id}/commits`) is already available from the server — we just need to fetch it at run-detail load time and pass it to the Overview and Timeline renderers. No Rust/backend changes needed.

**Tech Stack:** Vanilla JS (DOM via `el()` helper), CSS variables, existing API endpoints.

---

## Gap inventory

| # | Gap | Where |
|---|-----|-------|
| 1 | jj activity sparkline on Overview | `renderRunOverview` in app.js |
| 2 | Hook commit descriptions on Timeline cards | `renderTimeline` / `renderSessionTimelineCard` in app.js |
| 3 | +/- line counts on Timeline cards | `renderSessionTimelineCard` in app.js |
| 4 | Inline expand on Timeline (conversation snippet + diff) | `renderSessionTimelineCard` in app.js |
| 5 | Unexplained file links to Diff tab | `renderRunOverview` in app.js |
| 6 | Outcome bar segments clickable to filter session list | `renderRunOverview` in app.js |

---

### Task 1: Fetch commits data at run-detail load

The commits endpoint is already called lazily by the Diff tab. We need it eagerly for sparkline (gap 1) and timeline commit descriptions (gap 2).

**Files:**
- Modify: `crates/chronicle-app/static/app.js` (route `/runs/:id`, ~line 697)

**Step 1: Add commits to the parallel fetch**

In the route handler at line 697, add `api.get(\`/runs/${params.id}/commits\`)` to the `Promise.all` array. Destructure as `commits`. Store as `runDetail.commits = commits`.

**Step 2: Pass commits to renderRunOverview and renderTimeline**

Update the `renderTab` switch:
- case 0: `renderRunOverview(run, sessions, hotFiles, failing, commits)`
- case 1: `renderTimeline(run, sessions, commits)`

**Step 3: jj describe and commit**

```bash
jj describe -m "feat: fetch commits eagerly at run-detail load for sparkline and timeline"
jj new
```

---

### Task 2: jj activity sparkline on Overview (Gap 1)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderRunOverview` function (~line 758)
- Modify: `crates/chronicle-app/static/style.css` — add sparkline styles

**Step 1: Add CSS for sparkline**

```css
/* ── Sparkline (jj activity) ─────────────────── */
.sparkline {
  display: flex;
  align-items: flex-end;
  gap: 2px;
  height: 32px;
}

.sparkline-bar {
  flex: 1;
  min-width: 3px;
  max-width: 12px;
  border-radius: 2px 2px 0 0;
  transition: opacity 0.15s;
}

.sparkline-bar:hover { opacity: 0.7; }
```

**Step 2: Add sparkline rendering in renderRunOverview**

After the outcomeCard section and before the unexplained banner, insert a sparkline card. Use `commits` array (each has `lines_added`, `lines_removed`, `description`). Bar height proportional to total lines changed (capped). Color based on description prefix: `impl:` → green, `test:` → light green, `fix:` → red, `read:` → blue, default → amber.

**Step 3: jj describe and commit**

```bash
jj describe -m "feat: add jj activity sparkline to Overview tab"
jj new
```

---

### Task 3: Hook commit descriptions on Timeline cards (Gap 2)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderTimeline` and `renderSessionTimelineCard`

**Step 1: Build session→commits mapping in renderTimeline**

The commits array has `change_id`, `timestamp`, `files`. Sessions have `started_at`, `ended_at`. Match commits to sessions by timestamp range (commit.timestamp between session.started_at and session.ended_at).

Pass matched commits to `renderSessionTimelineCard(s, sessionCommits)`.

**Step 2: Show commit descriptions on timeline cards**

In `renderSessionTimelineCard`, after the existing metadata row, add a compact list of commit descriptions. Each shows: truncated change_id (4 chars) + description. Use muted text, mono font, 11px. Only show if there are commits.

**Step 3: jj describe and commit**

```bash
jj describe -m "feat: show hook commit descriptions on Timeline cards"
jj new
```

---

### Task 4: +/- line counts on Timeline cards (Gap 3)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderSessionTimelineCard` and `renderTimeline`

**Step 1: Compute per-session line totals from commits**

In `renderTimeline`, when building the session→commits mapping, also sum `lines_added` and `lines_removed` per session.

**Step 2: Display +/- in the stats row**

In `renderSessionTimelineCard`, add `+N -M` after the existing `files · msgs · duration` stats. Use `text-green` for additions, `text-red` for removals, 12px font.

**Step 3: jj describe and commit**

```bash
jj describe -m "feat: show +/- line counts on Timeline cards"
jj new
```

---

### Task 5: Inline expand on Timeline cards (Gap 4)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderSessionTimelineCard`

**Step 1: Change click behavior from navigate to expand/collapse**

Replace the `onclick: () => navigate(...)` with a toggle that:
- First click: fetches `/api/sessions/{id}`, renders conversation snippet (first user message + first assistant response, truncated to 200 chars each) and diff summary (file list with +/- per file from session's commits). Appends below the card header.
- Second click: collapses the expanded content.
- Add a small "Open →" link inside the expanded area that navigates to the full session detail.

**Step 2: jj describe and commit**

```bash
jj describe -m "feat: inline expand on Timeline cards with conversation snippet and diff"
jj new
```

---

### Task 6: Unexplained file links to Diff tab (Gap 5)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderRunOverview`, unexplained banner section (~line 812)

**Step 1: Make each unexplained file path clickable**

Wrap each file path in the unexplained banner with an anchor/span that:
- Switches to the Diff tab (tab index 4) by calling `renderTab(4)`
- After the diff loads, scrolls to the element with `dataset.path === filePath`

Use the existing `renderTab` function reference — it's in closure scope. Add a `data-scroll-to` attribute on the diff tab container that the `loadDiff` function checks after rendering.

**Step 2: jj describe and commit**

```bash
jj describe -m "feat: link unexplained files in Overview to Diff tab"
jj new
```

---

### Task 7: Outcome bar segments clickable to filter session list (Gap 6)

**Files:**
- Modify: `crates/chronicle-app/static/app.js` — `renderRunOverview`, outcome bar section (~line 776)

**Step 1: Make outcome bar segments clickable**

Add `cursor: pointer` to each bar segment. On click:
- Scroll to the session list card
- Filter the session rows to show only sessions matching that outcome type (passed/failed/incomplete)
- Add a "clear filter" chip above the list when filtered

**Step 2: Add filter state to session list rendering**

Extract the session list rendering into a helper that accepts an optional outcome filter. When a filter is active, hide non-matching rows and show a filter indicator.

**Step 3: jj describe and commit**

```bash
jj describe -m "feat: clickable outcome bar segments filter session list"
jj new
```

---

### Task 8: Add frontend tests

**Files:**
- Create: `crates/chronicle-app/tests/frontend_render.rs`

Add Rust integration tests that verify the API JSON structures contain the fields needed by the frontend. Since the frontend is vanilla JS (no test runner), we test the data contract:

- Test that `RunStats` serializes `total_jj_commits`
- Test that commits endpoint returns `description`, `lines_added`, `lines_removed`, `timestamp`
- Test that `AggregateFileChange` serializes `discussed_in_conversation`
- Test that `SessionListEntry` contains all expected fields

**Step 1: Write and run the tests**

**Step 2: jj describe and commit**

```bash
jj describe -m "test: add data contract tests for overview and timeline gaps"
jj new
```
