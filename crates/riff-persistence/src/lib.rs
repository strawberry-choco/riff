//! riff-persistence — the stored entities and the Application Store contract.
//!
//! Everything that crosses the persistence boundary lives here: the stored
//! entities (tracks, albums, artists, playlists), the Application Store
//! ports plus their DTOs, and the vocabulary a Custom Smart Playlist's Rules
//! are written in (`rule`, `field_catalog`). This crate implements nothing —
//! the `SQLite` adapter lives in `riff-infra` — and it depends on `std`
//! alone, so the persistence
//! contract never drags in an audio, image, or database crate.
//!
//! `riff-backend` re-exports this surface at its historical qualified paths
//! (`riff_backend::domain`, `riff_backend::app::store`, ...), so the frontend
//! and the integration tests keep their existing imports.

#![forbid(unsafe_code)]
// The `key_enum!` table expands one recursion step per variant; the Shell
// namespace alone carries two hundred keys.
#![recursion_limit = "1024"]

pub mod errors;
pub mod fidelity;
pub mod field_catalog;
pub mod fingerprint;
pub mod levels;
pub mod messages;
pub mod path_identity;
pub mod playlist;
pub mod rule;
pub mod store;
pub mod sync;
pub mod tag_edit;
pub mod test_support;
pub mod thumbnail;
pub mod track;
