# Security advisory triage (runbook)

**SLA: triage within 72 hours of the alert** (BUSINESS_PLAN §12.2 charter).

## Where alerts come from

| Source | Trigger | Catches |
|---|---|---|
| `supply-chain` job in `ci.yml` | every push/PR | dependency changes vs current advisory DB |
| `audit.yml` (Mondays 06:00 UTC + manual) | weekly | NEW advisories against unchanged code |
| `cargo deny --locked check --warn unmaintained` (same CI job) | every push/PR | vulnerabilities, unsound or yanked crates, license/ban/source policy drift |

A red run on either workflow is the alert. Unmaintained dependencies are still reported as warnings in both scanners; read and triage those findings even when the run passes.

## Triage steps (agent-runnable; founder decides on releases)

1. **Read the finding**: `cargo audit` output names the crate, RUSTSEC id, severity, and fix version. Reproduce locally with `cargo audit` (fresh DB: `rm -rf ~/.cargo/advisory-db` first if stale).
2. **File it**: open a Linear issue in the gurgeh project — title `RUSTSEC-XXXX-XXXX: <crate>`, label `Distribution & DevOps`, priority by severity (≥7.0 → Urgent). Include: affected dependency path (`cargo tree -i <crate>`), whether the vulnerable code is reachable from Gurgeh's usage, and the proposed fix.
3. **Fix**: usually `cargo update -p <crate>` (semver-compatible). If the fix needs a major bump or upstream hasn't released one:
   - reachable/exploitable → founder decision on mitigation timeline (may warrant a patch release)
   - not reachable → add a dated `[advisories] ignore` entry to `deny.toml`/`audit.toml` **with the Linear issue linked** and a revisit date. Never ignore without a paper trail.
4. **Verify**: `cargo audit && cargo deny --locked check --warn unmaintained && cargo machete && cargo test --workspace --locked` green, push, confirm CI green.
5. **Release call (founder-only)**: if the fixed dependency ships in released binaries and the vulnerability is reachable, founder decides whether to cut a patch release (release checklist in PLAN-DEVOPS when it lands — ITW-41).

## Policy files

- `deny.toml` — license allowlist (permissive-only; MPL-2.0 allowed as file-level copyleft), bans (external wildcard versions denied; internal path deps exempt), source allowlist (crates.io only), yanked = deny.
- Workspace crates are `publish = false`; the `gurgeh` binary crate carries `[package.metadata.dist] dist = true` so cargo-dist still selects it — **do not remove one without the other**.

## History

- 2026-12-29: cleared RUSTSEC-2026-0724 (`zbus`, denial of service) by replacing `keyring` 3 with `keyring-core` and one store crate per platform. `keyring` 3's `crypto-rust` feature locked `zbus` 4 although Gurgeh never compiled it. RUSTSEC-2026-0374 (`basic-toml` unmaintained, build-time only) stays a warning: it comes from `age` through `i18n-config`, whose move to `toml` is [awaiting a release](https://github.com/kellpossible/cargo-i18n/issues/188).
- 2026-12-18: temporarily ignored RUSTSEC-2026-0620 with the serial backend and stable release toolchain as mitigations; revisit by 2027-03-18 ([HEI-4](Linear HEI-4)).
- 2026-07-13: first audit run caught RUSTSEC-2026-0185 (quinn-proto 0.11.14, high 7.5, remote memory exhaustion) + RUSTSEC-2026-0190 (anyhow unsound warning). Both fixed by `cargo update` the same day, before the gate was even wired into CI.
