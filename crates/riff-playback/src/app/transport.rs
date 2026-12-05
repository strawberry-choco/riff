//! The Transport port: the UI's intent-level playback interface.
//!
//! The UI never names [`PlaybackCommand`] variants or touches a raw channel;
//! it issues intents ([`Transport`]) and the [`ChannelTransport`] adapter
//! owns the mapping onto engine commands, seek clamping, and volume math.
//! Playback continuation stays with the `PlaybackCoordinator`, which keeps its
//! own raw channel (out of scope here).
//!
//! # Why the mutator methods take `&mut PlaybackSession`
//!
//! The port promises only what the adapter delivers. `seek` and `play_pause`
//! merely read the session (`&`); the mutators complete the user intent in
//! place — `set_volume` clamps and stores the slider value, `toggle_mute`
//! flips the flag, `toggle_shuffle`/`toggle_repeat` flip the queue state —
//! and send whatever the Audio Engine actually needs (a `SetVolume` carrying
//! the effective volume; nothing at all for shuffle/repeat, which the engine
//! reads off the shared session). Every UI call site hands the playback
//! session it already holds — never the library session — so no code path
//! ever holds both session locks at once.

use crate::app::state::PlaybackSession;
use crate::domain::PlaybackCommand;
use crossbeam_channel::Sender;
use riff_persistence::track::TrackId;

/// The UI's playback intents: what to play and how transport controls
/// behave, independent of how commands reach the Audio Engine.
pub trait Transport: Send {
    /// Start playback of `track`. If the queue is empty, the caller has
    /// already loaded the queue (via `Transport::load_queue` or similar).
    fn play(&self, track: TrackId);

    /// Start a **fresh random session** from the Library: the engine picks a
    /// Track, discards any parked queue, and starts the pick as a plain
    /// `Play`. An empty Library is a silent no-op. No default: a silent
    /// default in a test double would record an intent that never happened.
    fn play_random(&self);

    /// Pause playback.
    fn pause(&self);

    /// Resume playback from pause.
    fn resume(&self);

    /// Stop playback. The Playback Queue is left parked — the engine tears
    /// down the current stream and Track but does not clear the queued
    /// Tracks.
    fn stop(&self);

    /// Seek to `secs` within the current track (clamped to `[0, total]`).
    fn seek(&self, session: &PlaybackSession, secs: f32);

    /// Set the volume to `vol` (0.0–1.0): clamp it, store it on the
    /// session, and send the engine a `SetVolume` carrying the effective
    /// (mute-aware) level.
    fn set_volume(&self, session: &mut PlaybackSession, vol: f32);

    /// Toggle mute: flip the session flag and send the engine a `SetVolume`
    /// carrying the effective level, so muting zeroes and unmuting restores
    /// what the engine hears while the slider keeps its value.
    fn toggle_mute(&self, session: &mut PlaybackSession);

    /// Skip to the next track.
    fn next(&self);

    /// Skip to the previous track.
    fn previous(&self);

    /// Queue `track` to play next (after current).
    fn play_next(&self, track: TrackId);
    /// Add `track` to the end of the queue.
    fn add_to_queue(&self, track: TrackId);

    /// Drop every track after the current one; the current keeps playing.
    /// The surfaced scoped form of the old wholesale clear (F9).
    fn clear_upcoming(&self);

    /// Remove the `position`-th upcoming track (0 = the next to play).
    fn remove_upcoming(&self, position: usize);

    /// Move the `position`-th upcoming track (0 = the next to play) to play
    /// next, without duplicating it (F10).
    fn promote_upcoming(&self, position: usize);

    /// Append `tracks` to the end of the queue as one batch — what a whole
    /// collection's **Add to Queue** does. One `AddMany`, so the queue mutates
    /// once under one lock with one shuffle regeneration, instead of once per
    /// Track in a fan-out.
    ///
    /// It does NOT start playback, and that is the one thing separating it from
    /// [`Transport::play_many`]: playing a collection means playing its first
    /// Track, so `play_many` sends a `Play` ahead of its `AddMany`, while
    /// queueing a collection leaves the current Track alone and playing.
    fn add_many(&self, tracks: Vec<TrackId>);

    /// Play `first`, append `rest` behind it as one batch (folder/album
    /// enqueue pattern): one `Play` plus a single `AddMany`, so the queue
    /// mutates once under one lock with one shuffle regeneration.
    fn play_many(&self, first: TrackId, rest: Vec<TrackId>);

    /// Play a **whole-Album batch**: the listener chose to play an Album, so
    /// `ReplayGain` levels the Album's shared pair across it. The default
    /// falls back to [`Self::play_many`] — a plain batch play — so test
    /// doubles that record commands unchanged keep compiling; the production
    /// transport sends `PlayAlbum` + `AddMany`.
    fn play_album(&self, first: TrackId, rest: Vec<TrackId>) {
        self.play_many(first, rest);
    }

    /// Toggle shuffle mode on the session queue. No command is sent — the
    /// engine reads the shared session.
    fn toggle_shuffle(&self, session: &mut PlaybackSession);

    /// Toggle repeat mode on the session queue (None → All → One → None).
    /// No command is sent — the engine reads the shared session.
    fn toggle_repeat(&self, session: &mut PlaybackSession);

    /// Toggle play/pause.
    fn play_pause(&self, session: &PlaybackSession);
}

/// Production adapter: maps [`Transport`] intents onto `PlaybackCommand`
/// sends over the UI's command channel. All methods are infallible — a send
/// only fails when the engine channel is closed, which is logged and then
/// dropped (the former `let _ = send(..)` semantics).
///
/// `Clone` because a transport is only its channel's sender: a clone
/// dispatches onto the same command channel, which is how the tray holds its
/// own handle beside the UI's without a second channel.
#[derive(Clone)]
pub struct ChannelTransport {
    cmd_tx: Sender<PlaybackCommand>,
}

impl ChannelTransport {
    /// Create a new transport wrapping the given command channel. A dispatch
    /// is one send: nothing is observed, cloned, or recorded on the way to
    /// the Audio Engine.
    pub fn new(cmd_tx: Sender<PlaybackCommand>) -> Self {
        Self { cmd_tx }
    }

    fn send(&self, cmd: PlaybackCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

impl Transport for ChannelTransport {
    fn play(&self, track: TrackId) {
        self.send(PlaybackCommand::Play(track));
    }

    fn play_random(&self) {
        self.send(PlaybackCommand::PlayRandom);
    }

    fn pause(&self) {
        self.send(PlaybackCommand::Pause);
    }

    fn resume(&self) {
        self.send(PlaybackCommand::Resume);
    }

    fn stop(&self) {
        self.send(PlaybackCommand::Stop);
    }

    fn seek(&self, session: &PlaybackSession, secs: f32) {
        let clamped = clamp_seek(secs, session.current_position.total);
        self.send(PlaybackCommand::Seek(clamped));
    }

    fn set_volume(&self, session: &mut PlaybackSession, vol: f32) {
        session.current_volume = vol.clamp(0.0, 1.0);
        self.send(PlaybackCommand::SetVolume(session.effective_volume()));
    }

    fn toggle_mute(&self, session: &mut PlaybackSession) {
        session.muted = !session.muted;
        self.send(PlaybackCommand::SetVolume(session.effective_volume()));
    }

    fn next(&self) {
        self.send(PlaybackCommand::Next);
    }

    fn previous(&self) {
        self.send(PlaybackCommand::Previous);
    }

    fn play_next(&self, track: TrackId) {
        self.send(PlaybackCommand::PlayNext(track));
    }

    fn add_to_queue(&self, track: TrackId) {
        self.send(PlaybackCommand::AddToQueue(track));
    }

    fn clear_upcoming(&self) {
        self.send(PlaybackCommand::ClearUpcoming);
    }

    fn remove_upcoming(&self, position: usize) {
        self.send(PlaybackCommand::RemoveUpcoming(position));
    }

    fn promote_upcoming(&self, position: usize) {
        self.send(PlaybackCommand::PromoteUpcoming(position));
    }

    fn add_many(&self, tracks: Vec<TrackId>) {
        self.send(PlaybackCommand::AddMany(tracks));
    }

    fn play_many(&self, first: TrackId, rest: Vec<TrackId>) {
        self.send(PlaybackCommand::Play(first));
        self.send(PlaybackCommand::AddMany(rest));
    }

    fn play_album(&self, first: TrackId, rest: Vec<TrackId>) {
        self.send(PlaybackCommand::PlayAlbum(first));
        self.send(PlaybackCommand::AddMany(rest));
    }

    fn toggle_shuffle(&self, session: &mut PlaybackSession) {
        let was = session.queue.shuffle;
        session.queue.set_shuffle(!was);
    }

    fn toggle_repeat(&self, session: &mut PlaybackSession) {
        session.queue.toggle_repeat();
    }

    fn play_pause(&self, _session: &PlaybackSession) {
        self.send(PlaybackCommand::PlayPause);
    }
}

/// Clamp a seek request (in seconds) into `[0, total]` so a drag past the end
/// of a track seeks to the end rather than beyond it (REQ-UI-005). When the
/// total duration is unknown there is nothing to clamp against, so the seek
/// falls back to the start; non-finite inputs (NaN/infinity) do the same.
#[must_use]
pub fn clamp_seek(secs: f32, total: Option<std::time::Duration>) -> std::time::Duration {
    let total_secs = total.map_or(0.0, |d| d.as_secs_f32());
    // `f32::clamp` lets NaN through (`max`/`min` ignore it), so non-finite
    // requests are rejected before clamping — they fall back to the start.
    let clamped = if secs.is_finite() {
        secs.clamp(0.0, total_secs.max(0.0))
    } else {
        0.0
    };
    std::time::Duration::from_secs_f32(clamped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_seek_in_range() {
        assert_eq!(
            clamp_seek(30.0, Some(std::time::Duration::from_mins(1))),
            std::time::Duration::from_secs(30)
        );
    }

    #[test]
    fn clamp_seek_past_end() {
        assert_eq!(
            clamp_seek(100.0, Some(std::time::Duration::from_mins(1))),
            std::time::Duration::from_mins(1)
        );
    }

    #[test]
    fn clamp_seek_negative() {
        assert_eq!(
            clamp_seek(-10.0, Some(std::time::Duration::from_mins(1))),
            std::time::Duration::ZERO
        );
    }

    #[test]
    fn clamp_seek_unknown_total() {
        assert_eq!(clamp_seek(30.0, None), std::time::Duration::ZERO);
    }

    #[test]
    fn clamp_seek_nan() {
        assert_eq!(
            clamp_seek(f32::NAN, Some(std::time::Duration::from_mins(1))),
            std::time::Duration::ZERO
        );
    }

    // --- Adapter behavior over a real command channel -----------------------

    use riff_persistence::track::TrackId;

    fn id(s: &str) -> TrackId {
        TrackId(s.to_string())
    }

    /// A transport wired to an inspectable command receiver.
    fn transport() -> (
        ChannelTransport,
        crossbeam_channel::Receiver<PlaybackCommand>,
    ) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (ChannelTransport::new(tx), rx)
    }

    #[test]
    fn set_volume_sets_the_field_clamps_and_sends_the_effective_volume() {
        let (t, rx) = transport();
        let mut session = crate::app::state::PlaybackSession {
            muted: true,
            ..crate::app::state::PlaybackSession::default()
        };

        t.set_volume(&mut session, 2.0);
        assert!(
            (session.current_volume - 1.0).abs() < f32::EPSILON,
            "the volume clamps to 1.0"
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::SetVolume(0.0)),
            "a muted app sends the muted (zero) effective volume"
        );

        session.muted = false;
        t.set_volume(&mut session, 0.7);
        assert!((session.current_volume - 0.7).abs() < f32::EPSILON);
        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::SetVolume(0.7)),
            "the engine hears the new effective volume"
        );
    }

    #[test]
    fn toggle_mute_flips_the_flag_and_sends_the_effective_volume() {
        let (t, rx) = transport();
        let mut session = crate::app::state::PlaybackSession {
            current_volume: 0.7,
            ..crate::app::state::PlaybackSession::default()
        };

        t.toggle_mute(&mut session);
        assert!(session.muted);
        assert!(
            (session.current_volume - 0.7).abs() < f32::EPSILON,
            "muting keeps the slider value"
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::SetVolume(0.0)),
            "muting zeroes what the engine hears"
        );
        assert!(
            rx.try_recv().is_err(),
            "one toggle sends exactly one command"
        );

        t.toggle_mute(&mut session);
        assert!(!session.muted);
        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::SetVolume(0.7)),
            "unmuting restores the slider's volume"
        );
    }

    #[test]
    fn toggle_shuffle_flips_the_session_and_sends_nothing() {
        let (t, rx) = transport();
        let mut session = crate::app::state::PlaybackSession::default();

        t.toggle_shuffle(&mut session);
        assert!(session.queue.shuffle, "shuffle flips on");
        assert!(
            rx.try_recv().is_err(),
            "the engine reads the shared session — no command exists to send"
        );

        t.toggle_shuffle(&mut session);
        assert!(!session.queue.shuffle, "shuffle flips back off");
    }

    #[test]
    fn toggle_repeat_flips_the_session_and_sends_nothing() {
        let (t, rx) = transport();
        let mut session = crate::app::state::PlaybackSession::default();

        t.toggle_repeat(&mut session);
        assert_eq!(session.queue.repeat, crate::domain::RepeatMode::All);
        assert!(
            rx.try_recv().is_err(),
            "the engine reads the shared session — no command exists to send"
        );

        t.toggle_repeat(&mut session);
        assert_eq!(session.queue.repeat, crate::domain::RepeatMode::One);
    }

    #[test]
    fn play_many_sends_exactly_play_then_add_many() {
        let (t, rx) = transport();

        t.play_many(id("a"), vec![id("b"), id("c")]);

        assert_eq!(rx.try_recv().ok(), Some(PlaybackCommand::Play(id("a"))));
        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::AddMany(vec![id("b"), id("c")])),
            "the batch mutates the queue once under one lock"
        );
        assert!(rx.try_recv().is_err(), "no per-track AddToQueue fan-out");
    }

    #[test]
    fn play_random_sends_exactly_one_play_random() {
        let (t, rx) = transport();

        t.play_random();

        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::PlayRandom),
            "the intent is the command — the pick happens engine-side"
        );
        assert!(rx.try_recv().is_err(), "one intent, one send");
    }

    /// The one thing that separates `add_many` from `play_many`: queueing a
    /// batch must not START anything. A whole collection enqueued as one batch
    /// mutates the queue once under one lock with one shuffle regeneration,
    /// exactly as `play_many` does — but no `Play` goes out, so the current
    /// Track keeps playing straight through it.
    #[test]
    fn add_many_sends_exactly_one_add_many_and_never_a_play() {
        let (t, rx) = transport();

        t.add_many(vec![id("a"), id("b"), id("c")]);

        assert_eq!(
            rx.try_recv().ok(),
            Some(PlaybackCommand::AddMany(vec![id("a"), id("b"), id("c"),])),
            "the whole batch arrives in the order it was given, as one command"
        );
        assert!(
            rx.try_recv().is_err(),
            "queueing a batch sends nothing else — and in particular no Play, which \
             is the one thing that must not happen here: the current Track plays on"
        );
    }
}
