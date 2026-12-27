//! The motion store: the tempos nsh's `.duration(ms)` reads and the two
//! arrivals riff authors, with every one of them collapsed to `0.0` (or
//! omitted) under Reduce Motion.
//!
//! The character is **the lamp comes up, never travels**. Riff's motion is
//! luminance first — a color settling onto the thing that just became live —
//! and the only position changes are short and anchored: the switch knob
//! crossing its track, and a floating surface — a toast or the queue panel —
//! rising a few points off the edge it belongs to. Nothing bounces, staggers,
//! or slides between screens.
//!
//! [`MotionWash`] writes the style-side tempos at the base element (never
//! inside a hover closure, so the change animates in **and** out). One
//! transition declaration per element: nsh's transition parts replace rather
//! than union them, so a control that both washes and moves takes the one
//! call that covers both. [`toast_entrance`] and [`queue_entrance`] are the
//! two authored arrivals; the card binds the returned motion when it is
//! `Some`.
//!
//! The framework's own animations read the OS ambient flag; riff's Reduce
//! Motion toggle is a persisted app flag, carried here through a single
//! atomic that the appearance page writes, so a tween is either its tempo or
//! instant and nothing needs signal plumbing through the builders.

use std::sync::atomic::{AtomicBool, Ordering};

use nsh_core::element::{Element, Interactive, Styled};
use nsh_core::prelude::{
    Keyframe, KeyframeTiming, Motion, MotionChannel, MotionSpec, Signal, motion, reduce_motion,
    transparent_black,
};

use crate::theme::{Palette, tokens};

/// riff's own Reduce Motion preference, read by every riff-authored tween.
/// Written by the appearance toggle and at startup (`crate::app`); the OS
/// ambient flag that the nsh platform hosts read is OR-ed in by
/// [`wants_reduced_motion`], so the app preference and the platform setting
/// resolve as one predicate.
static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

/// Record the persisted Reduce Motion preference. Called from the
/// appearance page's toggle and once at startup alongside the High
/// Contrast read; engine-thread writes, engine-thread reads.
pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, Ordering::Relaxed);
}

/// Whether a riff-authored tween should play: the app's preference or the
/// platform's. Also gates the authored entrances, which have no style
/// transition to collapse to zero.
pub(crate) fn wants_reduced_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed) || reduce_motion()
}

/// `ms`, or the reduced sentinel the user asked for. The one place a
/// riff-authored tempo resolves, so no call site repeats the flag test.
fn tempo(ms: f32) -> f32 {
    if wants_reduced_motion() {
        tokens::MOTION_REDUCED_MS
    } else {
        ms
    }
}

/// The store's one curve on a style transition.
fn ease_rest<S: Styled>(style: S) -> S {
    style.ease_bezier(
        tokens::MOTION_EASE[0],
        tokens::MOTION_EASE[1],
        tokens::MOTION_EASE[2],
        tokens::MOTION_EASE[3],
    )
}

/// The riff-authored style tempos. Every method writes one transition
/// declaration on the base element; nsh replaces rather than unions them,
/// so an element takes exactly one of these calls.
pub trait MotionWash: Styled {
    /// The pointer tempo: a hover wash, and the opacity reveal of a control
    /// that rests hidden until its row is hovered or focused, animate at
    /// [`tokens::MOTION_HOVER_MS`], or jump immediately when the user asked
    /// for less motion. Appended to the base element
    /// (`view()…hover(|s| s.bg(…)).hover_wash()`), never inside the hover
    /// closure — the transition must be present in both states or the wash
    /// snaps on the way out. The declaration covers the transform too, so a
    /// control that also moves while pressed (the play circle) takes this
    /// same call rather than stacking a second transition.
    #[must_use]
    fn hover_wash(self) -> Self {
        ease_rest(self.transition().duration(tempo(tokens::MOTION_HOVER_MS)))
    }

    /// The routine state tempo: a color settling between states, and the
    /// switch knob crossing its track, at [`tokens::MOTION_DEFAULT_MS`].
    #[must_use]
    fn transition_default(self) -> Self {
        ease_rest(self.transition().duration(tempo(tokens::MOTION_DEFAULT_MS)))
    }

    /// The selected-row paint rule: the base fill is `surface_3` while
    /// `selected()` holds and transparent otherwise, washed at the pointer
    /// tempo, with the hover refinement keeping `surface_3` while selected
    /// and falling back to `row_hover` otherwise. `selected` is cloned into
    /// the hover closure so a row that is selected while hovered keeps its
    /// selected fill.
    #[must_use]
    fn selected_row(
        self,
        palette: Signal<Palette>,
        selected: impl Fn() -> bool + Clone + 'static,
    ) -> Self
    where
        Self: Interactive,
    {
        let hover_selected = selected.clone();
        self.bg(move || {
            if selected() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash()
        .hover(move |s| {
            let selected = hover_selected.clone();
            s.bg(move || {
                if selected() {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        })
    }
}

impl<T: Styled> MotionWash for T {}

/// A resting-faded control that reveals while its row is hovered or the
/// keyboard focus reaches it, and while the control itself holds
/// focus-visible: the small remove target in a track row, an icon that reads
/// as part of the row until the pointer or the cursor asks for it. The
/// element sits in a group (the row's `.group()`).
///
/// Separate from [`MotionWash`] because only a control that takes interaction
/// has a focus-visible state of its own to reveal it; the wash stays on any
/// styled element.
pub trait RevealOnHover: Styled + Interactive {
    /// The rest-and-reveal opacity on this control, at the pointer tempo so
    /// the control fades in and out with its row's wash instead of popping.
    #[must_use]
    fn reveal_on_hover(self) -> Self {
        self.opacity(0.0)
            .group_hover(|s| s.opacity(1.0))
            .group_focus_visible(|s| s.opacity(1.0))
            .focus_visible(|s| s.opacity(1.0))
            .hover_wash()
    }
}

impl<T: Styled + Interactive> RevealOnHover for T {}

/// Binds an authored arrival to the surface it brings in, if the preference
/// allows one. One call replaces the `match` at every arrival site and keeps
/// the Reduce Motion guard in the store that returned the motion.
pub trait MotionArrival: Styled + Element {
    /// `self` with `arrival` bound, or `self` untouched when the preference
    /// removed it.
    #[must_use]
    fn arriving(self, arrival: Option<Motion>) -> Self {
        match arrival {
            Some(motion) => self.bind_motion(&motion),
            None => self,
        }
    }
}

impl<T: Styled + Element> MotionArrival for T {}

/// The toast card's arrival: a 120 ms fade plus a 6 px rise, or nothing at
/// all under Reduce Motion. Lives in the store because the token sweeps ban
/// `.opacity(` in view files; the card binds the returned motion when it is
/// `Some`.
#[must_use]
pub(crate) fn toast_entrance() -> Option<Motion> {
    if wants_reduced_motion() {
        return None;
    }
    Some(
        motion().entering(
            MotionSpec::new(
                KeyframeTiming::new(tokens::MOTION_ENTRANCE_MS).easing(tokens::MOTION_DECELERATE),
            )
            .track(
                MotionChannel::Opacity,
                [Keyframe::new(0.0), Keyframe::new(1.0)],
            )
            .track(
                MotionChannel::TranslateY,
                [Keyframe::new(tokens::MOTION_RISE), Keyframe::new(0.0)],
            ),
        ),
    )
}

/// The queue panel's arrival: a 200 ms fade plus the layer's
/// [`tokens::MOTION_RISE`] off the player bar, or nothing at all under Reduce
/// Motion. The panel is anchored to the bar's top edge, so the rise reads as
/// the card leaving the edge it belongs to rather than as a slide across the
/// stage.
#[must_use]
pub(crate) fn queue_entrance() -> Option<Motion> {
    if wants_reduced_motion() {
        return None;
    }
    Some(
        motion().entering(
            MotionSpec::new(
                KeyframeTiming::new(tokens::MOTION_LAYER_MS).easing(tokens::MOTION_DECELERATE),
            )
            .track(
                MotionChannel::Opacity,
                [Keyframe::new(0.0), Keyframe::new(1.0)],
            )
            .track(
                MotionChannel::TranslateY,
                [Keyframe::new(tokens::MOTION_RISE), Keyframe::new(0.0)],
            ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reduce Motion removes the arrivals outright: no rise, no fade. The
    /// guards return before `motion()` asks the engine for a tween, so this
    /// unit test can call them without a reactive runtime; the animated path
    /// is exercised by the UI suite.
    #[test]
    fn reduce_motion_removes_the_authored_entrances() {
        set_reduce_motion(true);
        assert!(toast_entrance().is_none());
        assert!(queue_entrance().is_none());
        set_reduce_motion(false);
    }
}
