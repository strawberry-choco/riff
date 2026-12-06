//! The Now Playing view: the egui `ui/now_playing.rs` behavior — a hero
//! cover, the full metadata set, a seek slider gated on a known duration,
//! and the Up Next list with the same select, double-press play and menu
//! verbs the queue panel has.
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
use crate::shell::Focus;
use crate::shell::player_bar::seek_slider;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The screen: close control, hero block, the queue under it. The inline Up
/// Next is the stage's queue segment here, so the block's rows are cursor
/// stops through the same mapping the floating panel uses.
pub fn screen(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    close_ref: ElementRef,
) -> impl IntoElement {
    request_cover(model, state);
    let queue_refs = crate::screens::queue::refs();
    crate::screens::queue::reveal(focus, queue_refs.clone());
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
                .child(crate::shell::tab_ring(
                    view()
                        .element_ref(&close_ref)
                        .on_layout(move |_: &Bounds<Points>| {
                            if state.now_playing_focus.get_untracked() != 0 {
                                state.now_playing_focus.set(0);
                                close_ref.focus();
                            }
                        })
                        .on_press(move || close(model, state))
                        .test_id("now-playing-close")
                        .label("Close Now Playing")
                        .p(px(tokens::SPACE_SM))
                        .rounded(px(tokens::RADIUS_FULL))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                            palette.get().ink_2
                        })),
                    palette,
                )),
        )
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .p(px(tokens::SPACE_LG))
                .gap(px(tokens::SPACE_LG))
                .child(dynamic(move || body(model, state)))
                .child(dynamic(move || up_next(model, state, focus, &queue_refs))),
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
    let album_line = album_line(&track);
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
            .number_of_lines(2u32)
            .tooltip(
                dynamic({
                    let track = Arc::clone(&track);
                    move || {
                        title_bubble(palette, track.metadata.display_title(&track.file_path))
                            .into_element()
                    }
                })
                .into_element(),
            )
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
        .children((!album_line.is_empty()).then(|| {
            text(album_line)
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink_3)
                .test_id("now-playing-album")
        }))
        .child(
            text(move || meta_line(&track))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("now-playing-meta"),
        )
        .child(seek_row(model, state))
        .into_element()
}

/// The unclamped title, shown while the pointer rests on the two-line hero
/// title or the keyboard focus lands there.
fn title_bubble(palette: Signal<crate::theme::Palette>, title: String) -> impl IntoElement {
    view()
        .max_w(px(tokens::TOOLTIP_MAX_W))
        .p(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface_2)
        .test_id("now-playing-title-tooltip")
        .child(
            text(title)
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
}

/// The `album · album artist` line, only the parts the tags carry.
fn album_line(track: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(album) = track
        .metadata
        .album
        .as_deref()
        .filter(|album| !album.is_empty())
    {
        parts.push(album.to_owned());
    }
    if let Some(album_artist) = track
        .metadata
        .album_artist
        .as_deref()
        .filter(|artist| !artist.is_empty())
    {
        parts.push(album_artist.to_owned());
    }
    parts.join(" \u{b7} ")
}

/// The `year · genre · track · duration` line, only the parts the tags carry.
fn meta_line(track: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(year) = track.metadata.year {
        parts.push(year.to_string());
    }
    if let Some(genre) = track.metadata.genre.clone() {
        parts.push(genre);
    }
    if let Some(number) = track.metadata.track_number {
        parts.push(format!("Track {number}"));
    }
    if let Some(duration) = track.duration {
        parts.push(crate::components::time::total(duration.as_secs_f32()));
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
                .role_readout()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            crate::shell::player_bar::slider_ring(
                palette,
                "now-playing-seek-ring",
                seek_slider(model, state, "now-playing-seek-slider").w_full(),
            )
            .flex_1(),
        )
        .child(
            text(move || {
                total_text.map_or_else(|| "--:--".to_owned(), crate::components::time::total)
            })
            .role_readout()
            .text_color(move || palette.get().ink_2),
        )
}

/// Up Next: the pinned current track and the upcoming window, through the
/// queue panel's one row builder ([`crate::screens::queue::up_next_row`]),
/// with the same live count and "N more" footer. The queue surfaces share
/// one anatomy so they cannot drift apart (F8's artist-line gap).
///
/// The block is the stage's centered column, capped at [`tokens::UP_NEXT_MAX_W`] the
/// way the egui stage capped it, so the queue reads under the hero rather
/// than stretching across the stage. With nothing playing and nothing
/// queued it renders nothing, so the hero's `Nothing playing` is the only
/// empty copy on the screen.
fn up_next(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    row_refs: &[ElementRef],
) -> AnyElement {
    let palette = state.palette;
    let snapshot = state.playback.get();
    if snapshot.current.is_none() && snapshot.up_next.is_empty() {
        return view().into_element();
    }
    let mut list = view()
        .w_full()
        .max_w(px(tokens::UP_NEXT_MAX_W))
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("now-playing-up-next");
    let pinned = snapshot.current.is_some();
    list = list.child(
        text(move || {
            let playing = state.playback.get().current.is_some();
            let total = state.playback.get().up_next_total;
            match (playing, total) {
                (true, 0) => "Up Next".to_owned(),
                (true, _) => format!("Up Next — {total} upcoming"),
                (false, _) => format!("Up Next — {total} queued"),
            }
        })
        .w_full()
        .text_center()
        .role_label()
        .text_color(move || palette.get().ink_3),
    );
    if let Some(current) = snapshot.current {
        list = list.child(crate::screens::queue::up_next_row(
            model,
            state,
            focus,
            row_refs[0],
            crate::screens::queue::ROW_KIND_CURRENT,
            current.metadata.display_title(&current.file_path),
            current.metadata.display_artist(),
        ));
    }
    list = list.children(snapshot.up_next.iter().enumerate().map(|(pos, track)| {
        let row = pos + usize::from(pinned);
        crate::screens::queue::up_next_row(
            model,
            state,
            focus,
            row_refs[row],
            pos,
            track.metadata.display_title(&track.file_path),
            track.metadata.display_artist(),
        )
    }));
    let total = snapshot.up_next_total;
    let window = snapshot.up_next.len();
    if total > window {
        list = list.child(
            text(format!("{n} more", n = total - window))
                .test_id("now-playing-up-next-more")
                .role_label()
                .text_center()
                .text_color(move || palette.get().ink_3)
                .py(px(tokens::SPACE_SM)),
        );
    }
    // The outer container is what centers the block's column under the hero.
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

/// Escape closes Now Playing back to the Library view. The dispatcher calls
/// this at the stage-overlay layer, after the query and the bands, so a
/// listener always gets the same way out.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if state.nav.get_untracked().view_mode != ViewMode::NowPlaying {
        return false;
    }
    close(model, state);
    true
}
