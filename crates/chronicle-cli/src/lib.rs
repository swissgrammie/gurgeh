//! Chronicle CLI library: testable internals.
//!
//! The binary entry point is `src/main.rs`. This library exposes the testable
//! commit pipeline (and helpers it depends on) so unit tests can exercise
//! `chronicle commit` without spawning the full CLI process.

pub mod commit;
pub mod forge;
pub mod github;
pub mod gitlab;
pub mod mr_init;
pub mod mr_update;
pub mod remote;
pub mod review;
pub mod server;

use chronicle_storage::{LocalStore, StorageLayout};

/// Open the default Chronicle local store at `~/.chronicle/`.
pub fn open_store() -> Result<LocalStore, Box<dyn std::error::Error>> {
    let layout =
        StorageLayout::default_location().ok_or("Could not determine home directory")?;
    Ok(LocalStore::open(layout.root())?)
}
