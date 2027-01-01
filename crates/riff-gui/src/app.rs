//! The root component. The bridge owns the backend runtime and the signals
//! (see `bridge`), and this mounts the N4 app shell over it: the
//! titlebar/sidebar/player-bar chrome reading the palette and view signals,
//! the transport intents dispatching through the model, and the window
//! geometry loop in `riff_gui_shell::layout`. The palette still comes out of the
//! bridge's `UiState` — the same one `Signal<Palette>` store ADR 0004's
//! amendment names.
//!
//! Every build mounts the shell at the root; debug builds also carry the
//! bridge readout (mod+alt+r, hidden by default) and the N2 fixture
//! (mod+alt+t, hidden by default) as mutually exclusive overlays, so the
//! shell's window-level keys never live beside theirs.

use nsh_core::element::{JsHost, JsIn, JsOwned, PropError, TsTypes};
use nsh_core::prelude::*;

use riff_gui_bridge::{UiModel, install, runtime::spawn_runtime};
use riff_gui_model::AppearanceMode;
use riff_gui_theme::Palette;

/// The props of the app root: the Application Store path the binary resolved
/// once.
///
/// The runtime spawn takes the path as a parameter, so the bridge never
/// reaches back into the app crate for the store-location rules. `None`
/// resolves them with the app's own rules — the registry's TSX entry and a
/// `Root::of::<App>()` caller that names no path keep working through
/// `Default`.
#[derive(Clone, PartialEq, nsh_core::element::Props)]
pub struct AppProps {
    /// The Application Store path the binary resolved, or `None` for the
    /// app's own store-location rules.
    pub store_path: Option<StorePath>,
}

/// The Application Store path as a root prop: a `PathBuf` the Rust mount
/// carries verbatim while a JS caller sees and sets a string. A plain
/// `PathBuf` cannot be a prop, and a `String` would lose the bytes of a
/// non-UTF-8 path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorePath(pub std::path::PathBuf);

impl JsValue for StorePath {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_string()
            .map(|path| Self(std::path::PathBuf::from(path)))
            .ok_or_else(|| value.expected("a string"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(
            host,
            host.new_string(&self.0.to_string_lossy())?,
        ))
    }
}

/// The app's root: the bridge model on the engine thread, and the shell
/// over it.
#[component]
pub fn App(props: AppProps) -> impl IntoElement {
    let store_path = props.store_path.clone();
    nsh_core::element::desktop::window()
        .id("main")
        .content(move || app_body().store_path(store_path.clone()))
}

#[component]
fn AppBody(props: AppProps) -> impl IntoElement {
    // The vendored IBM Plex Sans set registers before the first frame, from
    // bytes compiled in (see `riff_gui_theme::fonts` for why not the
    // `asset:/` path).
    riff_gui_theme::fonts::register_sans_fonts();

    // The compiled dictionaries, on the engine thread before the first text
    // renders. The registry setup already installs them on the runner `nsh
    // package` generates; this second, idempotent merge also covers a root
    // whose mount-time translations were empty, and keeps the app body
    // self-sufficient on every entry path
    // (see `riff_gui_model::i18n::install_translations`).
    riff_gui_model::i18n::install_translations();

    // The bridge: spawn the runtime over the Application Store, move it into
    // the engine-thread model, and start the pump (the one signal writer).
    // A store failure is fatal: `spawn_runtime` logs and exits non-zero.
    // The path is the binary's resolved one when it passed one, else the
    // app's own store-location rules.
    let store_path = match props.store_path.as_ref() {
        Some(path) => path.0.clone(),
        None => match crate::store_path() {
            Ok(path) => path,
            Err(e) => {
                tracing::error!("Fatal: cannot resolve the Application Store path: {e}");
                std::process::exit(1);
            }
        },
    };
    let (rt, lifecycle) = spawn_runtime(&store_path);
    let model = stored(UiModel::new(rt, Some(lifecycle)));
    install(model);

    // The signals, copied out once. Every binding below reads handles and
    // never re-borrows the model's store (P0 correction 20).
    let state = model.with(|m| m.signals());
    let palette: Signal<Palette> = state.palette;

    // The persisted Reduce Motion flag mirrors into the motion helper, so a
    // session that starts with the preference set never paints a transient
    // tween before the toggle is touched. The appearance itself is restored
    // by `UiModel::new` into the signals above.
    let reduce_motion = model.with(|m| {
        use riff_backend::app::MutexExt;
        m.rt.library.lock_or_recover().ui_flags.reduce_motion
    });
    riff_gui_theme::motion::set_reduce_motion(reduce_motion);

    // The window's own scheme follows the palette, not the desktop's. The
    // platform paints the caption buttons over the title bar (and the
    // window's background, its menus, its native controls) in the
    // appearance the app asks for; left unasked they follow the system, so
    // a light palette on a dark desktop drew light glyphs on the light bar
    // and a dark hover wash. System is the one choice that hands the window
    // back to the OS, which is also the scheme that choice resolved its
    // palette from.
    let mode = state.appearance;
    effect(move || {
        let appearance = match mode.get() {
            AppearanceMode::System => Appearance::System,
            AppearanceMode::Dark | AppearanceMode::DarkHighContrast => Appearance::Dark,
            AppearanceMode::Light | AppearanceMode::LightHighContrast => Appearance::Light,
        };
        set_color_scheme(appearance);
    });

    // The dev fixture's control surface (N2), plus the N3 readout's toggles.
    // Both are compiled out in release with their screens.
    #[cfg(debug_assertions)]
    let show_fixture = riff_gui_screens::dev_tokens::install_switcher(palette);
    #[cfg(debug_assertions)]
    let show_readout = riff_gui_screens::bridge_readout::install();
    #[cfg(debug_assertions)]
    riff_gui_screens::bridge_readout::install_transport_keys(model);
    // The readout and the shell are mutually exclusive subtrees, so their
    // window-level key bindings never live at once: the readout carries its
    // transport keys while it is up, the shell's map (space, mod+k, the
    // arrows) while it is.
    #[cfg(debug_assertions)]
    let content = when(show_readout, move || {
        riff_gui_screens::bridge_readout::readout(model, state)
    })
    .otherwise(move || {
        when(show_fixture, move || {
            riff_gui_screens::dev_tokens::fixture(palette)
        })
        .otherwise(move || riff_gui_shell::install(model, crate::composition::surfaces()))
    });
    #[cfg(not(debug_assertions))]
    let content = riff_gui_shell::install(model, crate::composition::surfaces());

    view()
        .flex_1()
        .flex_col()
        .bg(move || palette.get().background)
        .text_color(move || palette.get().ink)
        .child(content)
}
