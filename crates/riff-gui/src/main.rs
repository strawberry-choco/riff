//! The `riff` binary: mounts the Rust UI set on the machine's native nsh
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
fn main() -> std::process::ExitCode {
    // The console path runs before anything else: arguments mean one
    // one-shot command, and the CLI never initialises the UI toolkit. No
    // arguments means the GUI, exactly as it always did.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() > 1 {
        return std::process::ExitCode::from(run_cli(&args));
    }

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
    let store = match riff_gui::store_path() {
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

    // The Application Store path the binary resolved is handed to the app
    // root as a prop: the runtime spawn takes it as a parameter, so the
    // bridge never reaches back into this crate for the store-location rules.
    let store_for_app = store.clone();
    let exit = platform::run_app(
        platform::AppSource::Rust(
            platform::Root::new::<riff_gui::App>(move || riff_gui::AppProps {
                store_path: Some(riff_gui::StorePath(store_for_app.clone())),
            })
            .tokens(riff_gui_theme::theme_tokens())
            // This wiring serves the `cargo run` / own-executable path.
            // The runner `nsh package` generates never runs this file:
            // it builds its own root from `nsh.json`, and the compiled
            // dictionaries reach it through the registry setup and the
            // app body's install
            // (see `riff_gui_model::i18n::install_translations`).
            .translations(riff_gui_model::i18n::translations()),
        ),
        platform::AppOptions {
            title: riff_gui::APP_NAME.to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: riff_gui::APP_ID.to_owned(),
            // The egui frontend's opening size
            // (crates/riff-gui/src/ui/chrome.rs:102); N4 replaces it with
            // persisted geometry.
            size: (1200, 800),
            fps: std::env::var_os("NSH_FPS").is_some(),
            // A development build keeps the nsh engine's own data (storage,
            // downloaded images) beside the Application Store in `.tmp`, so a
            // debug run leaves no trace in the production locations. A release
            // build keeps the per-id default.
            data_dir: riff_gui::dev_env::dev_data_dir(),
            cache: match riff_gui::dev_env::dev_data_dir() {
                Some(dir) => {
                    nsh_engine::CacheOptions::at(nsh_engine::CacheLocation::Dir(dir.join("cache")))
                }
                None => nsh_engine::CacheOptions::default(),
            },
            // The packaged app's icon comes from `nsh package`; a source
            // `cargo run` has no executable resource or app bundle, so it
            // hands the platform the brand file itself (Linux has no runtime
            // icon option). The fonts and icons are compiled in (see
            // `riff_gui_theme::fonts` and `riff_gui_theme::icons`), so `asset_base` stays
            // unset.
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            icon: riff_gui::platform::window_icon(),
            // `login_item` is already false. `data_dir` and `cache` are set
            // above for a development build; a release build keeps the per-id
            // default.
            ..Default::default()
        },
    );
    // nsh-platform-linux returns glib's exit code; macOS and Windows
    // return std::process::ExitCode already.
    #[cfg(target_os = "linux")]
    let exit = std::process::ExitCode::from(exit);
    exit
}

/// Run the one-shot console command over `args` and answer with its exit
/// code.
///
/// The console path installs its own logging: the default level is `warn`,
/// and `RUST_LOG` overrides it. Logs go to stderr, so a script that pipes
/// stdout into a JSON parser never sees a log line.
///
/// On Windows a release build is a GUI-subsystem binary with no usable
/// standard handles, so the process attaches to the parent console first —
/// but only when neither stdout nor stderr already has one, which keeps a
/// redirected or piped run untouched.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn run_cli(args: &[std::ffi::OsString]) -> u8 {
    // The console attach comes before the first write, so the handle is in
    // place when the command prints.
    let _ = riff_backend::composition::attach_parent_console();

    // The CLI's own subscriber: `warn` by default, `RUST_LOG` overrides it,
    // and every record goes to stderr. The GUI path keeps its own
    // `fmt::init()`; the two never run in the same process.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    riff_cli::run(args.iter().cloned(), riff_gui::cli_store_path)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "Run this binary on macOS, Windows or Linux; use the TSX entry with nsh run for iOS and Android."
);
