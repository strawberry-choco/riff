//! The system tray: riff's icon, its playback controls and the two window
//! commands. nsh's `set_tray` provides the tray, so close-to-hide has its
//! affordance back. The window is hidden, and the tray's Show brings it back.
//!
//! The menu is installed once and its handlers hold the model; Play/Pause
//! dispatches through the UI transport, so the tray is a second door to the
//! same engine.

use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{MenuItem, set_tray, tray};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::messages::MenusKey;

use crate::platform::window_state;
use riff_gui_bridge::UiModel;
use riff_gui_model::i18n::tr;
use riff_gui_theme::brand::MARK_SVG;

/// Install the tray. Off desktops `set_tray` is a no-op.
pub fn install(model: Stored<UiModel>) {
    let show = window_state::show;
    let play_pause = move || {
        model.with(|m| {
            let session = m.rt.playback.lock_or_recover();
            m.rt.ui_transport.play_pause(&session);
        });
    };
    let next = move || {
        model.with(|m| m.rt.ui_transport.next());
    };
    let previous = move || {
        model.with(|m| m.rt.ui_transport.previous());
    };
    let quit = move || window_state::quit(model);
    let items = vec![
        MenuItem::new(tr(MenusKey::TrayShow)).on_select(show),
        MenuItem::separator(),
        MenuItem::new(tr(MenusKey::TrayPlayPause)).on_select(play_pause),
        MenuItem::new(tr(MenusKey::TrayNext)).on_select(next),
        MenuItem::new(tr(MenusKey::TrayPrevious)).on_select(previous),
        MenuItem::separator(),
        MenuItem::new(tr(MenusKey::TrayQuit)).on_select(quit),
    ];
    // The mark is inline SVG, the same source the titlebar draws. The
    // `asset:/` PNG needs an asset base that a dev `cargo run` does not
    // have, and it failed there; the data URI never depends on the layout.
    let mut tray = tray().tooltip("riff").menu(items);
    tray = tray.icon(ImageSrc::svg_markup(MARK_SVG));
    set_tray(tray.on_click(|_| window_state::show()));
}
