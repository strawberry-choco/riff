//! The player bar: the egui `ui/playerbar.rs` surface rebuilt on the nsh
//! tree — a 56 px cover with the title and artist-album lines at the left,
//! the seek row over the centered transport in the middle column, and the
//! queue and view toggles at the right, all on the 88 px strip's 64 px
//! inner band. Every control reflects the `PlaybackView` signal and
//! dispatches through `rt.ui_transport`; seek and volume ride the nsh
//! slider under the riff store's own track, rail and thumb geometry, and
//! seek is interactive only while the track's duration is known
//! (`--:--` and a disabled bar otherwise, as the egui seek row was).

use std::sync::Arc;

use nsh_base::{SliderValue, slider};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{RepeatMode, ViewMode};
use riff_backend::domain::Track;
use riff_backend::domain::messages::ShellKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::cover::{self, Placeholder};
use riff_gui_components::track_row::text_tooltip;
use riff_gui_model::COVER_THUMB;
use riff_gui_model::i18n::tr;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::palette::BRAND_GRADIENT;
use riff_gui_theme::type_roles::TypeRole;
use riff_gui_theme::{Palette, tokens};

use super::actions::PrimaryIntent;
use riff_gui_theme::ring::tab_ring;

use super::{ChromeSlot, Surfaces, actions, ring};

/// The bar: the now-playing zone, the center column and the right cluster,
/// separated by the store's 20 px zone gap.
pub fn bar(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    request_cover(model, state);
    let palette = state.palette;
    view()
        .h(px(tokens::PLAYERBAR_H))
        .flex_col()
        .test_id("player-bar")
        .bg(move || palette.get().surface)
        .border_t(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .px(px(tokens::PLAYERBAR_INSET_X))
        .py(px(tokens::PLAYERBAR_INSET_Y))
        .child(
            view()
                .flex_1()
                .flex_row()
                .items_center()
                .gap(px(tokens::PLAYERBAR_CENTER_GAP))
                .child(info(model, state, focus, search, surfaces))
                .child(center(model, state, focus, search, surfaces))
                .child(controls(model, state, focus, search, surfaces)),
        )
}

/// Ask the Cover Service for the current track's thumbnail, the box the bar
/// paints. An effect, not a render binding: the request mutates the
/// decision half's sets, and a handler context is where mutation belongs.
/// It re-runs when the playing track changes and when the covers revision
/// moves, because an eviction can drop the thumbnail the bar is showing.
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
                COVER_THUMB,
            );
        });
    });
}

/// A pointer press on the now-playing/expand control: it opens (or closes)
/// the view without moving the keyboard focus, so any pending keyboard-open
/// request is cleared first — the close control must not steal focus on a
/// pointer open.
fn pointer_now_playing(
    model: Stored<UiModel>,
    state: UiState,
    slot: ChromeSlot,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) {
    state.now_playing_focus.set(0);
    actions::chrome(model, state, slot, search, surfaces);
}

/// The left zone: the cover, the two text lines, and the press that opens or
/// closes the enlarged Now Playing view — the egui bar's zone button. The
/// zone shrinks below its preferred width before the protected center
/// column does, and the title elides in the space that is left.
fn info(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    let palette = state.palette;
    let zone = view()
        .on_press(move || pointer_now_playing(model, state, ChromeSlot::Info, search, surfaces))
        .test_id("player-now-playing")
        .label(move || now_playing_label(state.playback.get().current))
        .tooltip(
            dynamic(move || {
                text_tooltip(
                    palette,
                    "player-now-playing-tooltip",
                    now_playing_label(state.playback.get().current),
                )
                .into_element()
            })
            .into_element(),
        )
        .w(px(tokens::PLAYERBAR_NOW_PLAYING_W))
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .flex_row()
        .items_center()
        .gap(px(tokens::PLAYERBAR_COVER_GAP))
        .child(
            view()
                .w(px(tokens::PLAYERBAR_COVER))
                .h(px(tokens::PLAYERBAR_COVER))
                .flex_shrink_0()
                .rounded(px(tokens::RADIUS_MD))
                .border(px(tokens::BORDER_HAIRLINE))
                .border_color(move || palette.get().border)
                .overflow_hidden()
                .test_id("player-cover")
                .child(cover::tile_with(
                    state.palette,
                    move || {
                        state
                            .playback
                            .get()
                            .current
                            .map_or_else(String::new, |track| track.id.0.clone())
                    },
                    COVER_THUMB,
                    riff_gui_bridge::covers::cover_lookup(model, state.covers),
                    Placeholder::Gradient {
                        radius: tokens::RADIUS_MD,
                    },
                    cover::Sizing::Fill,
                )),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .gap(px(tokens::PLAYERBAR_LINE_GAP))
                .child(
                    text(move || title_line(state.playback.get().current))
                        .role_body()
                        .truncate()
                        .text_color(move || {
                            if state.playback.get().current.is_some() {
                                palette.get().ink
                            } else {
                                palette.get().ink_2
                            }
                        })
                        .test_id("track-title"),
                )
                .child(
                    text(move || meta_line(state.playback.get().current))
                        .role_label()
                        .truncate()
                        .text_color(move || {
                            if state.playback.get().current.is_some() {
                                palette.get().ink_2
                            } else {
                                palette.get().ink_3
                            }
                        })
                        .test_id("track-meta"),
                ),
        );
    tab_ring(ring(zone, ChromeSlot::Info, focus, palette), palette)
}

/// The zone's title line: the playing track's display title, or the egui
/// bar's idle copy.
fn title_line(current: Option<Arc<Track>>) -> String {
    current.map_or_else(
        || tr(ShellKey::PlayerNothingPlaying),
        |track| {
            riff_gui_model::render_text_or_key(
                track.metadata.display_title_or_key(&track.file_path),
            )
        },
    )
}

/// The zone's meta line: `"Artist - Album"` while a track plays, the idle
/// hint otherwise.
fn meta_line(current: Option<Arc<Track>>) -> String {
    let Some(track) = current else {
        return tr(ShellKey::PlayerIdleHint);
    };
    let artist = track.metadata.artist.clone().unwrap_or_default();
    let album = track.metadata.album.clone().unwrap_or_default();
    match (artist.is_empty(), album.is_empty()) {
        (true, true) => String::new(),
        (false, true) => artist,
        (true, false) => album,
        (false, false) => format!("{artist} - {album}"),
    }
}

/// The zone's accessible name and tooltip: the full un-elided
/// `"Title — Meta"`, or the idle copy.
fn now_playing_label(current: Option<Arc<Track>>) -> String {
    let Some(track) = current else {
        return tr(ShellKey::PlayerNothingPlaying);
    };
    let title =
        riff_gui_model::render_text_or_key(track.metadata.display_title_or_key(&track.file_path));
    let meta = meta_line(Some(Arc::clone(&track)));
    if meta.is_empty() {
        title
    } else {
        format!("{title} \u{2014} {meta}")
    }
}

/// The center column: the seek row across the top 32 px, the transport row
/// along the bottom 40 px, both laid over the column so the rail's center
/// sits 16 px down and the transport's 44 px down, the egui bar's bands.
fn center(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    view()
        .flex_1()
        .flex_shrink_0()
        .min_w(px(tokens::PLAYERBAR_CENTER_MIN_W))
        .h_full()
        .relative()
        .child(seek_row(model, state))
        .child(transport(model, state, focus, search, surfaces))
}

/// The seek row: elapsed and total in the monospace readout font, with the
/// rail between them. The 44 px label columns reserve the room the egui row
/// did, so the rail's ends stay put while the digits count.
fn seek_row(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(px(0.0))
        .h(px(tokens::PLAYERBAR_SEEK_ROW_H))
        .flex_row()
        .items_center()
        .child(
            text(move || riff_gui_components::time::clock(state.playback.get().position_secs))
                .w(px(tokens::SEEK_TIME_LABEL_W))
                .role_readout()
                .text_color(move || palette.get().ink_2)
                .test_id("elapsed"),
        )
        .child(
            slider_ring(
                palette,
                "seek-ring",
                seek_slider(model, state, "seek").w_full(),
            )
            .flex_1(),
        )
        .child(
            text(move || {
                state
                    .playback
                    .get()
                    .duration_secs
                    .map_or_else(|| "--:--".to_owned(), riff_gui_components::time::total)
            })
            .w(px(tokens::SEEK_TIME_LABEL_W))
            .role_readout()
            .text_right()
            .text_color(move || palette.get().ink_2)
            .test_id("total"),
        )
}

/// The seek control's behaviour, stated once for every surface that shows
/// it: interactive only while a duration is known, and every movement it
/// reports written through the Transport. The callers own the row and the
/// test id; the rule lives here.
// The slider's f64 steps to the transport's f32 seconds: the step already
// quantized the value, nothing to lose.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn seek_slider(
    model: Stored<UiModel>,
    state: UiState,
    id: &'static str,
) -> nsh_base::SliderElement {
    let palette = state.palette;
    let slider = slider()
        .test_id(id)
        .accessibility_label(tr(ShellKey::ActionSeek))
        .value(move || {
            let view = state.playback.get();
            view.duration_secs
                .map(|total| SliderValue::Single(f64::from(view.position_secs.min(total))))
        })
        .min(0.0)
        .max(move || f64::from(state.playback.get().duration_secs.unwrap_or(1.0)))
        .step(0.1)
        .disabled(move || state.playback.get().duration_secs.is_none())
        .on_change(move |value: &SliderValue| {
            let target = value.start() as f32;
            model.with(|m| {
                let session = m.rt.playback.lock_or_recover();
                m.rt.ui_transport.seek(&session, target);
            });
        });
    seek_parts(slider, palette)
}

/// The seek surface's slider anatomy: the 4 px rail in `surface_3`, the
/// brand fill, and a 12 px grab thumb that appears while the pointer is on
/// the bar and stays out of the way otherwise. The nsh slider's parts take
/// their Tailwind classes from props, so a Rust caller sets the geometry
/// here; the store owns the numbers.
#[must_use]
pub fn seek_parts(
    slider: nsh_base::SliderElement,
    palette: Signal<Palette>,
) -> nsh_base::SliderElement {
    slider
        .track_class("w-full justify-center")
        .track_style(|s| s.h(px(tokens::PLAYERBAR_SEEK_ROW_H)))
        .indicator_class("w-full")
        .indicator_style(|s| {
            s.h(px(tokens::SEEK_TRACK_H))
                .rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().surface_3)
        })
        .range_class("h-full")
        .range_style(|s| {
            s.rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().brand_ink)
        })
        .thumb_class("opacity-0 group-hover:opacity-100 group-active:opacity-100")
        .thumb_style(|s| {
            s.w(px(tokens::SEEK_THUMB))
                .h(px(tokens::SEEK_THUMB))
                .rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().ink)
        })
}

/// A slider's native-focus ring. A `SliderElement` is a component whose
/// thumb, not its root, takes the Tab focus, so the ring lives on a wrapper
/// that styles itself with `focus_within`: the hairline is reserved at rest
/// (transparent) and only its colour changes while the thumb is focused.
/// The arrows nudge the value through nsh-base's own slider bindings.
pub(crate) fn slider_ring(
    palette: Signal<Palette>,
    test_id: &'static str,
    slider: impl IntoElement + 'static,
) -> nsh_core::element::View {
    view()
        .test_id(test_id)
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .rounded(px(tokens::RADIUS_SM))
        .focus_within(move |s| s.border_color(move || palette.get().focus_ring))
        .child(slider)
}

/// The transport cluster: previous, the state-driven primary, next, and the
/// advanced-only stop, centered on the column's bottom band.
fn transport(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .h(px(tokens::PLAYERBAR_PLAY_BTN))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(tokens::PLAYERBAR_TRANSPORT_GAP))
        .child(ghost(
            palette,
            focus,
            || Icon::SkipBack,
            ChromeSlot::Previous,
            "transport-previous",
            || ShellKey::ActionPreviousTrack,
            || false,
            move || actions::chrome(model, state, ChromeSlot::Previous, search, surfaces),
        ))
        .child(primary(model, state, focus, search, surfaces))
        .child(ghost(
            palette,
            focus,
            || Icon::SkipForward,
            ChromeSlot::Next,
            "transport-next",
            || ShellKey::ActionNextTrack,
            || false,
            move || actions::chrome(model, state, ChromeSlot::Next, search, surfaces),
        ))
        .child(dynamic(move || {
            if state.settings.get().flags.advanced_mode {
                ghost(
                    palette,
                    focus,
                    || Icon::Square,
                    ChromeSlot::Stop,
                    "transport-stop",
                    || ShellKey::ActionStop,
                    || false,
                    move || actions::chrome(model, state, ChromeSlot::Stop, search, surfaces),
                )
                .into_element()
            } else {
                view().into_element()
            }
        }))
}

/// The primary button: pause while playing, play while paused or parked,
/// and shuffle play only when the session holds no queue. The glyph and the
/// accessible label map the shared [`PrimaryIntent`] the press dispatches,
/// so the face cannot promise a command its press would not send.
fn primary(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    let palette = state.palette;
    let face = move || match actions::primary_intent(&state.playback.get()) {
        PrimaryIntent::Pause => (Icon::Pause, ShellKey::ActionPause),
        PrimaryIntent::Resume | PrimaryIntent::Play(_) => (Icon::Play, ShellKey::ActionPlay),
        PrimaryIntent::PlayRandom => (Icon::Shuffle, ShellKey::ActionShufflePlay),
    };
    let on_press = move || actions::chrome(model, state, ChromeSlot::Play, search, surfaces);
    let [from, to] = BRAND_GRADIENT;
    let element = view()
        .on_press(on_press)
        .test_id("transport-play")
        .label(move || tr(face().1))
        .w(px(tokens::PLAYERBAR_PLAY_BTN))
        .h(px(tokens::PLAYERBAR_PLAY_BTN))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_FULL))
        .border(px(tokens::PLAYERBAR_HOVER_RING))
        .border_color(transparent_black())
        .bg_linear_to_b()
        .gradient_from(from)
        .gradient_to(to)
        .hover_wash()
        .hover(|s| s.border_color(move || palette.get().border))
        .active(|s| {
            s.bg_gradient_none()
                .bg(move || palette.get().surface_3)
                .scale(tokens::PLAY_PRESS_SCALE)
        })
        .child(dynamic(move || {
            icon(face().0, tokens::ICON_PRIMARY, move || {
                palette.get().on_brand
            })
        }));
    tab_ring(
        ring(element, ChromeSlot::Play, focus, palette)
            .rounded(px(tokens::RADIUS_FULL))
            .border(px(tokens::PLAYERBAR_HOVER_RING)),
        palette,
    )
}

/// The right cluster: shuffle, repeat, the queue panel toggle, mute, the
/// volume slider and the expand toggle at the bar's right edge, in the egui
/// bar's order. Each control reads the playback
/// signal; the toggles carry the brand tint while their mode is engaged.
fn controls(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_shrink_0()
        .h_full()
        .flex_row()
        .items_center()
        .child(trailing(
            ghost(
                palette,
                focus,
                || Icon::Shuffle,
                ChromeSlot::Shuffle,
                "shuffle",
                || ShellKey::ActionToggleShuffle,
                move || state.playback.get().shuffle,
                move || actions::chrome(model, state, ChromeSlot::Shuffle, search, surfaces),
            ),
            tokens::SPACE_SM,
        ))
        .child(trailing(
            ghost(
                palette,
                focus,
                move || {
                    if state.playback.get().repeat == RepeatMode::One {
                        Icon::RepeatOne
                    } else {
                        Icon::Repeat
                    }
                },
                ChromeSlot::Repeat,
                "repeat",
                || ShellKey::ActionCycleRepeat,
                move || state.playback.get().repeat != RepeatMode::None,
                move || actions::chrome(model, state, ChromeSlot::Repeat, search, surfaces),
            ),
            tokens::SPACE_SM,
        ))
        .child(trailing(
            queue_toggle(model, state, palette, focus, search, surfaces),
            tokens::PLAYERBAR_CLUSTER_GAP,
        ))
        .child(trailing(
            ghost(
                palette,
                focus,
                move || {
                    if state.playback.get().muted {
                        Icon::VolumeMuted
                    } else {
                        Icon::VolumeHigh
                    }
                },
                ChromeSlot::Mute,
                "volume-mute",
                || ShellKey::ActionMute,
                move || state.playback.get().muted,
                move || actions::chrome(model, state, ChromeSlot::Mute, search, surfaces),
            ),
            tokens::SPACE_MD,
        ))
        .child(trailing(
            slider_ring(palette, "volume-ring", volume(model, state)),
            tokens::PLAYERBAR_CLUSTER_EDGE_GAP,
        ))
        .child(expand_toggle(model, state, focus, search, surfaces))
}

/// One cluster item carrying the gap that follows it, so the cluster reads
/// left to right at the egui bar's own spacing without a uniform flex gap.
fn trailing<E: IntoElement>(element: E, gap: f32) -> impl IntoElement {
    view().mr(px(gap)).child(element)
}

/// The Up Next toggle, while it has a panel to open. Now Playing draws the
/// queue inline, and the shell suppresses the floating panel there, so the
/// toggle would light up with nothing behind it; the cluster drops it on
/// that screen instead.
fn queue_toggle(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    when(
        move || state.nav.get().view_mode != ViewMode::NowPlaying,
        move || {
            ghost(
                palette,
                focus,
                || Icon::ListMusic,
                ChromeSlot::Queue,
                "queue-toggle",
                || ShellKey::ActionOpenQueue,
                move || state.queue_open.get(),
                move || actions::chrome(model, state, ChromeSlot::Queue, search, surfaces),
            )
            .into_element()
        },
    )
    .otherwise(|| view().into_element())
}

/// The volume slider: `0..=1`, reading the session's `current_volume` —
/// which keeps its value while muted, so unmuting restores the level (the
/// egui bar's contract). The thumb is permanent and 10 px, the marker that
/// says this bar always has a position; the seek bar's appears on hover
/// instead.
// Same step-quantized f64-to-f32 handoff as the seek slider above.
#[allow(clippy::cast_possible_truncation)]
fn volume(model: Stored<UiModel>, state: UiState) -> nsh_base::SliderElement {
    let palette = state.palette;
    let slider = slider()
        .test_id("volume")
        .accessibility_label(tr(ShellKey::ActionVolume))
        .value(move || Some(SliderValue::Single(f64::from(state.playback.get().volume))))
        .min(0.0)
        .max(1.0)
        .step(0.01)
        .w(px(tokens::PLAYERBAR_VOLUME_W))
        .on_change(move |value: &SliderValue| {
            let level = value.start() as f32;
            model.with(|m| {
                m.rt.ui_transport
                    .set_volume(&mut m.rt.playback.lock_or_recover(), level);
            });
        });
    volume_parts(slider, palette)
}

/// The volume surface's anatomy: the same 4 px rail and brand fill as the
/// seek row, with the standing 10 px ink thumb and a 32 px hit band.
#[must_use]
pub fn volume_parts(
    slider: nsh_base::SliderElement,
    palette: Signal<Palette>,
) -> nsh_base::SliderElement {
    slider
        .track_class("w-full justify-center")
        .track_style(|s| s.h(px(tokens::PLAYERBAR_GHOST_BTN)))
        .indicator_class("w-full")
        .indicator_style(|s| {
            s.h(px(tokens::SEEK_TRACK_H))
                .rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().surface_3)
        })
        .range_class("h-full")
        .range_style(|s| {
            s.rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().brand_ink)
        })
        .thumb_style(|s| {
            s.w(px(tokens::PLAYERBAR_VOLUME_THUMB))
                .h(px(tokens::PLAYERBAR_VOLUME_THUMB))
                .rounded(px(tokens::RADIUS_FULL))
                .bg(move || palette.get().ink)
        })
}

/// The expand toggle at the bar's right corner: the corner-bracket glyph
/// flips to the collapse variant while the enlarged view is up, and the
/// tint engages with it.
fn expand_toggle(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) -> impl IntoElement {
    let palette = state.palette;
    let open = move || state.nav.get().view_mode == ViewMode::NowPlaying;
    ghost(
        palette,
        focus,
        move || {
            if open() { Icon::Collapse } else { Icon::Expand }
        },
        ChromeSlot::Expand,
        "now-playing-toggle",
        move || {
            if open() {
                ShellKey::ActionExitExpanded
            } else {
                ShellKey::ActionExpand
            }
        },
        open,
        move || pointer_now_playing(model, state, ChromeSlot::Expand, search, surfaces),
    )
}

/// A circular ghost control: a 32 px disc, invisible until hovered (then a
/// `surface_2` wash, `surface_3` while pressed), carrying a 16 px glyph in
/// `ink_2` that warms to `ink` under the pointer. An active mode tints the
/// glyph brand in every state, the egui toggles' precedence.
#[allow(clippy::too_many_arguments)]
fn ghost(
    palette: Signal<Palette>,
    focus: super::Focus,
    glyph: impl Fn() -> Icon + Copy + 'static,
    slot: ChromeSlot,
    id: &'static str,
    label: impl Fn() -> ShellKey + Clone + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let rest = move || {
        if active() {
            palette.get().brand_ink
        } else {
            palette.get().ink_2
        }
    };
    let hot = move || {
        if active() {
            palette.get().brand_ink
        } else {
            palette.get().ink
        }
    };
    let element = view()
        .group()
        .on_press(on_press)
        .test_id(id)
        .label(move || tr(label()))
        .w(px(tokens::PLAYERBAR_GHOST_BTN))
        .h(px(tokens::PLAYERBAR_GHOST_BTN))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().surface_2))
        .active(|s| s.bg(move || palette.get().surface_3))
        .child(dynamic(move || {
            icon(glyph(), tokens::ICON_INLINE, rest).group_hover(move |s| s.text_color(hot))
        }));
    tab_ring(
        ring(element, slot, focus, palette).rounded(px(tokens::RADIUS_FULL)),
        palette,
    )
}
