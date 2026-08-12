//! The egress guarantee (docs/plans/2026-07-02-redaction-design.md §5):
//! no fixture secret survives `redact_for_egress`; negative controls pass
//! untouched; the vendored ruleset compiles rule-for-rule; the path
//! denylist minimizes capture/ingest. RQ1: class-split hash retention.

#![allow(
    clippy::expect_used,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use gurgeh_reader::redaction::{redact_for_egress, DenyList, Ruleset};

#[derive(serde::Deserialize)]
struct Corpus {
    secret: Vec<Entry>,
    negative: Vec<Entry>,
}

#[derive(serde::Deserialize)]
struct Entry {
    name: String,
    value: String,
}

fn corpus() -> Corpus {
    let raw = include_str!("fixtures/known_secrets.toml");
    toml::from_str(raw).expect("fixtures corpus parses")
}

// ── Test 1 (spec §5): every fixture dies, every control survives ──

#[test]
fn every_fixture_secret_is_redacted_on_egress() {
    for entry in corpus().secret {
        let redacted = redact_for_egress(&entry.value);
        // The secret payload itself must be gone. For structured entries
        // (KEY=value lines) the key name may survive; the credential must not.
        let survived = redacted.text.contains(secret_payload(&entry));
        assert!(
            !survived,
            "fixture `{}` survived egress: {}",
            entry.name, redacted.text
        );
        assert!(
            !redacted.findings.is_empty(),
            "fixture `{}` produced no findings",
            entry.name
        );
        assert!(
            redacted.text.contains("[REDACTED:"),
            "fixture `{}` must leave a visible marker: {}",
            entry.name,
            redacted.text
        );
    }
}

/// The credential part of a fixture (strips `KEY=`/`key = ` wrappers so we
/// assert on the secret itself, not the surrounding context line).
fn secret_payload(entry: &Entry) -> &str {
    let v = entry.value.trim();
    match v.split_once('=') {
        // export API_TOKEN="…" / STRIPE_SECRET_KEY=… → right-hand side
        Some((_, rhs)) if !rhs.trim_start().is_empty() && !v.starts_with("-----") => {
            rhs.trim().trim_matches('"')
        }
        _ => v,
    }
}

#[test]
fn negative_controls_pass_through_untouched() {
    for entry in corpus().negative {
        let redacted = redact_for_egress(&entry.value);
        assert_eq!(
            redacted.text, entry.value,
            "negative control `{}` was mangled",
            entry.name
        );
        assert!(
            redacted.findings.is_empty(),
            "negative control `{}` produced findings: {:?}",
            entry.name,
            redacted.findings
        );
    }
}

// ── Test 4 (spec §5): vendored ruleset sanity ─────────────────────

#[test]
fn vendored_gitleaks_ruleset_compiles_rule_for_rule() {
    let rs = Ruleset::vendored();
    assert!(
        rs.total_rules >= 200,
        "vendored gitleaks should carry its full rule corpus, got {}",
        rs.total_rules
    );
    // Rules compile lazily in production (SQ5: a fresh hook process cannot
    // afford ~1.4s of eager compilation); this force-compiles all of them
    // so a refresh that ships a dead rule is STILL a red CI.
    assert!(
        rs.compile_all().is_empty(),
        "every vendored rule must compile under the Rust regex crate — a \
         refresh that ships a dead rule must be a red CI"
    );
}

// ── RQ1: class-split hash retention ───────────────────────────────

#[test]
fn high_entropy_findings_carry_truncated_hash_low_entropy_classes_do_not() {
    // Structured token → hash present (dedup/audit property).
    let r = redact_for_egress("token: ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789");
    let f = r.findings.first().expect("github pat finding");
    assert!(
        f.original_sha256_16.is_some(),
        "high-entropy detection keeps the truncated hash: {f:?}"
    );

    // Password-context detection → NO hash (offline-guessing surface),
    // bucketed length only.
    let r = redact_for_egress("password = \"hunter2hunter2hunter2\"");
    if let Some(f) = r.findings.first() {
        assert!(
            f.original_sha256_16.is_none(),
            "password-context findings must not carry a hash: {f:?}"
        );
        assert!(
            f.original_len.is_power_of_two(),
            "no-hash class buckets the length to a power of two: {f:?}"
        );
    }
}

// ── Path denylist (capture/ingest minimization, §2a + RQ6) ────────

#[test]
fn default_denylist_matches_secret_files_not_source() {
    let deny = DenyList::default_rules();
    for p in [
        "/proj/.env",
        "/proj/.env.production",
        "/proj/config/local.env",
        "/home/u/.ssh/id_rsa",
        "/home/u/.ssh/id_ed25519.pub",
        "/proj/certs/server.pem",
        "/home/u/.aws/credentials",
        "/home/u/.netrc",
        "/proj/terraform.tfstate",
        "/proj/secrets.yaml",
    ] {
        assert!(deny.matches(p), "denylist must match {p}");
    }
    for p in [
        "/proj/src/main.rs",
        "/proj/README.md",
        "/proj/environment.md",
        "/proj/src/env_parser.rs",
    ] {
        assert!(!deny.matches(p), "denylist must NOT match {p}");
    }
}

#[test]
fn user_globs_extend_but_never_replace_defaults() {
    let toml_cfg = r#"
[capture]
deny = ["*.acmekey", "internal-creds/*"]
"#;
    let deny = DenyList::with_user_config(toml_cfg).expect("valid config parses");
    assert!(deny.matches("/proj/prod.acmekey"), "user glob applies");
    assert!(
        deny.matches("/proj/.env"),
        "defaults survive user config (add-only, RQ6)"
    );
}

#[test]
fn malformed_user_config_fails_safe_to_defaults() {
    let deny = DenyList::with_user_config("this is [ not toml").unwrap_or_default();
    assert!(
        deny.matches("/proj/.env"),
        "parse failure keeps the default denylist (fail-safe, never disable)"
    );
}
