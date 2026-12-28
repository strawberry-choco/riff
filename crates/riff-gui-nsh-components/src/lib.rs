#![forbid(unsafe_code)]
//! The riff presentation primitives on nsh: the state-free widgets the
//! screens share — the time readout, the empty state and the text button.
//! Each takes props and reads the theme crate; none names the app's shell,
//! its model or its state.
//!
//! - [`button`] — the text button family, one builder per weight and
//!   density, with the Tab ring reserved.
//! - [`cover`] — the cover tile: an artwork identity's pixels from the
//!   caller's lookup, or an idle well while nothing is held.
//! - [`empty_state`] — the one block every empty surface paints instead of
//!   nothing.
//! - [`sort_header`] — the listing header: the sort menu, the column labels
//!   and the entity A–Z toggle, with the standing order, mode and intents as
//!   props.
//! - [`time`] — the time-readout grammar every clock, position or length
//!   the app shows goes through.
//! - [`track_row`] — the track row: one anatomy every listing shows, with
//!   its display facts, mode and intents as props.
//!
//! The components crate is a leaf of the frontend below the app: it names
//! `riff-gui-nsh-theme`, `riff-persistence` (the shared contract crate every
//! slice already depends on, for the requested-size type and the sort order)
//! and no other `riff-*` crate, and reads the nsh core crate alone.

pub mod button;
pub mod cover;
pub mod empty_state;
pub mod sort_header;
pub mod time;
pub mod track_row;
