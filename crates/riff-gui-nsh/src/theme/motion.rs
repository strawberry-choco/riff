//! The motion tokens, applied: the durations nsh's `.duration(ms)` reads,
//! collapsed to `0.0` under Reduce Motion.
//!
//! One trait covers the only riff-authored tween there is — a color
//! transition around a hover wash — as a one-call append right where
//! Tailwind would write `transition-colors duration-100`: the declaration
//! sits on the base element, so the wash animates in **and** out. The
//! framework's own animations read the OS ambient flag; riff's Reduce
//! Motion toggle is a persisted app flag, carried here through a single
//! atomic that the appearance page writes, so a hover is either 100 ms or
//! instant and nothing needs signal plumbing through the builders.

use std::sync::atomic::{AtomicBool, Ordering};

use nsh_core::element::{Interactive, Styled};
use nsh_core::prelude::{
    Keyframe, KeyframeTiming, Motion, MotionChannel, MotionSpec, motion, reduce_motion,
};

use crate::theme::tokens;

/// riff's own Reduce Motion preference, read by every wash. Written by the
/// appearance toggle and at startup (`crate::app`); the OS ambient flag is
/// OR-ed in when a host wires it (desktop hosts leave it false today).
static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

/// Record the persisted Reduce Motion preference. Called from the
/// appearance page's toggle and once at startup alongside the High
/// Contrast read; engine-thread writes, engine-thread reads.
pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, Ordering::Relaxed);
}

/// Whether a riff-authored tween should play: the app's preference or the
/// platform's. Also gates the toast entrance, which has no style transition
/// to collapse to zero.
pub(crate) fn wants_reduced_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed) || reduce_motion()
}

/// The hover-wash transition: colors animate at [`tokens::MOTION_HOVER_MS`],
/// or jump immediately when the user asked for less motion. Appended to the
/// base element (`view()…hover(|s| s.bg(…)).hover_wash()`), never inside the
/// hover closure — the transition must be present in both states or the
/// wash snaps on the way out.
pub trait MotionWash: Styled {
    /// The wash transition on this element.
    #[must_use]
    fn hover_wash(self) -> Self {
        self.transition_colors()
            .duration(if wants_reduced_motion() {
                tokens::MOTION_REDUCED_MS
            } else {
                tokens::MOTION_HOVER_MS
            })
    }

    /// A default-tempo color transition, for surfaces that animate on
    /// something other than hover (a state change the engine transitions).
    #[must_use]
    fn transition_default(self) -> Self {
        self.transition_colors()
            .duration(if wants_reduced_motion() {
                tokens::MOTION_REDUCED_MS
            } else {
                tokens::MOTION_DEFAULT_MS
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
    /// The rest-and-reveal opacity on this control.
    #[must_use]
    fn reveal_on_hover(self) -> Self {
        self.opacity(0.0)
            .group_hover(|s| s.opacity(1.0))
            .group_focus_visible(|s| s.opacity(1.0))
            .focus_visible(|s| s.opacity(1.0))
    }
}

impl<T: Styled + Interactive> RevealOnHover for T {}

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
            MotionSpec::new(KeyframeTiming::new(tokens::MOTION_ENTRANCE_MS))
                .track(
                    MotionChannel::Opacity,
                    [Keyframe::new(0.0), Keyframe::new(1.0)],
                )
                .track(
                    MotionChannel::TranslateY,
                    [Keyframe::new(tokens::TOAST_RISE), Keyframe::new(0.0)],
                ),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reduce Motion removes the arrival outright: no rise, no fade. The
    /// guard returns before `motion()` asks the engine for a tween.
    #[test]
    fn reduce_motion_removes_the_toast_entrance() {
        set_reduce_motion(true);
        assert!(toast_entrance().is_none());
        set_reduce_motion(false);
    }
}
