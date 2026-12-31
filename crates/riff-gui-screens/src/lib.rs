#![forbid(unsafe_code)]
//! The riff frontend's View surfaces, batch 1 (the reading surfaces): the
//! Library family (the flat listing, the browse drill-downs, the Folders
//! tree, the search flow and Flagged Tracks), the Properties readout with its
//! Inline Tag Editor, and the Fidelity pane with its shared presentation
//! module.
//!
//! The surfaces read the bridge's signal bundle, the model's view vocabulary
//! and the theme's tokens; they name no app-crate path and no platform path.
//! The composition (`riff_gui`) owns which surface fills the Stage, the
//! Escape chain's View layers and the row activation dispatch.

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "tests assert by unwrap/expect/panic"
    )
)]
#![allow(
    clippy::large_types_passed_by_value,
    reason = "UiState is a Copy bundle of signal handles, not data; a reference would outlive every closure that renders from it"
)]

pub mod fidelity;
pub mod fidelity_shared;
pub mod inspector;
pub mod library;
pub mod shared;

pub mod duplicate_tracks;
pub mod now_playing;
pub mod playlists;
pub mod queue;
pub mod settings;
pub mod smart_playlists;

#[cfg(debug_assertions)]
pub mod bridge_readout;
#[cfg(debug_assertions)]
pub mod dev_tokens;

pub(crate) mod loading;
