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
//! N2 ports the design system: [`theme`] carries the palette, tokens,
//! fonts and icons ported from `crates/riff-gui-theme/src/theme.rs`, and
//! `theme.json`'s `cssVars` maps restyle the `nsh_base` defaults. N3 adds
//! the `riff-backend` edge: [`bridge`] owns the `AppRuntime` from the
//! Composition Root and the [`model`] view vocabulary, and the pump in
//! [`bridge::pump`] is the app's one signal writer. N4 adds the [`shell`]:
//! the titlebar/sidebar/player-bar chrome over the signals and the
//! transport, the keyboard map, and the window-geometry loop through the
//! settings store.

mod app;
pub mod bridge;
pub mod components;
pub use platform::dev_env;
pub mod i18n;
pub mod menus;
mod model;
pub mod platform;
pub mod screens;
pub mod shell;
pub mod theme;

pub use app::App;
pub use i18n::translations;
use nsh_core::prelude::*;

/// The window title, and the name `nsh.json` carries. A scaffold test keeps
/// the two equal.
pub const APP_NAME: &str = "riff";

/// The application id: the taskbar's grouping key on Windows, the data
/// directory's name on Linux. `nsh.json` carries the same string; a scaffold
/// test keeps the two equal.
pub const APP_ID: &str = "io.github.strawberry-choco.riff";

/// The theme file, compiled in: riff's palette under shadcn's token names
/// over the nsh defaults, so `nsh_base` controls (menus, dialogs, toasts)
/// sit close to riff. Never the riff palette's store — that is the
/// `Signal<Palette>` in the bridge's `UiState`.
const THEME_JSON: &str = include_str!("../theme.json");

/// The design tokens the app renders with: `theme.json` over nsh's defaults.
///
/// A `theme.json` that does not parse is logged and falls back to nsh's
/// default tokens instead of panicking: the file is committed beside this
/// crate and a scaffold test parses it, so a failure here is a mistake in
/// the committed file, not runtime input.
///
/// `tokens_of(None)` cannot fail in nsh 0.11.1 (it returns the default
/// theme's tokens), so the `Err` arm here is defensive only.
#[must_use]
pub fn theme_tokens() -> Tokens {
    match nsh_base::tokens_of(Some(THEME_JSON)) {
        Ok(tokens) => tokens,
        Err(e) => {
            tracing::warn!("theme.json did not parse, using nsh defaults: {e}");
            // `tokens_of(None)` cannot fail in nsh 0.11.1; the fallback is
            // defensive only.
            nsh_base::tokens_of(None).unwrap_or_else(|_| Tokens::default())
        }
    }
}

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
}
