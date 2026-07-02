# Gurgeh — Brand re-skin, tied to the code

How the Gurgeh design system (the deck + brand book) maps onto the shipped web UI
(`crates/gurgeh-app/static/`). The app was indigo-on-GitHub-grey with system fonts;
this turns it into the brand the pitch promises — **amber on warm near-black,
Spectral + IBM Plex, the board motif, the language of _moves_** — without touching
a single selector the app already uses.

## What to change in the repo

1. **Replace** `crates/gurgeh-app/static/style.css` with `code/style.gurgeh.css`
   from this project. It is the same file, same selectors, rebranded tokens only.
2. **Add the font `<link>`** to `crates/gurgeh-app/static/index.html` (already shown
   in `code/index.html`) — three lines in `<head>`. The CSS also `@import`s the same
   fonts as a fallback, so it works even if the link is missed.
3. *(Optional, recommended)* the **copy edits** in `app.js` listed at the bottom —
   this is what makes the product speak the brand's "moves / the board" language.

Nothing else changes. No markup, no JS logic, no layout.

## Token map (`:root`)

| Role | Was (shipped) | Now (brand) |
|---|---|---|
| App background | `#0d1117` | `#0a0b0d` · Ground |
| Card / panel | `#161b22` | `#0e0f13` · Panel |
| Elevated / hover | `#1c2129` / `#1c2433` | `#15171c` / `#16181e` |
| Code / inset | `#131820` | `#08090b` |
| Selected row | `#172a45` (blue) | `#17140c` (warm) |
| Border | `#30363d` | `rgba(236,231,218,.14)` · ivory |
| Border (subtle) | `#21262d` | `rgba(236,231,218,.08)` |
| Focus ring | `#58a6ff` | `#d9a441` · Amber |
| Text primary | `#e6edf3` | `#ece7da` · Ivory |
| Text secondary | `#9198a1` | `#a9a79c` |
| Text muted | `#656d76` | `#86857c` · Muted |
| **Accent** | `#6d8ff8` · indigo | `#d9a441` · **Amber** |
| Added / passing (`--green`) | `#3fb950` | `#7fa6b3` · Slate |
| Attention (`--amber`) | `#d29922` | `#d9a441` · Amber |
| Risk / removed (`--red`) | `#f85149` | `#b46a4e` · Terracotta |
| Snapshot marker | `#8b5cf6` · purple | `#d9a441` · Amber |
| Commit marker | `#f0883e` · orange | `#d9a441` · Amber (heavier weight) |
| User bubble | `#172a45` | `rgba(217,164,65,.07)` · amber tint |

### Why snapshot & commit are both amber now

The brief was a **strict** palette — amber accent + slate counter, drop the
purple/orange. Snapshots ("moves") and commits stay legibly distinct the way the
brand already does it: the **commit marker is heavier** (3px rule, stronger amber
fill, ivory bold message) while a **snapshot is lighter** (2px rule, faint amber
wash). Both are already encoded in `style.css` geometry, so the token swap is enough.

### Type

| Role | Was | Now |
|---|---|---|
| UI / body (`--font`) | `-apple-system` stack | **IBM Plex Sans** |
| Mono / metadata (`--font-mono`) | `ui-monospace` stack | **IBM Plex Mono** |
| Display (`--font-display`) | *(none)* | **Spectral** |

`--font-display` (Spectral) is applied only to the large display headings — the
dashboard title, the prompt-header title, and empty-state headlines. Everything
else stays IBM Plex Sans, so component labels keep their tight, exact feel.

## Optional copy edits (the "moves / the board" voice)

Small, surgical string changes in `crates/gurgeh-app/static/app.js`. Pure copy —
no logic. Mirrors the language used across the deck, brand book, and the
`Gurgeh Product UI` mockup.

- Dashboard header `'What happened'` → `'The board'`
- Dashboard subtitle `'… prompts across your projects'` → `'Every move your agents made while you were away.'`
- Snapshot count copy `'snapshot(s)'` → `'move(s)'` (e.g. `renderSidebar`, stats lines)
- Unexplained label `'Unexplained:'` → `'Unexplained moves:'`
- Empty states `'No prompts found'` → `'The board is clear'`

These are the only places the product's nouns diverge from its data model
(`Prompt / Task / Session / Snapshot`), which is left intact in the API and schema.

## Live references in this project

- **`Gurgeh Product UI.dc.html`** — every shipped screen rendered in brand (the
  visual target this CSS produces).
- **`code/_preview.html`** — this exact `style.gurgeh.css` applied to the app's
  real class names, as a static page (proof the drop-in works).
- **`Gurgeh Design Hub.dc.html`** — the index tying brand, landing, deck, and
  product together.
