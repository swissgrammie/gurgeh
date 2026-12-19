//! Serverless team feeds for Gurgeh.
//!
//! Each device appends signed entries to its own feed; files are
//! age-encrypted to the current roster and copied between machines by any
//! carrier (Syncthing, a shared folder, git, USB). Single-writer feeds mean
//! the union never conflicts; the roster is a deterministic fold over
//! `member` entries. Design: docs/plans/2026-10-31-serverless-team-sharing-design.md.
//!
//! This crate is pure: no clock, no keychain, no network, no Gurgeh storage.

#![allow(
    clippy::multiple_crate_versions,
    reason = "ed25519-dalek 2.x pins sha2/digest 0.10 and age pins hmac 0.12 while the workspace is on sha2 0.11; resolves when ed25519-dalek 3 / age 0.12 are adopted"
)]

pub mod canonical;
pub mod carrier;
pub mod entry;
pub mod error;
pub mod import;
pub mod invite;
pub mod keys;
pub mod live;
pub mod member;
pub mod roster;
pub mod seal;

pub use error::{FeedError, Result};
