# Security advisory triage (runbook)

**SLA: triage within 72 hours of the alert** (BUSINESS_PLAN §12.2 charter).

## Where alerts come from

| Source | Trigger | Catches |
|---|---|---|
| `supply-chain` job in `ci.yml` | every push/PR | dependency changes vs current advisory DB |
| `audit.yml` (Mondays 06:00 UTC + manual) | weekly | NEW advisories against unchanged code |
| `cargo deny check` (same CI job) | every push/PR | license/ban/source policy drift, yanked crates |

A red run on either workflow is the alert. There is no silent path: both fail loudly.

## Triage steps (agent-runnable; founder decides on releases)

1. **Read the finding**: `cargo audit` output names the crate, RUSTSEC id, severity, and fix version. Reproduce locally with `cargo audit` (fresh DB: `rm -rf ~/.cargo/advisory-db` first if stale).
2. **File it**: open a Linear issue in the gurgeh project — title `RUSTSEC-XXXX-XXXX: <crate>`, label `Distribution & DevOps`, priority by severity (≥7.0 → Urgent). Include: affected dependency path (`cargo tree -i <crate>`), whether the vulnerable code is reachable from Gurgeh's usage, and the proposed fix.
3. **Fix**: usually `cargo update -p <crate>` (semver-compatible). If the fix needs a major bump or upstream hasn't released one:
   - reachable/exploitable → founder decision on mitigation timeline (may warrant a patch release)
   - not reachable → add a dated `[advisories] ignore` entry to `deny.toml`/`audit.toml` **with the Linear issue linked** and a revisit date. Never ignore without a paper trail.
4. **Verify**: `cargo audit && cargo deny check && cargo test --workspace` green, push, confirm CI green.
5. **Release call (founder-only)**: if the fixed dependency ships in released binaries and the vulnerability is reachable, founder decides whether to cut a patch release (release checklist in PLAN-DEVOPS when it lands — ITW-41).

## Policy files

- `deny.toml` — license allowlist (permissive-only; MPL-2.0 allowed as file-level copyleft), bans (external wildcard versions denied; internal path deps exempt), source allowlist (crates.io only), yanked = deny.
- Workspace crates are `publish = false`; the `gurgeh` binary crate carries `[package.metadata.dist] dist = true` so cargo-dist still selects it — **do not remove one without the other**.

## History

- 2026-07-13: first audit run caught RUSTSEC-2026-0185 (quinn-proto 0.11.14, high 7.5, remote memory exhaustion) + RUSTSEC-2026-0190 (anyhow unsound warning). Both fixed by `cargo update` the same day, before the gate was even wired into CI.
