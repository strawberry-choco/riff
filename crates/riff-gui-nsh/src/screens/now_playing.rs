//! The Now Playing view: the egui `ui/now_playing.rs` behavior — a hero
//! cover, the full metadata set, a seek slider gated on a known duration,
//! and the Up Next list with the same promote gesture the queue panel has.
//! Close returns to the Library view, the egui action's one exit.
//!
//! Reduce motion has nothing to settle here: the screen's only motion is the
//! playing indicator inside listings, which is a static glyph. The flag is
//! still read so a device with it on paints no hover transitions the
//! framework would otherwise run.

use nsh_core::prelude::*;
use riff_backend::app::state::ViewMode;
use riff_backend::domain::Track;
use std::sync::Arc;

use crate::bridge::UiModel;
use crate::bridge::covers::COVER_HERO;
use crate::bridge::state::UiState;
use crate::components::cover;
use crate::components::empty_state;
use crate::shell::player_bar::seek_slider;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// How many Up Next rows the screen lists.
const UP_NEXT_ROWS: usize = 50;

/// The screen: close control, hero block, the queue under it.
pub fn screen(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    request_cover(model, state);
    let palette = state.palette;
    view()
        .flex_1()
        .flex_col()
        .test_id("now-playing")
        .bg(move || palette.get().surface_row)
        .child(
            view()
                .flex_row()
                .items_center()
                .px(px(tokens::SPACE_LG))
                .py(px(tokens::SPACE_MD))
                .test_id("now-playing-header")
                .child(
                    text("NOW PLAYING")
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(
                    view()
                        .on_press(move || close(model, state))
                        .test_id("now-playing-close")
                        .label("Close Now Playing")
                        .p(px(tokens::SPACE_SM))
                        .rounded(px(tokens::RADIUS_FULL))
                        .hover_wash().hover(|s| s.bg(move || palette.get().row_hover))
                        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                            palette.get().ink_2
                        })),
                ),
        )
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .p(px(tokens::SPACE_LG))
                .gap(px(tokens::SPACE_LG))
                .child(dynamic(move || body(model, state)))
                .child(dynamic(move || up_next(model, state))),
        )
}

/// Ask the Cover Service for the current track's hero box, the pixels the
/// cover above the fold paints. An effect, not a render binding, for the same
/// reason the player bar's ask is one: the request mutates the decision
/// half's sets. It re-runs when the playing track changes and when the covers
/// revision moves, because an eviction can drop the hero the screen shows.
fn request_cover(model: Stored<UiModel>, state: UiState) {
    effect(move || {
        let _ = state.covers.get();
        let Some(track) = state.playback.get().current else {
            return;
        };
        model.with(|m| {
            m.covers.want_track(
                m.rt.covers.as_ref(),
                track.id.clone(),
                track.file_path.clone(),
                COVER_HERO,
            );
        });
    });
}

/// The current track's block, or the empty state.
fn body(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(track) = state.playback.get().current else {
        return view()
            .items_center()
            .justify_center()
            .py(px(tokens::SPACE_LG))
            .child(empty_state::state(palette, "Nothing playing", || {
                "Play a track to see it here.".to_owned()
            }))
            .into_element();
    };
    let cover_id = track.id.0.clone();
    view()
        .flex_col()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .test_id("now-playing-track")
        .child(
            view()
                .w(px(tokens::HERO_COVER))
                .h(px(tokens::HERO_COVER))
                .rounded(px(tokens::RADIUS_XL))
                .test_id("now-playing-cover")
                .child(cover::tile(
                    model,
                    state,
                    move || cover_id.clone(),
                    crate::bridge::covers::COVER_HERO,
                )),
        )
        .child(
            text({
                let track = Arc::clone(&track);
                move || track.metadata.display_title(&track.file_path)
            })
            .role_display()
            .truncate()
            .test_id("now-playing-title"),
        )
        .child(
            text({
                let track = Arc::clone(&track);
                move || track.metadata.display_artist()
            })
            .role_body()
            .text_color(move || palette.get().ink_2)
            .test_id("now-playing-artist"),
        )
        .child(
            text(move || meta_line(&track))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("now-playing-meta"),
        )
        .child(seek_row(model, state))
        .into_element()
}

/// The `year · genre · duration` line, only the parts the tags carry.
fn meta_line(track: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(year) = track.metadata.year {
        parts.push(year.to_string());
    }
    if let Some(genre) = track.metadata.genre.clone() {
        parts.push(genre);
    }
    if let Some(duration) = track.duration {
        parts.push(crate::components::time::clock(duration.as_secs_f32()));
    }
    parts.join(" \u{b7} ")
}

/// Elapsed, the slider, total — the player bar's seek row at hero scale.
fn seek_row(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let total_text = state.playback.get().duration_secs;
    view()
        .w(px(tokens::NOW_PLAYING_SEEK_W))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .test_id("now-playing-seek")
        .child(
            text(move || crate::components::time::clock(state.playback.get().position_secs))
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(seek_slider(model, state, "now-playing-seek-slider").flex_1())
        .child(
            text(move || total_text.map_or_else(|| "--:--".to_owned(), crate::components::time::clock))
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
}

/// Up Next: the queue's window, each row promoting on click. The identity, the
/// action and the empty copy are the queue panel's own rules
/// ([`crate::screens::queue`]); this surface contributes only its row anatomy.
///
/// The block is the stage's centered column, capped at [`tokens::UP_NEXT_MAX_W`] the
/// way the egui stage capped it, so the queue reads under the hero rather
/// than stretching across the stage.
fn up_next(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let queue = state.playback.get().up_next;
    let mut list = view()
        .w_full()
        .max_w(px(tokens::UP_NEXT_MAX_W))
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("now-playing-up-next");
    list = list.child(
        text("Up Next")
            .w_full()
            .text_center()
            .role_label()
            .text_color(move || palette.get().ink_3),
    );
    if queue.is_empty() {
        list = list.child(crate::screens::queue::empty_copy(palette));
    } else {
        let current = crate::screens::queue::current_id(state);
        list = list.children(queue.iter().take(UP_NEXT_ROWS).map(|track| {
            let id = track.id.clone();
            let is_current = current.as_deref() == Some(id.0.as_str());
            let title = track.metadata.display_title(&track.file_path);
            let press_id = id.clone();
            view()
                .h(px(tokens::ROW_H))
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .test_id("now-playing-up-next-row")
                .label(title.clone())
                .bg(move || {
                    if is_current {
                        palette.get().surface_3
                    } else {
                        transparent_black()
                    }
                })
                .hover_wash().hover(|s| s.bg(move || palette.get().row_hover))
                .on_press(move || crate::menus::track::play_next(model, press_id.clone()))
                .child(
                    text(move || title.clone())
                        .flex_1()
                        .truncate()
                        .role_body()
                        .text_color(move || {
                            if is_current {
                                palette.get().brand_primary
                            } else {
                                palette.get().ink
                            }
                        }),
                )
                .into_element()
        }));
    }
    view()
        .w_full()
        .flex_col()
        .items_center()
        .child(list)
        .into_element()
}

/// Close: back to the Library view, the session field and the nav mirror
/// written together.
pub fn close(model: Stored<UiModel>, state: UiState) {
    crate::bridge::runtime::set_view_mode(model, state, ViewMode::Library);
}

/// Open: the Now Playing mode, mirrored to the nav signal.
pub fn open(model: Stored<UiModel>, state: UiState) {
    crate::bridge::runtime::set_view_mode(model, state, ViewMode::NowPlaying);
}
