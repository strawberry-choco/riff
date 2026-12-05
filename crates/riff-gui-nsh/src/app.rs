//! The root component. The bridge owns the backend runtime and the signals
//! (see `bridge`), and this mounts the N4 app shell over it: the
//! titlebar/sidebar/player-bar chrome reading the palette and view signals,
//! the transport intents dispatching through the model, and the window
//! geometry loop in `shell::layout`. The palette still comes out of the
//! bridge's `UiState` — the same one `Signal<Palette>` store ADR 0004's
//! amendment names.
//!
//! Every build mounts the shell at the root; debug builds also carry the
//! bridge readout (mod+alt+r, hidden by default) and the N2 fixture
//! (mod+alt+t, hidden by default) as mutually exclusive overlays, so the
//! shell's window-level keys never live beside theirs.

use nsh_core::prelude::*;

use crate::bridge::{UiModel, install, runtime::spawn_runtime};
use crate::model::AppearanceMode;
use crate::theme::Palette;

/// The app's root: the bridge model on the engine thread, and the shell
/// over it.
#[component]
pub fn App() -> impl IntoElement {
    // The vendored Inter set registers before the first frame, from bytes
    // compiled in (see `theme::fonts` for why not the `asset:/` path).
    crate::theme::fonts::register_inter_fonts();

    // The bridge: spawn the runtime over the synthetic store, move it into
    // the engine-thread model, and start the pump (the one signal writer).
    // A store failure is fatal: `spawn_runtime` logs and exits non-zero.
    let (rt, lifecycle) = spawn_runtime();
    let model = stored(UiModel::new(rt, Some(lifecycle)));
    install(model);

    // The signals, copied out once. Every binding below reads handles and
    // never re-borrows the model's store (P0 correction 20).
    let state = model.with(|m| m.signals());
    let palette: Signal<Palette> = state.palette;

    // The persisted High Contrast flag opens the app on its variant; the
    // base family stays the session's Dark default (the store carries no
    // light/dark column, exactly as the egui store did not). The mode is what
    // resolves the palette, so the two cannot disagree.
    let high_contrast = model.with(|m| {
        use riff_backend::app::MutexExt;
        m.rt.library.lock_or_recover().ui_flags.high_contrast
    });
    if high_contrast {
        let mode = AppearanceMode::DarkHighContrast;
        palette.set(mode.palette());
        state.appearance.set(mode);
    }
    // The persisted Reduce Motion flag mirrors into the motion helper, so a
    // session that starts with the preference set never paints a transient
    // tween before the toggle is touched. Mirror after the high-contrast
    // read; the flag is independent of the palette write above.
    let reduce_motion = model.with(|m| {
        use riff_backend::app::MutexExt;
        m.rt.library.lock_or_recover().ui_flags.reduce_motion
    });
    crate::theme::motion::set_reduce_motion(reduce_motion);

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
            _ if palette.get().dark => Appearance::Dark,
            _ => Appearance::Light,
        };
        set_color_scheme(appearance);
    });

    // The dev fixture's control surface (N2), plus the N3 readout's toggles.
    // Both are compiled out in release with their screens.
    #[cfg(debug_assertions)]
    let show_fixture = crate::screens::dev_tokens::install_switcher(palette);
    #[cfg(debug_assertions)]
    let show_readout = crate::screens::bridge_readout::install();
    #[cfg(debug_assertions)]
    crate::screens::bridge_readout::install_transport_keys(model);
    // The readout and the shell are mutually exclusive subtrees, so their
    // window-level key bindings never live at once: the readout carries its
    // transport keys while it is up, the shell's map (space, mod+k, the
    // arrows) while it is.
    #[cfg(debug_assertions)]
    let content = when(show_readout, move || {
        crate::screens::bridge_readout::readout(model, state)
    })
    .otherwise(move || {
        when(show_fixture, move || {
            crate::screens::dev_tokens::fixture(palette)
        })
        .otherwise(move || crate::shell::install(model))
    });
    #[cfg(not(debug_assertions))]
    let content = crate::shell::install(model);

    view()
        .flex_1()
        .flex_col()
        .bg(move || palette.get().background)
        .text_color(move || palette.get().ink)
        .child(content)
}
