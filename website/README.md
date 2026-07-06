# Website skeletons — DRAFT

Three single-file landing-page skeletons for gurgeh.dev, all on the existing brand
system (amber `#d9a441` on warm near-black, Spectral display + IBM Plex Sans/Mono,
faint game-board grid). Self-contained HTML — open any file in a browser. Fonts load
from Google Fonts; everything else is inline.

They are **not three designs to A/B — they are three positioning bets.** Pick the
message first; the chosen skeleton becomes the real site.

| File | Bet | Leads with | Best if… |
|---|---|---|---|
| `index-a-flight-recorder.html` | **Dev-lovable** (the approved plan's copy) | "See what your agents actually did." | The wedge is bottom-up developer adoption; you want the warmest, lowest-friction install story. |
| `index-b-proves-it.html` | **Review + attestation** (differentiates from Entire) | "The record that *proves* what your agents did." Observed-vs-narrated up front; ends on provenance. | You take the veris-report recommendation to lead on review + unexplained-changes + attestation rather than "cross-tool capture," which Entire now also claims. |
| `index-c-system-of-record.html` | **Substrate / governance** (enterprise, sober) | "What did your agents do — and can you prove it?" | You want the durable-half framing forward for regulated/design-partner conversations; editorial, less toy-like. |
| `index-d-before-the-commit.html` | **Fused A+B: pre-commit review** (the capture-point argument, post-Entire) | "Review your agent's work *before* it becomes history." | You take the 2026-07-06 positioning direction (ITW-24 comment): capture-at-turn strictly dominates capture-at-commit; observed-vs-narrated is the differentiator; sharing/attestation is act two. Adds the "Before the commit" comparison section neither A nor B has. |

## Open decision this surfaces
The Entire finding (`docs/research/2026-07-02-veris-deep-dive.md`) argues "cross-tool
Switzerland" is no longer differentiating. Variant **A** is the pre-Entire plan copy;
**B** and **C** embody the post-Entire positioning shift. Choosing between them is the
positioning call flagged as pending-founder — the pages make it concrete.

**Update 2026-07-06:** founder direction on ITW-24 (Entire saves the conversation in the
commit; Gurgeh gives the developer strictly more *before* the commit exists, which makes
history cleaner) produced variant **D**, which fuses A's hero warmth with B's
observed-vs-narrated differentiator and adds the capture-point comparison. D is the
working favourite pending the formal ITW-24 sign-off; C stays parked for the regulated
track.

## Live site (2026-07-06)
Founder picked **variant D**. `site/` is the canonical source of the LIVE site at
**https://gurgeh.ai** — pre-launch **waitlist mode**: CTAs are `mailto:early@gurgeh.ai`
(needs GoDaddy email forwarding), install command shown but marked "at launch," no
GitHub links while the product repo is private. Deployed via the public repo
`swissgrammie/gurgeh.ai` (GitHub Pages, custom domain + CNAME). To update: edit
`site/`, copy to a clone of the public repo, push. At launch: swap waitlist CTAs for
install/GitHub CTAs (one commit — the launch-day flip is in ITW-44's runbook).

## Not done (deliberately — skeleton scope)
- Hero visual is a **static mock record**, not the demo GIF (PLAN-WEBSITE collateral #2).
- Real routes (`/docs`, `/blog`, `/pricing`) are hrefs only.
- No build tooling. PLAN-WEBSITE suggests Astro or plain static — these are plain static
  and can stay that way or seed an Astro `src/pages/index.astro`.
- Copy is drop-in from PLAN-WEBSITE / the founding essay; edit for voice.
