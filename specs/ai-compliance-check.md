# AI Compliance Check

> Compare extracted intent to actual code changes. Flag divergences.

## Crate

`crates/chronicle-ai` (module: `compliance`)

## Dependencies

- /specs/session-schema.md — Session
- /specs/ai-intent-extraction.md — ExtractedIntent

## Output

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceResult {
    pub status: ComplianceStatus,
    pub delivered: Vec<String>,
    pub missing: Vec<String>,
    pub unexpected: Vec<String>,
    pub reasoning: String,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComplianceStatus {
    Compliant,
    Partial,
    Divergent,
}
```

## Acceptance Criteria

1. Intent="add search bar", SearchBar component created → Compliant.
2. Intent="add search bar", only README updated → Divergent.
3. Intent="add search bar", search bar + unrelated CSS refactor → Partial, unexpected includes CSS.
4. Completes within 60 seconds.
