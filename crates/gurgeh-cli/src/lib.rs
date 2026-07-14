//! Gurgeh CLI library: testable internals.
//!
//! The binary entry point is `src/main.rs`. This library exposes the testable
//! commit pipeline (and helpers it depends on) so unit tests can exercise
//! `gurgeh commit` without spawning the full CLI process.

pub mod commit;
pub mod demo;
pub mod forge;
pub mod github;
pub mod gitlab;
pub mod hooks;
pub mod hooks_config;
pub mod ingest;
pub mod log_cmd;
pub mod mr_init;
pub mod mr_update;
pub mod remote;
pub mod review;
pub mod server;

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
