use std::time::Duration;

/// Playback state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Playing,
    Paused,
}

/// Repeat mode for the queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepeatMode {
    #[default]
    None,
    All,
    One,
}

/// Playback position information.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaybackPosition {
    pub current: Duration,
    pub total: Option<Duration>,
}

/// Commands sent to the playback engine.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackCommand {
    Play(riff_persistence::track::TrackId),
    /// Start `Track` as part of a **whole-Album play**: the listener chose to
    /// play an Album, so `ReplayGain` levels the Album's shared pair (falling
    /// back per Track where the Album value is absent). Auto-advance inside
    /// such a queue re-sends this, so the provenance rides to every member;
    /// a plain `Play` is a single-Track choice and levels the Track's own.
    PlayAlbum(riff_persistence::track::TrackId),
    /// A user-pressed start of a **fresh random session**: the engine picks a
    /// Track from the Library, discards any parked queue, and re-dispatches
    /// the pick as a plain `Play`, so the start is indistinguishable from a
    /// selection play — the same Queue Fill, `ReplayGain` leveling, and
    /// TrackChanged/StateChanged announcements ride along.
    ///
    /// Caveat: the discard and the re-dispatch are two steps on the same FIFO
    /// channel, so a user `Stop` sent in the window between the clear and the
    /// re-dispatched `Play` being polled does not cancel the start.
    PlayRandom,
    Pause,
    Resume,
    Stop,
    Seek(Duration),
    SetVolume(f32),
    Next,
    Previous,
    PlayNext(riff_persistence::track::TrackId),
    AddToQueue(riff_persistence::track::TrackId),
    /// Append a batch of tracks in one command, so the queue mutates once
    /// under one lock (a collection's enqueue costs one lock round-trip and one
    /// shuffle regeneration, not one per Track).
    ///
    /// It stands alone as often as it accompanies a `Play`: `play_many` sends
    /// the two together because playing a collection starts its first Track,
    /// while `add_many` sends only this, because queueing a collection leaves
    /// the current Track playing.
    AddMany(Vec<riff_persistence::track::TrackId>),
    /// Drop every track after the current one; the current keeps playing.
    /// Pure session mutation — no idle auto-play, no stream change. With no
    /// current track the whole queue clears (everything is upcoming).
    ClearUpcoming,
    /// Remove the `position`-th upcoming track (0 = the next to play). The
    /// current entry is not in the upcoming window, so it can never be
    /// removed as a pending entry.
    RemoveUpcoming(usize),
    /// Move the `position`-th upcoming track (0 = the next to play) to play
    /// next, without duplicating it (unlike an id-addressed `PlayNext`).
    PromoteUpcoming(usize),
    PlayPause,
}

/// Updates sent from the playback engine to the UI.
#[derive(Debug, Clone)]
pub enum PlaybackUpdate {
    StateChanged(PlaybackState),
    PositionChanged(PlaybackPosition),
    TrackChanged(riff_persistence::track::TrackId),
    TrackEnded,
    /// A playback failure as its keyed sentence plus the opaque detail.
    Error(riff_persistence::messages::DetailMessage),
}

/// Nanoseconds per second, as `u128` so intermediate products of
/// duration-to-sample conversions cannot overflow.
const NANOS_PER_SEC: u128 = 1_000_000_000;
/// Same constant as `u64` for use in contexts that do not need the wide type.
const NANOS_PER_SEC_U64: u64 = 1_000_000_000;

/// Convert a frame count to a [`Duration`] at the given sample rate using
/// exact integer arithmetic. Degenerate (zero) rates clamp to 1 Hz rather
/// than dividing by zero.
///
/// Playback-owned conversion math: the decoder adapter imports it from here
/// (not from application-layer policy), and it moves with the playback slice
/// when the backend splits into crates.
#[must_use]
pub fn duration_from_frames(frames: u64, rate: u32) -> Duration {
    let rate = u64::from(rate.max(1));
    let secs = frames / rate;
    let nanos = (frames % rate).saturating_mul(NANOS_PER_SEC_U64) / rate;
    // nanos < 1e9 always holds (nanos < NANOS_PER_SEC_U64), so this cannot fail.
    Duration::new(secs, u32::try_from(nanos).unwrap_or(0))
}

/// Convert a [`Duration`] to a frame count at the given sample rate using
/// exact integer arithmetic. Saturates instead of overflowing for durations
/// beyond ~584 billion years; degenerate (zero) rates clamp to 1 Hz.
///
/// Playback-owned conversion math: see [`duration_from_frames`].
#[must_use]
pub fn frames_from_duration(position: Duration, rate: u32) -> u64 {
    let rate = u128::from(u64::from(rate.max(1)));
    let total_nanos =
        u128::from(position.as_secs()) * NANOS_PER_SEC + u128::from(position.subsec_nanos());
    let frames = total_nanos * rate / NANOS_PER_SEC;
    u64::try_from(frames).unwrap_or(u64::MAX)
}
