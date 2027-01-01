#![forbid(unsafe_code)]
//! The riff frontend on nsh: the `riff` binary, the workspace's one frontend
//! since the egui crates were deleted at N15 (ADR 0022).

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
//!
//! N2 ports the design system: the `riff-gui-theme` crate carries the
//! palette, tokens, fonts and icons ported from
//! `crates/riff-gui-theme/src/theme.rs`, and `theme.json`'s `cssVars` maps
//! restyle the `nsh_base` defaults. N3 adds
//! the `riff-backend` edge: the `riff-gui-bridge` crate owns the `AppRuntime`
//! from the Composition Root and the `riff-gui-model` view vocabulary, and
//! the pump in [`riff_gui_bridge::pump`] is the app's one signal writer. N4
//! adds the shell: the titlebar/sidebar/player-bar chrome over the signals
//! and the transport, the keyboard map, and the window-geometry loop through
//! the settings store. The shell is its own crate ([`riff_gui_shell`]) since
//! the frontend split; the app composition hands it one [`Surfaces`] value at
//! mount.
//!
//! [`Surfaces`]: riff_gui_shell::Surfaces

mod app;
pub mod composition;
pub use platform::dev_env;
mod intent_registry;
pub mod platform;

/// The window title, and the name `nsh.json` carries. The shell paints it
/// (`riff_gui_shell::APP_NAME`); the app crate re-exports it so the binary
/// and the scaffold tests keep naming one constant.
pub use riff_gui_shell::APP_NAME;

pub use app::{App, AppProps, StorePath};
use nsh_core::prelude::*;

/// The Application Store the one-shot console front end works against when a
/// command carries no `--store` override: the same rules the GUI path applies
/// in `main`.
///
/// The console path never reaches back into this crate for the location — the
/// binary hands the CLI this resolver as a parameter (see `riff_cli::run`), so
/// the console crate keeps its own dependency edge. A failure is a rendered
/// CLI error sentence, not a process exit, so a command reports it through
/// the same `error: <message>` channel as every other failure.
///
/// # Errors
///
/// Returns the store-location failure when the platform provides no
/// data-local directory.
pub fn cli_store_path() -> Result<std::path::PathBuf, riff_cli::output::CliError> {
    store_path().map_err(|error| {
        riff_cli::output::CliError::new(riff_cli::messages::render(&error.to_detail()).text)
    })
}

/// The application id: the taskbar's grouping key on Windows, the data
/// directory's name on Linux. `nsh.json` carries the same string; a scaffold
/// test keeps the two equal.
pub const APP_ID: &str = "io.github.strawberry-choco.riff";

/// The Application Store this frontend opens: `riff.sqlite3` in the
/// platform's data-local directory, the same store the legacy JSON files
/// lived beside. A development build keeps its store under the workspace's
/// `.tmp` instead, so a debug run never touches production data; the `.env`
/// at the workspace root overrides that with [`dev_env::DATA_DIR_KEY`].
/// `RIFF_N3_STORE` wins over all of it and points at the workspace's
/// `.scratch/nsh-n3/store/riff.sqlite3` in the headless fixture tests.
///
/// `main` resolves this before the window opens and creates the directory;
/// the app component spawns the runtime over the same path.
///
/// # Errors
///
/// Returns the backend's store error when the platform provides no
/// data-local directory. Never anchor this to `CARGO_MANIFEST_DIR`: that is
/// the build machine's path and is absent (or unwritable) where a packaged
/// app runs.
pub fn store_path() -> Result<std::path::PathBuf, riff_backend::app::errors::StoreError> {
    if let Some(override_path) = std::env::var_os("RIFF_N3_STORE") {
        return Ok(std::path::PathBuf::from(override_path));
    }
    if let Some(dir) = dev_env::env_file_value(dev_env::DATA_DIR_KEY) {
        return Ok(std::path::PathBuf::from(dir).join("riff.sqlite3"));
    }
    if let Some(dir) = dev_env::dev_data_dir() {
        return Ok(dir.join("riff.sqlite3"));
    }
    riff_backend::composition::default_store_path()
}

/// The app's UI set (`nsh.json` `"rust"`): what a TSX entry imports from
/// `riff/native`, and what the generated `registry()` hands a test.
#[native_module("riff/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.assets(assets!());
    // The theme crate's two license files: hand-listed in the theme crate so
    // they ride every package shape without dragging the vendored TTFs along
    // (those are compiled in already).
    registry.assets(riff_gui_theme::LICENSE_ASSETS);
    // The compiled dictionaries, installed on every engine that serves the
    // set, in its reactive runtime, before the first op. The runner `nsh
    // package` generates builds its root from `nsh.json` and reads a
    // `locales/` directory this crate does not have — it never runs
    // `main.rs`'s `Root::translations` wiring — so without this setup the
    // packaged app shows `<locale>.<key>` for every text (the 0.3.0 release
    // bug). `AppBody` installs them again at mount, after any translations
    // the root carried; the merge is idempotent.
    registry.setup(riff_gui_model::i18n::install_translations);
}
