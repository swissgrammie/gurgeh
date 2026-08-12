//! Redaction engine — secrets must not leave the machine.
//!
//! Implements the APPROVED design (`docs/plans/2026-07-02-redaction-design.md`):
//! - §2a capture/ingest **minimization**: a path denylist (`DenyList`) drops
//!   the *contents* of secret-bearing files while keeping the event itself.
//! - §2b egress **hard guarantee**: `redact_for_egress` runs the vendored
//!   gitleaks ruleset + an entropy fallback and replaces every finding with
//!   a `[REDACTED:<rule-id>:<hash8>]` marker. Over-redact, never under-redact.
//! - §4 annotations: a redaction is recorded, never silent. RQ1 class-split:
//!   high-entropy detections keep a truncated SHA-256 (dedup/audit);
//!   password-context and denylist classes store NO hash and a length
//!   bucketed to a power of two (zero offline-guessing surface).
//!
//! The gitleaks allowlists are deliberately NOT applied on egress: the
//! canonical AWS documentation key must die like any other credential
//! (the fixtures corpus enshrines this).

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Recorded in place of redacted content — see design §4. Never the original.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RedactionFinding {
    pub redacted: bool,
    pub rule_id: String,
    pub detector_version: String,
    /// Field path at capture/ingest; None for inline egress spans.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Truncated (64-bit) SHA-256 of the original — high-entropy classes
    /// only (RQ1). None for password-context / denylist classes.
    pub original_sha256_16: Option<String>,
    /// Exact length for hashed classes; bucketed to a power of two for
    /// no-hash classes (exact password length is itself a hint).
    pub original_len: usize,
}

/// Result of an egress scan: text with markers + the finding sidecar.
#[derive(Debug, Clone)]
pub struct Redacted {
    pub text: String,
    pub findings: Vec<RedactionFinding>,
}

pub const DETECTOR_VERSION: &str = "gitleaks-8.x-vendored-2026-07-13";

const VENDORED_GITLEAKS: &str = include_str!("../rulesets/gitleaks.toml");

// ─── Ruleset: vendored gitleaks + gurgeh-native supplements ────────

/// A rule whose regex compiles ON FIRST USE. Eager compilation of all 222
/// vendored patterns costs ~1.4s — paid per PROCESS, and the hook handler
/// is a fresh process on every Stop, which blows the SQ5 p95 < 100 ms
/// budget. Every content rule carries a keyword prefilter, so a typical
/// payload compiles a handful of rules at most.
#[derive(Debug)]
struct CompiledRule {
    id: String,
    pattern: String,
    /// Lazily compiled regex. A compile failure is cached as the diagnostic
    /// string so [`Ruleset::compile_all`] can return it — a dead rule never
    /// fails silently.
    regex: std::sync::OnceLock<Result<regex::Regex, String>>,
    /// Shannon-entropy gate on the candidate secret (gitleaks `entropy`).
    entropy: Option<f64>,
    /// Capture group holding the secret; 0 = whole match.
    secret_group: usize,
    /// Lowercased keyword prefilter — rule is skipped when none appear.
    keywords: Vec<String>,
}

impl CompiledRule {
    /// Compile on first use and cache the outcome (regex or the failure
    /// diagnostic).
    fn compiled(&self) -> &Result<regex::Regex, String> {
        self.regex
            .get_or_init(|| match compile_rule_regex(&self.pattern) {
                Ok(re) => Ok(re),
                Err(e) => Err(format!("rule {} failed to compile: {e}", self.id)),
            })
    }

    /// The compiled regex, or `None` if the pattern fails to compile (the
    /// failure is recorded as a diagnostic — see [`Ruleset::compile_all`]).
    fn regex(&self) -> Option<&regex::Regex> {
        self.compiled().as_ref().ok()
    }
}

#[derive(Debug)]
pub struct Ruleset {
    rules: Vec<CompiledRule>,
    /// Path-only rules guard file *names* (the `DenyList` covers that
    /// boundary); their patterns are kept solely so `compile_all` can prove
    /// they still compile.
    sanity_only_patterns: Vec<(String, String)>,
    pub total_rules: usize,
}

#[derive(Deserialize)]
struct GitleaksConfig {
    #[serde(default)]
    rules: Vec<GitleaksRule>,
}

#[derive(Debug, Deserialize)]
struct GitleaksRule {
    id: String,
    #[serde(default)]
    regex: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    entropy: Option<f64>,
    #[serde(default, rename = "secretGroup")]
    secret_group: Option<usize>,
    #[serde(default)]
    keywords: Vec<String>,
}

/// Rules Gurgeh adds on top of gitleaks (over-redact posture). The
/// connection-string rule exists because a `postgres://user:pass@host` URL
/// carries a password with no keyword context an entropy scan would key on.
struct SupplementalRule {
    id: &'static str,
    pattern: &'static str,
    entropy: Option<f64>,
    secret_group: usize,
    keywords: &'static [&'static str],
}

const SUPPLEMENTAL_RULES: &[SupplementalRule] = &[SupplementalRule {
    id: "connection-string-password",
    pattern: r"[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:([^@\s]{4,})@",
    entropy: None,
    secret_group: 1,
    keywords: &["://"],
}];

impl Ruleset {
    /// The vendored gitleaks ruleset + supplements, compiled once.
    #[allow(
        clippy::excessive_nesting,
        reason = "sequential guard chain over vendored rule entries"
    )]
    pub fn vendored() -> &'static Ruleset {
        static RULESET: OnceLock<Ruleset> = OnceLock::new();
        RULESET.get_or_init(|| {
            let cfg: GitleaksConfig =
                toml::from_str(VENDORED_GITLEAKS).expect("vendored gitleaks.toml parses");
            let total = cfg.rules.len();
            let mut rules = Vec::with_capacity(total);
            let mut sanity_only_patterns = Vec::new();
            for r in cfg.rules {
                match (&r.regex, &r.path) {
                    // Content rules join the (lazily compiled) scan set.
                    (Some(re), _) => rules.push(CompiledRule {
                        id: r.id,
                        pattern: re.clone(),
                        regex: std::sync::OnceLock::new(),
                        entropy: r.entropy,
                        secret_group: r.secret_group.unwrap_or(0),
                        keywords: r.keywords.iter().map(|k| k.to_lowercase()).collect(),
                    }),
                    // Path-only rules guard file *names*; the DenyList
                    // covers that boundary. Kept for the compile sanity.
                    (None, Some(p)) => sanity_only_patterns.push((r.id, p.clone())),
                    (None, None) => {}
                }
            }
            for rule in SUPPLEMENTAL_RULES {
                rules.push(CompiledRule {
                    id: rule.id.to_string(),
                    pattern: rule.pattern.to_string(),
                    regex: std::sync::OnceLock::new(),
                    entropy: rule.entropy,
                    secret_group: rule.secret_group,
                    keywords: rule.keywords.iter().map(|k| k.to_lowercase()).collect(),
                });
            }
            Ruleset {
                rules,
                sanity_only_patterns,
                total_rules: total,
            }
        })
    }

    /// Force-compile every vendored pattern (content + path-only) and
    /// return the compile failures as diagnostics (empty = every rule
    /// compiles). The sanity test asserts this is empty — a pattern the
    /// regex crate stops accepting is a red CI, exactly as it was under
    /// eager compilation.
    pub fn compile_all(&self) -> Vec<String> {
        let mut failures = Vec::new();
        for rule in &self.rules {
            if SUPPLEMENTAL_RULES.iter().any(|s| s.id == rule.id) {
                continue;
            }
            if let Err(e) = rule.compiled() {
                failures.push(e.clone());
            }
        }
        for (id, pattern) in &self.sanity_only_patterns {
            if let Err(e) = compile_rule_regex(pattern) {
                failures.push(format!("rule {id} failed to compile: {e}"));
            }
        }
        failures
    }
}

/// gitleaks' generic rules carry large bounded repetitions that overflow
/// the regex crate's default 10MB compiled-size limit — raise it. These
/// compile once at startup; the limit guards compile-time memory only.
fn compile_rule_regex(pattern: &str) -> Result<regex::Regex, regex::Error> {
    regex::RegexBuilder::new(pattern)
        .size_limit(1 << 26) // 64MB
        .build()
}

// ─── Entropy fallback (design §3, detect-secrets thresholds) ───────

// Counts and ratios are bounded by string length; f64 precision loss is
// irrelevant at these magnitudes (the audit's noise class).
#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss,
    reason = "entropy math on bounded string lengths; f64 precision irrelevant at these magnitudes"
)]
fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = std::collections::HashMap::new();
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    let len = s.chars().count() as f64;
    counts
        .values()
        .map(|&n| {
            let p = n as f64 / len;
            -p * p.log2()
        })
        .sum()
}

fn context_keyword_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(key|token|secret|password|passwd|pwd|credential|authorization|bearer)\b",
        )
        .expect("context regex compiles")
    })
}

fn password_context_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\b(password|passwd|pwd)\b").expect("password regex compiles")
    })
}

fn b64_candidate_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"[A-Za-z0-9+/=_-]{20,}").expect("b64 regex compiles"))
}

fn hex_candidate_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\b[0-9a-fA-F]{20,}\b").expect("hex regex compiles"))
}

// ─── RQ1 class split ───────────────────────────────────────────────

/// No-hash classes: a 64-bit hash of a guessable original is an offline
/// dictionary target, and annotations sync in Phase 2.
fn is_no_hash_class(rule_id: &str) -> bool {
    rule_id.starts_with("path-denylist")
        || rule_id.contains("password")
        || rule_id == "connection-string-password"
}

fn truncated_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let (head, _) = digest.split_at(8);
    hex::encode_upper_lower(head)
}

// Tiny local hex encoder (avoids a dependency for 8 bytes).
mod hex {
    // Capacity math is bounded by input length; write! into a String is
    // infallible (the std idiom) — see schema's hex_lower.
    #[allow(
        clippy::let_underscore_must_use,
        clippy::arithmetic_side_effects,
        reason = "capacity math bounded by input length; write! into a String is infallible"
    )]
    pub(super) fn encode_upper_lower(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(out, "{b:02x}");
        }
        out
    }
}

fn make_finding(rule_id: &str, original: &str, field: Option<String>) -> RedactionFinding {
    let no_hash = is_no_hash_class(rule_id);
    RedactionFinding {
        redacted: true,
        rule_id: rule_id.to_string(),
        detector_version: DETECTOR_VERSION.to_string(),
        field,
        original_sha256_16: if no_hash {
            None
        } else {
            Some(truncated_sha256(original.as_bytes()))
        },
        original_len: if no_hash {
            original.len().next_power_of_two()
        } else {
            original.len()
        },
    }
}

fn marker_for(finding: &RedactionFinding) -> String {
    match &finding.original_sha256_16 {
        Some(h) => format!("[REDACTED:{}:{}]", finding.rule_id, &h[..8]),
        None => format!("[REDACTED:{}]", finding.rule_id),
    }
}

// ─── Egress scan (design §2b) ──────────────────────────────────────

#[derive(Debug)]
struct Span {
    start: usize,
    end: usize,
    rule_id: String,
}

/// The single egress choke point: no string reaches a network client
/// without passing through here. Over-redact, never under-redact.
#[allow(
    clippy::excessive_nesting,
    clippy::arithmetic_side_effects,
    reason = "sequential guard chain over rule matches and spans; span math bounded by text length"
)]
pub fn redact_for_egress(text: &str) -> Redacted {
    let ruleset = Ruleset::vendored();
    let lower = text.to_lowercase();
    let mut spans: Vec<Span> = Vec::new();

    // 1. Ruleset scan with keyword prefilter.
    for rule in &ruleset.rules {
        if !rule.keywords.is_empty() && !rule.keywords.iter().any(|k| lower.contains(k)) {
            continue;
        }
        // Compilation happens here, on first keyword hit — see CompiledRule.
        let Some(regex) = rule.regex() else {
            continue;
        };
        for caps in regex.captures_iter(text) {
            let Some(m) = caps.get(rule.secret_group).or_else(|| caps.get(0)) else {
                continue;
            };
            if let Some(gate) = rule.entropy {
                if shannon_entropy(m.as_str()) < gate {
                    continue;
                }
            }
            spans.push(Span {
                start: m.start(),
                end: m.end(),
                rule_id: rule.id.clone(),
            });
        }
    }

    // 2. Entropy fallback — unknown-format tokens in secret-ish context.
    for line_span in line_spans(text) {
        let line = &text[line_span.0..line_span.1];
        if !context_keyword_re().is_match(line) {
            continue;
        }
        for m in b64_candidate_re().find_iter(line) {
            if shannon_entropy(m.as_str()) >= 4.5 {
                spans.push(Span {
                    start: line_span.0 + m.start(),
                    end: line_span.0 + m.end(),
                    rule_id: "entropy-base64".to_string(),
                });
            }
        }
        for m in hex_candidate_re().find_iter(line) {
            if shannon_entropy(m.as_str()) >= 3.0 {
                spans.push(Span {
                    start: line_span.0 + m.start(),
                    end: line_span.0 + m.end(),
                    rule_id: "entropy-hex".to_string(),
                });
            }
        }
    }

    if spans.is_empty() {
        return Redacted {
            text: text.to_string(),
            findings: Vec::new(),
        };
    }

    // 3. Merge overlaps (first rule to claim a region names it), replace
    //    from the end so offsets stay valid.
    spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    let mut merged: Vec<Span> = Vec::new();
    for s in spans {
        match merged.last_mut() {
            Some(last) if s.start < last.end => {
                if s.end > last.end {
                    last.end = s.end;
                }
            }
            _ => merged.push(s),
        }
    }

    let lines = line_spans(text);
    let mut out = text.to_string();
    let mut findings = Vec::with_capacity(merged.len());
    for s in merged.iter().rev() {
        let original = &text[s.start..s.end];
        // RQ1: a detection sitting in password context is no-hash class
        // regardless of which rule found it — the original is guessable.
        let in_password_context = lines
            .iter()
            .find(|(a, b)| s.start >= *a && s.start < *b)
            .is_some_and(|(a, b)| password_context_re().is_match(&text[*a..*b]));
        let rule_id = if in_password_context && !is_no_hash_class(&s.rule_id) {
            format!("{}-password-context", s.rule_id)
        } else {
            s.rule_id.clone()
        };
        let finding = make_finding(&rule_id, original, None);
        out.replace_range(s.start..s.end, &marker_for(&finding));
        findings.push(finding);
    }
    findings.reverse();

    Redacted {
        text: out,
        findings,
    }
}

// Indices are bounded by text length (start = i + 1 on a b'\n' position).
#[allow(
    clippy::arithmetic_side_effects,
    reason = "span indices bounded by text length"
)]
fn line_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            spans.push((start, i));
            start = i + 1;
        }
    }
    if start < text.len() {
        spans.push((start, text.len()));
    }
    spans
}

// ─── Path denylist (design §2a + RQ6) ──────────────────────────────

/// Default deny globs from the design doc §2a — matched against the
/// basename and against the full path (for directory-qualified entries).
const DEFAULT_DENY: &[&str] = &[
    ".env",
    ".env.*",
    "*.env",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "*.asc",
    "*.gpg",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
    "id_dsa*",
    "*.ppk",
    "credentials",
    ".netrc",
    "_netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".htpasswd",
    ".aws/credentials",
    ".kube/config",
    ".docker/config.json",
    ".config/gcloud/*",
    "*.tfstate",
    "*.tfstate.backup",
    "secrets.yml",
    "secrets.yaml",
    "secring.*",
];

#[derive(Debug)]
pub struct DenyList {
    set: globset::GlobSet,
}

#[derive(Deserialize, Default)]
struct RedactionConfig {
    #[serde(default)]
    capture: CaptureConfig,
}

#[derive(Deserialize, Default)]
struct CaptureConfig {
    #[serde(default)]
    deny: Vec<String>,
}

impl Default for DenyList {
    fn default() -> Self {
        Self::default_rules()
    }
}

impl DenyList {
    /// The built-in denylist. Defaults can be EXTENDED by user config but
    /// never removed (RQ6: add-only).
    pub fn default_rules() -> Self {
        Self::build(&[]).expect("default denylist globs compile")
    }

    /// Defaults + user `[capture].deny` globs from `.gurgeh/redaction.toml`
    /// content. Malformed config is an Err — callers fall back to defaults
    /// (fail-safe: a broken config must never DISABLE redaction).
    pub fn with_user_config(toml_str: &str) -> Result<Self, String> {
        let cfg: RedactionConfig =
            toml::from_str(toml_str).map_err(|e| format!("redaction.toml: {e}"))?;
        Self::build(&cfg.capture.deny)
    }

    fn build(extra: &[String]) -> Result<Self, String> {
        let mut builder = globset::GlobSetBuilder::new();
        let all = DEFAULT_DENY
            .iter()
            .map(std::string::ToString::to_string)
            .chain(extra.iter().cloned());
        for pat in all {
            // Match the pattern at any depth: as a basename glob and as a
            // path-suffix glob (for entries like `.aws/credentials`).
            for full in [pat.clone(), format!("**/{pat}")] {
                let glob = globset::GlobBuilder::new(&full)
                    .literal_separator(false)
                    .build()
                    .map_err(|e| format!("bad deny glob {pat}: {e}"))?;
                builder.add(glob);
            }
        }
        let set = builder.build().map_err(|e| e.to_string())?;
        Ok(DenyList { set })
    }

    /// Does this path's contents belong to the deny class?
    pub fn matches(&self, path: &str) -> bool {
        if self.set.is_match(path) {
            return true;
        }
        std::path::Path::new(path)
            .file_name()
            .is_some_and(|n| self.set.is_match(n.to_string_lossy().as_ref()))
    }

    /// The annotation + inline marker for a denylisted file's contents.
    /// RQ1: denylist class carries no hash; length buckets to 2^n.
    pub fn finding_for(path: &str, field: &str, original_len: usize) -> RedactionFinding {
        RedactionFinding {
            redacted: true,
            rule_id: format!("path-denylist:{}", basename(path)),
            detector_version: DETECTOR_VERSION.to_string(),
            field: Some(field.to_string()),
            original_sha256_16: None,
            original_len: original_len.next_power_of_two(),
        }
    }
}

fn basename(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Inline replacement text for denylisted content (what the dashboard
/// shows: THAT something was redacted, never what).
pub fn denylist_marker(path: &str) -> String {
    format!("[REDACTED:path-denylist:{}]", basename(path))
}

/// The project's merged denylist: defaults + `[capture].deny` globs from
/// `<project>/.gurgeh/redaction.toml`. Fail-safe: a missing or malformed
/// config keeps the defaults — a broken file can never DISABLE redaction.
pub fn deny_list_for_project(project_path: &str) -> DenyList {
    let cfg = std::path::Path::new(project_path)
        .join(".gurgeh")
        .join("redaction.toml");
    if let Ok(raw) = std::fs::read_to_string(&cfg) {
        if let Ok(list) = DenyList::with_user_config(&raw) {
            return list;
        }
    }
    DenyList::default_rules()
}

/// File-content tools whose bodies the denylist strips at capture/ingest.
fn is_file_content_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "Read" | "read" | "View" | "Write" | "write" | "Edit" | "edit" | "MultiEdit"
    )
}

/// Capture-time minimization (§2a): scrub a raw hook payload in place.
/// When a file-content tool touches a denylisted path, the content-bearing
/// response is replaced with the §4 annotation object and content-bearing
/// input fields with the inline marker. The event — path, tool, timing —
/// is kept. Returns true when something was scrubbed.
pub fn scrub_hook_payload(deny: &DenyList, payload: &mut serde_json::Value) -> bool {
    let tool_name = payload
        .get("tool_name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    if !is_file_content_tool(&tool_name) {
        return false;
    }
    let Some(path) = payload
        .get("tool_input")
        .and_then(|i| i.get("file_path").or_else(|| i.get("path")))
        .and_then(|p| p.as_str())
        .map(str::to_string)
    else {
        return false;
    };
    if !deny.matches(&path) {
        return false;
    }

    let marker = denylist_marker(&path);
    let mut scrubbed = false;
    for response_key in ["tool_response", "tool_output"] {
        if let Some(slot) = payload.get_mut(response_key) {
            let original_len = slot.to_string().len();
            let finding = DenyList::finding_for(&path, response_key, original_len);
            *slot = serde_json::to_value(&finding)
                .unwrap_or_else(|_| serde_json::Value::String(marker.clone()));
            scrubbed = true;
        }
    }
    if let Some(input) = payload
        .get_mut("tool_input")
        .and_then(|i| i.as_object_mut())
    {
        for key in ["content", "new_string", "old_string", "edits"] {
            if input.contains_key(key) {
                input.insert(key.into(), serde_json::Value::String(marker.clone()));
                scrubbed = true;
            }
        }
    }
    scrubbed
}

/// Minimization (§2a): when a file-content tool touches a denylisted path,
/// drop the contents — result body and any content-bearing input fields —
/// and leave the marker. The event itself (path, tool, timing) is kept.
/// Returns true when something was scrubbed.
pub fn scrub_tool_call(
    deny: &DenyList,
    tool_name: &str,
    input: &mut serde_json::Value,
    result: &mut Option<String>,
) -> bool {
    if !is_file_content_tool(tool_name) {
        return false;
    }
    let Some(path) = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(|p| p.as_str())
        .map(str::to_string)
    else {
        return false;
    };
    if !deny.matches(&path) {
        return false;
    }
    let marker = denylist_marker(&path);
    if result.is_some() {
        *result = Some(marker.clone());
    }
    if let Some(obj) = input.as_object_mut() {
        for key in ["content", "new_string", "old_string", "edits"] {
            if obj.contains_key(key) {
                obj.insert(key.into(), serde_json::Value::String(marker.clone()));
            }
        }
    }
    true
}

// ─── v3 event redactor (schema §5.2 slot, wired to this engine) ─────

/// The shipped redaction engine plugged into the v3 event schema's
/// redact-before-hash slot: walks every string in an event body through
/// [`redact_for_egress`] and returns schema-level markers. Deterministic for
/// a given (payload, [`DETECTOR_VERSION`]) — what keeps re-ingest stable
/// under an unchanged policy.
#[derive(Debug, Default)]
pub struct EngineRedactor;

impl gurgeh_schema::event::Redactor for EngineRedactor {
    fn redact(&self, body: &mut serde_json::Value) -> Vec<gurgeh_schema::event::RedactionMarker> {
        let mut markers = Vec::new();
        redact_value(body, "$", &mut markers);
        markers
    }

    fn policy_version(&self) -> &str {
        DETECTOR_VERSION
    }
}

fn redact_value(
    value: &mut serde_json::Value,
    json_path: &str,
    markers: &mut Vec<gurgeh_schema::event::RedactionMarker>,
) {
    match value {
        serde_json::Value::String(s) => {
            let redacted = redact_for_egress(s);
            if !redacted.findings.is_empty() {
                for finding in &redacted.findings {
                    markers.push(gurgeh_schema::event::RedactionMarker {
                        json_path: json_path.to_string(),
                        rule_id: finding.rule_id.clone(),
                        // Truncated (64-bit) digest per RQ1 — None for
                        // no-hash classes.
                        content_sha256: finding.original_sha256_16.clone(),
                        policy_version: finding.detector_version.clone(),
                    });
                }
                *s = redacted.text;
            }
        }
        serde_json::Value::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                redact_value(item, &format!("{json_path}[{i}]"), markers);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                redact_value(item, &format!("{json_path}.{key}"), markers);
            }
        }
        _ => {}
    }
}
