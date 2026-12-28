//! The `riff-nsh` binary: mounts the Rust UI set on the machine's native nsh
//! backend. A thin composition over the bridge — the app component spawns
//! the backend runtime over the Application Store resolved below.

// Stops a console window flashing on Windows release builds; debug builds
// keep the console so logs stay visible. This must be an INNER (crate-level)
// attribute with a leading `!`: `windows_subsystem` is a crate-level setting,
// so an outer attribute on `fn main` applies to the function instead, which
// newer rustc rejects with `unused_attributes`. The `cfg_attr` fires only in
// release, so the debug gates never see it — a green `cargo clippy` is not
// evidence the attribute is well-formed; only a release build is.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "tests assert by unwrap/expect/panic"
    )
)]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    // One logging install: `fmt::init()` already installs the `log` bridge
    // (tracing-subscriber's default `tracing-log` feature), so nsh's `log`
    // records reach the same subscriber. A second `LogTracer::init()` panics
    // at startup.
    tracing_subscriber::fmt::init();
    // Install the error handler after the subscriber so a failure can be
    // logged and actually reach stderr (the install itself does not need the
    // subscriber).
    if let Err(e) = color_eyre::install() {
        tracing::error!("Fatal: cannot install the color_eyre error handler: {e}");
        std::process::exit(1);
    }

    // Resolve the Application Store before anything opens it, and create its
    // directory: the app component spawns the runtime over exactly this
    // path, and a directory it cannot create is a fatal startup failure
    // (logged, non-zero exit) rather than a mid-mount surprise.
    let store = match riff_gui_nsh::store_path() {
        Ok(path) => path,
        Err(e) => {
            tracing::error!("Fatal: cannot resolve the Application Store path: {e}");
            std::process::exit(1);
        }
    };
    match store.parent().map(std::fs::create_dir_all) {
        Some(Ok(())) => {}
        Some(Err(e)) => {
            tracing::error!(
                "Fatal: cannot create the store directory {}: {e}",
                store.display()
            );
            std::process::exit(1);
        }
        None => {
            tracing::error!("Fatal: the store path has no parent: {}", store.display());
            std::process::exit(1);
        }
    }
    tracing::info!("Store path: {}", store.display());

    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<riff_gui_nsh::App>()
                .tokens(riff_gui_nsh_theme::theme_tokens())
                .translations(riff_gui_nsh::translations()),
        ),
        platform::AppOptions {
            title: riff_gui_nsh::APP_NAME.to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: riff_gui_nsh::APP_ID.to_owned(),
            // The egui frontend's opening size
            // (crates/riff-gui/src/ui/chrome.rs:102); N4 replaces it with
            // persisted geometry.
            size: (1200, 800),
            fps: std::env::var_os("NSH_FPS").is_some(),
            // A development build keeps the nsh engine's own data (storage,
            // downloaded images) beside the Application Store in `.tmp`, so a
            // debug run leaves no trace in the production locations. A release
            // build keeps the per-id default.
            data_dir: riff_gui_nsh::dev_env::dev_data_dir(),
            cache: match riff_gui_nsh::dev_env::dev_data_dir() {
                Some(dir) => {
                    nsh_engine::CacheOptions::at(nsh_engine::CacheLocation::Dir(dir.join("cache")))
                }
                None => nsh_engine::CacheOptions::default(),
            },
            // The packaged app's icon comes from `nsh package`; a source
            // `cargo run` has no executable resource or app bundle, so it
            // hands the platform the brand file itself (Linux has no runtime
            // icon option). The fonts and icons are compiled in (see
            // `riff_gui_nsh_theme::fonts` and `riff_gui_nsh_theme::icons`), so `asset_base` stays
            // unset.
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            icon: riff_gui_nsh::platform::window_icon(),
            // `login_item` is already false. `data_dir` and `cache` are set
            // above for a development build; a release build keeps the per-id
            // default.
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "Run this binary on macOS, Windows or Linux; use the TSX entry with nsh run for iOS and Android."
);
