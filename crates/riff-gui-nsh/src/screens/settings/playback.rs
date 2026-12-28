//! The Playback page: the `ReplayGain` switch and its Track/Album mode.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::ReplayGainMode;
use riff_backend::domain::messages::SettingsKey;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use riff_gui_nsh_theme::tokens;

use super::{Choice, choice_row, section, toggle_row};

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let enabled = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.playback.lock_or_recover().replaygain_enabled)
    };
    let mode = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.playback.lock_or_recover().replaygain_mode)
    };
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-playback")
        .child(section(
            state,
            "settings-playback-replaygain",
            SettingsKey::PlaybackReplayGain,
            [
                toggle_row(
                    state,
                    "settings-replaygain",
                    SettingsKey::PlaybackReplayGain,
                    SettingsKey::PlaybackReplayGainDetail,
                    enabled,
                    move |on| {
                        model.with(|m| {
                            m.rt.playback.lock_or_recover().replaygain_enabled = on;
                        });
                    },
                )
                .into_element(),
                choice_row(
                    state,
                    "settings-replaygain-mode",
                    SettingsKey::PlaybackMode,
                    [
                        Choice::new(
                            "track",
                            SettingsKey::PlaybackModeTrack,
                            mode() == ReplayGainMode::Track,
                            move || {
                                model.with(|m| {
                                    m.rt.playback.lock_or_recover().replaygain_mode =
                                        ReplayGainMode::Track;
                                });
                            },
                        ),
                        Choice::new(
                            "album",
                            SettingsKey::PlaybackModeAlbum,
                            mode() == ReplayGainMode::Album,
                            move || {
                                model.with(|m| {
                                    m.rt.playback.lock_or_recover().replaygain_mode =
                                        ReplayGainMode::Album;
                                });
                            },
                        ),
                    ],
                )
                .into_element(),
            ],
        ))
        .into_element()
}
