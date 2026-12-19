//! Gurgeh CLI library: testable internals.
//!
//! The binary entry point is `src/main.rs`. This library exposes the testable
//! commit pipeline (and helpers it depends on) so unit tests can exercise
//! `gurgeh commit` without spawning the full CLI process.

// rust-quality-kit enforcement allows (all with reasons, per the kit's
// anti-Goodhart lock):
// - print_stdout/print_stderr: this is the CLI crate — the kit's own
//   template sanctions this exact per-crate escape for CLI binaries
//   ("#[allow(clippy::print_stdout, reason = \"CLI output\")]"), report §4.1
//   item 2; the binary target carries the same allow in main.rs.
// - expect_used: the few expects carry why-impossible messages (audit §3).
// - missing_errors_doc/missing_panics_doc: internal crate (publish=false);
//   error paths are typed thiserror enums; advisory warn lints.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::expect_used,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::multiple_crate_versions,
    reason = "CLI output is the product (kit-sanctioned per-crate print allow); internal crate with typed error enums; supply-chain: remaining duplicates are semver-pinned host pairs — hashbrown 0.16.1 (indexmap 2.13 <- h2 <- hyper <- axum/reqwest) vs 0.17.1 (hashlink 0.12.1 <- rusqlite 0.40), getrandom 0.2.17 (ring) vs 0.4.2 (uuid/tempfile) — not dedupable without breaking pinned constraints; hashbrown 0.15.5 + foldhash 0.1.5 are wasm32-wasip2-target-only via getrandom's wasip2 dep chain; windows-sys/targets are windows-only lockfile entries; winnow/toml and hashbrown 0.14 were deduped via cargo update"
)]

pub mod commit;
pub mod demo;
pub mod forge;
pub mod github;
pub mod gitlab;
pub mod hooks;
pub mod hooks_config;
pub mod ingest;
pub mod keystore;
pub mod link;
pub mod log_cmd;
pub mod mr_init;
pub mod mr_update;
pub mod remote;
pub mod review;
pub mod room;
pub mod server;
pub mod share;
pub mod team;

use gurgeh_storage::{LocalStore, StorageLayout};

/// Open the default Gurgeh local store: `$GURGEH_HOME` when set, else `~/.gurgeh/`.
pub fn open_store() -> Result<LocalStore, Box<dyn std::error::Error>> {
    let layout = StorageLayout::default_location().ok_or(
        "Could not determine where to store Gurgeh data: the HOME environment variable \
         is unset and GURGEH_HOME is not set either. \
         Fix: export HOME to your home directory, or point GURGEH_HOME at a directory \
         Gurgeh can use (e.g. `export GURGEH_HOME=/data/gurgeh`).",
    )?;
    Ok(LocalStore::open(layout.root())?)
}
