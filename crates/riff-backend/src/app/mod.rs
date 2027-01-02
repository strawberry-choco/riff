pub mod errors;
pub mod events;
pub mod fidelity_inspect_service;
pub mod fidelity_service;
pub mod fingerprint_service;
pub mod library_paths;
pub mod pass_service;
pub mod playlist_name;
pub mod preferences;
pub mod relocation_service;
pub mod state;
pub mod store;
pub mod tag_edit_service;
pub mod traits;
pub mod update_check;
pub mod views;
pub mod worker_channel;

/// The shared background-worker channel framing, re-exported for the app
/// services and the composition root.
pub use worker_channel::{
    OutcomeReceiver, OutcomeSender, Received, WorkerChannel, WorkerEndpoint, Workflow,
    outcome_pair, worker_channel,
};

/// Re-export library capability from riff-library.
pub use riff_library::app::{
    WORKER_POLL,
    cover_resolver::CoverResolver,
    cover_service::{COVER_CACHE_CAP, CoverService, CoverWorker, Covers, lru_insert},
    duplicate_detection::matching::{MATCH_BATCH_SIZE, MATCH_PAGE_SIZE, MatchReport},
    errors::LibraryError,
    fidelity::{Finding, TranscodeSource},
    fidelity_pass::{FidelityCommand, FidelityPass, FidelityReport},
    fingerprint_pass::{
        FINGERPRINT_BATCH_SIZE, FingerprintCoverage, FingerprintPass, FingerprintPassReport,
        FingerprintSelection, SourceStamp, TrackFingerprintNeed,
    },
    projection::{
        BrowsingProjection, CustomListDegraded, CustomListKey, CustomPlaylistProjection,
        DuplicateCopyView, DuplicateCoverage, DuplicateFailureView, DuplicateGroupView,
        DuplicateProjection, DuplicateScope, DuplicateScopedView, DuplicateSnapshot,
        FlaggedListProjection, FlaggedProjectionKey, FolderProjection, GenreProjection,
        HitListProjection, HitProjection, PlaylistProjection, SmartPlaylistsProjection,
        TrackListProjection, WindowedListProjection,
    },
    replaygain_pass::{PassCommand, PassReport, ReplayGainPass},
    scan::build_tracks,
    scan_service::{SCAN_BATCH_SIZE, ScanOutcome, ScanService, ScanTrigger, ScanWorker, Scans},
};

/// Module-qualified re-exports of the library and playback surfaces, so the
/// frontend and integration tests keep their historical
/// `riff_backend::app::<module>::` import paths across the crate split.
pub use riff_library::app::{
    cover_service, duplicate_detection, fidelity, fidelity_pass, fingerprint_pass,
    playlist_manager, projection, replaygain, replaygain_pass, scan, scan_service,
};
pub use riff_playback::app::{gapless, playback_coordinator, transport};
pub use riff_playback::infra::audio_engine;
pub use riff_playback::infra::ports::{AudioDecoder, AudioOutput, DecoderFactory};

/// Re-export playback capability from riff-playback.
pub use riff_playback::app::{
    errors::PlaybackError,
    gapless::{
        GaplessConditions, duration_from_frames, elapsed_from_samples, frames_from_duration,
        is_gapless_eligible, pre_buffer_cap, samples_from_duration,
    },
    playback_coordinator::PlaybackCoordinator,
    projection::PlaybackProjection,
    state::PlaybackSession,
    transport::{ChannelTransport, Transport, clamp_seek},
};

/// The single mutex-poison recovery policy, defined in `riff-persistence`
/// beside the shared `std`-only utilities that crate owns. Re-exported at
/// this historical path (`riff_backend::app::MutexExt`) for the frontend and
/// the integration suite, which import the trait from here.
pub use riff_persistence::sync::MutexExt;

/// The one Windows verbatim-prefix display wrapper and its peel helper,
/// defined in `riff-persistence` beside `MutexExt` as a shared `std`-only
/// utility. Re-exported at this historical path for the frontend, the
/// console and the integration suite.
pub use riff_persistence::path_identity::{display_path, peel_verbatim_prefix};

/// The Thumbnail cache stub from `riff-persistence`'s test-support module,
/// re-exported for the test crate's shell composer, which builds the App
/// Runtime bundle over mock ports and must fill the one bundle member the app
/// never holds. Hidden from the documented application API like the test
/// twin that consumes the bundle.
#[doc(hidden)]
pub use riff_persistence::test_support::StubThumbnailCache;
