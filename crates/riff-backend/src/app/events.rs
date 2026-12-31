//! The Backend Events inbox: the app layer's observable surface toward the
//! frontend.
//!
//! The frontend holds exactly one shared `Arc<Mutex<BackendEvents>>`. Two
//! inputs land on the inbox — the Application Store's `StoreChanged` stream
//! (subscribed at spawn) and the coordinator's playback-error notices, stamped
//! with source and severity on drain.
//!
//! # Invariants
//!
//! - Every variant here has a reader outside this module. A dispatched
//!   [`crate::domain::PlaybackCommand`] is not one of them: the Transport
//!   forwards straight to the Audio Engine, and the commands themselves are
//!   read from the session, not from this inbox.
//! - The inbox holds no session handles; both sessions stay backend-side.
//! - Draining never loses a store change: Library and Fidelity generations
//!   each coalesce to the latest, and a generation held back by the coalesce
//!   window stays pending until a later drain once the window elapses. The
//!   change stream carries Library and Fidelity generations only — the
//!   playlist generation's readers are the session projections, which read
//!   the counter itself.

use crossbeam_channel::Receiver;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use riff_persistence::messages::{DetailMessage, Message};

use crate::app::store::StoreChanged;

// ---------------------------------------------------------------------------
// Event types (one enum the frontend drains)
// ---------------------------------------------------------------------------

/// Typed notices carry severity and source so the frontend can route them to
/// persistent slots instead of a single catch-all status string (issue 07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeSeverity {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeSource {
    Playback,
    Scan,
    TagEdit,
    Library,
    Settings,
    System,
    ReplayGain,
    Fingerprint,
}

/// One typed notice from the backend.
///
/// Every variant carries the severity and source it routes by, plus the key
/// and facts the frontend needs to render the sentence in the active locale.
/// No variant carries a preformatted sentence.
#[derive(Debug, Clone, PartialEq)]
pub enum NoticePayload {
    /// A playback failure: the keyed sentence plus its opaque detail.
    PlaybackError {
        severity: NoticeSeverity,
        source: NoticeSource,
        message: DetailMessage,
    },
    /// A notice that names its own key and arguments; the frontend resolves
    /// the sentence.
    Keyed {
        severity: NoticeSeverity,
        source: NoticeSource,
        message: Message,
    },
}

impl NoticePayload {
    /// The severity the frontend routes this notice by.
    #[must_use]
    pub fn severity(&self) -> NoticeSeverity {
        match self {
            Self::PlaybackError { severity, .. } | Self::Keyed { severity, .. } => *severity,
        }
    }

    /// The source the frontend titles this notice by.
    #[must_use]
    pub fn source(&self) -> NoticeSource {
        match self {
            Self::PlaybackError { source, .. } | Self::Keyed { source, .. } => *source,
        }
    }
}

/// A typed change event the backend pushes to the frontend through the
/// events inbox.
///
/// This is the surface the inbox actually fills. Library Scan progress and
/// Tag Edit outcomes are not events here: they reach the frontend through the
/// separate polls the frontend drives, and folding those into this inbox is a
/// recorded follow-up of its own, not something this module does.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    /// A notice stamped with source and severity on drain.
    TypedNotice(NoticePayload),
    /// Library generation moved (coalesced to about four emissions/sec).
    LibraryChanged { generation: u64 },
    /// Fidelity generation moved (coalesced to about four emissions/sec).
    FidelityChanged { generation: u64 },
}

/// One generation stream's coalescing state: the latest generation seen,
/// the newest one awaiting emission, and when the last event was emitted.
#[derive(Default)]
struct GenerationCoalescer {
    latest: u64,
    pending: Option<u64>,
    last_emitted_at: Option<Instant>,
}

impl GenerationCoalescer {
    /// Record a generation the store reported; older or duplicate
    /// generations are ignored, and the newest one is retained pending.
    fn observe(&mut self, generation: u64) {
        if generation > self.latest {
            self.latest = generation;
            self.pending = Some(generation);
        }
    }

    /// Emit the retained generation once the window since the last emission
    /// has elapsed. A generation held back by the window stays pending for a
    /// later drain instead of being forgotten.
    fn drain(&mut self, now: Instant, window: Duration) -> Option<u64> {
        let pending = self.pending?;
        let ready = self
            .last_emitted_at
            .is_none_or(|last| now.duration_since(last) >= window);
        if !ready {
            return None;
        }
        self.pending = None;
        self.last_emitted_at = Some(now);
        Some(pending)
    }
}

// ---------------------------------------------------------------------------
// BackendEvents
// ---------------------------------------------------------------------------

/// The event inbox the frontend drains.
pub struct BackendEvents {
    // --- Event inbox the frontend drains -------------------------------
    events: VecDeque<BackendEvent>,

    // --- Event backbone (issue 04) ---------------------------------------
    backend_changes: Receiver<StoreChanged>,
    library_changes: GenerationCoalescer,
    fidelity_changes: GenerationCoalescer,

    // --- Playback notices (issue 01 seam fix) ----------------------------
    /// Keyed playback notices from the Playback Coordinator. The coordinator
    /// sends [`DetailMessage`]s (it owns no event types), and `BackendEvents`
    /// stamps each one with playback source and error severity as a
    /// [`BackendEvent::TypedNotice`].
    playback_notices: Receiver<DetailMessage>,
}

impl Default for BackendEvents {
    fn default() -> Self {
        Self {
            events: VecDeque::new(),
            backend_changes: crossbeam_channel::unbounded().1,
            library_changes: GenerationCoalescer::default(),
            fidelity_changes: GenerationCoalescer::default(),
            playback_notices: crossbeam_channel::unbounded().1,
        }
    }
}

impl BackendEvents {
    /// Coalesce window for [`BackendEvent::LibraryChanged`] and
    /// [`BackendEvent::FidelityChanged`]: ~4 emissions/sec.
    pub const COALESCE_WINDOW: Duration = Duration::from_millis(250);

    // --- Event inbox -----------------------------------------------------

    pub fn events(&mut self) -> Vec<BackendEvent> {
        self.events_at(Instant::now())
    }

    /// Drain the inbox as of `now`. Split out so the coalescing window is
    /// testable without sleeping on the wall clock.
    fn events_at(&mut self, now: Instant) -> Vec<BackendEvent> {
        let mut out: Vec<BackendEvent> = self.events.drain(..).collect();
        while let Ok(change) = self.backend_changes.try_recv() {
            match change {
                StoreChanged::Library(generation) => {
                    self.library_changes.observe(generation);
                }
                StoreChanged::Fidelity(generation) => {
                    self.fidelity_changes.observe(generation);
                }
            }
        }
        if let Some(generation) = self.library_changes.drain(now, Self::COALESCE_WINDOW) {
            out.push(BackendEvent::LibraryChanged { generation });
        }
        if let Some(generation) = self.fidelity_changes.drain(now, Self::COALESCE_WINDOW) {
            out.push(BackendEvent::FidelityChanged { generation });
        }
        // Drain playback-error notices into typed notices (issue 01 seam fix).
        while let Ok(message) = self.playback_notices.try_recv() {
            out.push(BackendEvent::TypedNotice(NoticePayload::PlaybackError {
                severity: NoticeSeverity::Error,
                source: NoticeSource::Playback,
                message,
            }));
        }
        out
    }

    pub fn subscribe_to_backend_changes(&mut self, rx: Receiver<StoreChanged>) {
        self.backend_changes = rx;
    }

    /// Subscribe the coordinator's playback-error notice channel. Each
    /// drained message becomes a [`BackendEvent::TypedNotice`] with
    /// [`NoticeSource::Playback`] and [`NoticeSeverity::Error`].
    pub fn subscribe_playback_notices(&mut self, rx: Receiver<DetailMessage>) {
        self.playback_notices = rx;
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod issue04_store_events {
    use crate::app::store::StoreGeneration;

    #[test]
    fn store_generation_value_moves_on_bump() {
        let generation = StoreGeneration::new();
        assert_eq!(generation.current(), 0);
        let g = generation.bump();
        assert_eq!(g, 1);
        assert_eq!(generation.current(), 1);
    }

    #[test]
    fn store_generation_handles_are_independent() {
        let lib_gen = StoreGeneration::new();
        let playlist_gen = StoreGeneration::new();
        lib_gen.bump();
        lib_gen.bump();
        playlist_gen.bump();
        assert_eq!(lib_gen.current(), 2);
        assert_eq!(playlist_gen.current(), 1);
    }
}

#[cfg(test)]
mod issue04_events {
    use crossbeam_channel::unbounded;

    use super::{BackendEvent, BackendEvents, StoreChanged};

    #[test]
    fn library_change_events_are_coalesced() {
        let (tx, rx) = unbounded::<StoreChanged>();
        let mut f = BackendEvents::default();
        f.subscribe_to_backend_changes(rx);
        for i in 1..=100 {
            let _ = tx.send(StoreChanged::Library(i));
        }
        let evs = f.events();
        let library_events: Vec<_> = evs
            .iter()
            .filter(|e| matches!(e, BackendEvent::LibraryChanged { .. }))
            .collect();
        assert!(library_events.len() <= 1);
        let first = library_events.first().copied();
        assert_eq!(
            first,
            Some(&BackendEvent::LibraryChanged { generation: 100 })
        );
    }
}
#[cfg(test)]
mod issue05_fidelity_events {
    use std::time::{Duration, Instant};

    use crossbeam_channel::unbounded;

    use super::{BackendEvent, BackendEvents, StoreChanged};

    #[test]
    fn rapid_fidelity_generations_coalesce_to_the_newest() {
        let (tx, rx) = unbounded::<StoreChanged>();
        let mut f = BackendEvents::default();
        f.subscribe_to_backend_changes(rx);
        let start = Instant::now();

        for generation in 1..=100 {
            let _ = tx.send(StoreChanged::Fidelity(generation));
        }
        let events = f.events_at(start);
        let fidelity: Vec<_> = events
            .iter()
            .filter(|event| matches!(event, BackendEvent::FidelityChanged { .. }))
            .collect();
        assert_eq!(
            fidelity,
            vec![&BackendEvent::FidelityChanged { generation: 100 }],
            "one event carries the newest generation in the window"
        );

        let _ = tx.send(StoreChanged::Fidelity(101));
        let _ = tx.send(StoreChanged::Fidelity(102));
        let held = f.events_at(start + Duration::from_millis(100));
        assert!(
            !held
                .iter()
                .any(|event| matches!(event, BackendEvent::FidelityChanged { .. })),
            "a generation inside the coalesce window is held back"
        );
        let released = f.events_at(start + BackendEvents::COALESCE_WINDOW);
        assert_eq!(
            released,
            vec![BackendEvent::FidelityChanged { generation: 102 }],
            "the retained newest generation emits once the window elapses"
        );
        assert!(
            f.events_at(start + Duration::from_millis(500)).is_empty(),
            "nothing is emitted once the pending generation has drained"
        );
    }

    #[test]
    fn a_newer_fidelity_generation_is_never_lost() {
        let (tx, rx) = unbounded::<StoreChanged>();
        let mut f = BackendEvents::default();
        f.subscribe_to_backend_changes(rx);
        let start = Instant::now();

        let _ = tx.send(StoreChanged::Fidelity(1));
        assert_eq!(
            f.events_at(start),
            vec![BackendEvent::FidelityChanged { generation: 1 }]
        );

        let _ = tx.send(StoreChanged::Fidelity(2));
        assert_eq!(
            f.events_at(start + Duration::from_millis(10)),
            [] as [crate::app::events::BackendEvent; 0]
        );
        assert!(
            f.events_at(start + Duration::from_millis(200)).is_empty(),
            "the pending generation survives empty drains inside the window"
        );
        assert_eq!(
            f.events_at(start + BackendEvents::COALESCE_WINDOW),
            vec![BackendEvent::FidelityChanged { generation: 2 }]
        );
    }

    #[test]
    fn a_newer_library_generation_is_never_lost() {
        let (tx, rx) = unbounded::<StoreChanged>();
        let mut f = BackendEvents::default();
        f.subscribe_to_backend_changes(rx);
        let start = Instant::now();

        let _ = tx.send(StoreChanged::Library(1));
        assert_eq!(
            f.events_at(start),
            vec![BackendEvent::LibraryChanged { generation: 1 }]
        );

        let _ = tx.send(StoreChanged::Library(2));
        assert_eq!(
            f.events_at(start + Duration::from_millis(10)),
            [] as [crate::app::events::BackendEvent; 0]
        );
        assert_eq!(
            f.events_at(start + BackendEvents::COALESCE_WINDOW),
            vec![BackendEvent::LibraryChanged { generation: 2 }]
        );
    }
}

#[cfg(test)]
mod issue01_playback_notices {
    use riff_persistence::messages::{CommonKey, DetailMessage, Key};

    use super::{BackendEvent, BackendEvents, NoticePayload, NoticeSeverity, NoticeSource};

    #[test]
    fn playback_notice_surfaces_as_typed_notice_with_playback_source_and_error_severity() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut f = BackendEvents::default();
        f.subscribe_playback_notices(rx);

        tx.send(DetailMessage::new(CommonKey::PlaybackError, "boom"))
            .unwrap();

        let evs = f.events();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            BackendEvent::TypedNotice(NoticePayload::PlaybackError {
                severity,
                source,
                message,
            }) => {
                assert_eq!(*severity, NoticeSeverity::Error);
                assert_eq!(*source, NoticeSource::Playback);
                assert_eq!(message.key, Key::Common(CommonKey::PlaybackError));
                assert_eq!(message.detail, "boom");
                assert!(
                    !message.detail.contains("Playback error: "),
                    "the channel must carry the bare detail, not a prefixed sentence"
                );
            }
            other => panic!("expected PlaybackError notice, got {other:?}"),
        }
    }
}
