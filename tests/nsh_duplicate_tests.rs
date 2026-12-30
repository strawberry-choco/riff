//! Headless shell and flow tests for Duplicate Tracks: the Duplicates left
//! tab's split pane (scope, pass control, coverage, verified groups) and
//! stage (selected group title, evidence, standard track rows, empty
//! states), its keyboard traversal and returns, the projection read trigger,
//! and the Settings → Library card.
//!
//! Every test drives the real shell over the mock runtime through the
//! production test ids, with a seeded fingerprint snapshot in
//! `SessionViews` so the projection is the real one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::MutexExt;
use riff_backend::app::errors::StoreError;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::fingerprint_pass::{FingerprintPassReport, FingerprintPhase};
use riff_backend::app::fingerprint_service::{ClearReport, FingerprintCommand, Fingerprints};
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    DuplicateEdge, FingerprintMetadata, FingerprintQueryStore, FingerprintRecord,
    FingerprintStatus, LibraryCounts, StoreGeneration, StoredFingerprint,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{PlaybackCommand, Track, TrackId};
use riff_gui::bridge::{UiModel, install};

use crate::mocks::{
    MockLibraryMutationStore, MockLibraryQueryStore, MockPlaylistStore, MockSettingsStore,
};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::test_utils::create_test_track_with_metadata;

/// The headless platform refuses a Trash request whose path is not absolute
/// on the host, so the scenario's roots carry a drive on Windows and a
/// leading slash elsewhere.
#[cfg(windows)]
const ROOT_A: &str = "C:/music-a";
#[cfg(not(windows))]
const ROOT_A: &str = "/music-a";
#[cfg(windows)]
const ROOT_B: &str = "C:/music-b";
#[cfg(not(windows))]
const ROOT_B: &str = "/music-b";

/// `rest` below `root`, with the platform's separator.
fn under(root: &str, rest: &str) -> String {
    format!("{root}/{rest}")
}

/// The in-test Fingerprints front end: records every submission and cancel
/// and answers the running flag, progress and settled report the test sets.
#[derive(Clone, Default)]
struct DupFingerprints {
    submitted: Arc<Mutex<Vec<FingerprintCommand>>>,
    cancelled: Arc<AtomicUsize>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    phase: Arc<Mutex<FingerprintPhase>>,
    reports: Arc<Mutex<Vec<FingerprintPassReport>>>,
    clears: Arc<Mutex<Vec<ClearReport>>>,
}

impl DupFingerprints {
    fn serve_clear(&self, report: ClearReport) {
        self.clears.lock_or_recover().push(report);
    }
}

impl Fingerprints for DupFingerprints {
    fn submit(&self, command: FingerprintCommand) {
        self.submitted.lock_or_recover().push(command);
    }
    fn cancel(&self) {
        self.cancelled.fetch_add(1, Ordering::SeqCst);
    }
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    fn poll(&self) -> Option<FingerprintPassReport> {
        let mut reports = self.reports.lock_or_recover();
        if reports.is_empty() {
            None
        } else {
            Some(reports.remove(0))
        }
    }
    fn poll_clear(&self) -> Option<ClearReport> {
        let mut clears = self.clears.lock_or_recover();
        if clears.is_empty() {
            None
        } else {
            Some(clears.remove(0))
        }
    }
    fn poll_progress(&self) -> (usize, usize) {
        *self.progress.lock_or_recover()
    }
    fn poll_phase(&self) -> FingerprintPhase {
        *self.phase.lock_or_recover()
    }
}

/// A mutable fingerprint query double shared by `SessionViews` and the probe:
/// serving a clear report also removes that root's rows and edges and bumps
/// the fingerprint generation, so the pump's projection refresh is observable.
#[derive(Clone)]
struct SharedFingerprints {
    state: Arc<Mutex<SharedFingerprintState>>,
}

struct SharedFingerprintState {
    metadata: Vec<FingerprintMetadata>,
    edges: Vec<DuplicateEdge>,
    generation: StoreGeneration,
}

impl SharedFingerprints {
    fn new(metadata: Vec<FingerprintMetadata>, edges: Vec<DuplicateEdge>) -> Self {
        Self {
            state: Arc::new(Mutex::new(SharedFingerprintState {
                metadata,
                edges,
                generation: StoreGeneration::new(),
            })),
        }
    }

    fn clear_under(&self, root: &Path) -> usize {
        let root_text = root.to_string_lossy();
        let trimmed = root_text.trim_end_matches(['/', '\\']);
        let slash = format!("{trimmed}/");
        let backslash = format!("{trimmed}\\");
        let under = |path: &str| {
            path == trimmed || path.starts_with(&slash) || path.starts_with(&backslash)
        };
        let mut state = self.state.lock_or_recover();
        let before = state.metadata.len();
        state.metadata.retain(|row| !under(&row.path.0));
        let remaining: std::collections::HashSet<String> = state
            .metadata
            .iter()
            .map(|row| row.path.0.clone())
            .collect();
        state.edges.retain(|edge| {
            remaining.contains(&edge.track_a.0) && remaining.contains(&edge.track_b.0)
        });
        let removed = before - state.metadata.len();
        if removed > 0 {
            state.generation.bump();
        }
        removed
    }

    /// Remove the Tracks' metadata rows and every edge touching them,
    /// bumping the generation so the projection refresh observes the
    /// shortened group list.
    fn remove_tracks(&self, ids: &[TrackId]) {
        let mut state = self.state.lock_or_recover();
        let before = state.metadata.len();
        state.metadata.retain(|row| !ids.contains(&row.path));
        state
            .edges
            .retain(|edge| !ids.contains(&edge.track_a) && !ids.contains(&edge.track_b));
        if state.metadata.len() != before {
            state.generation.bump();
        }
    }
}

impl FingerprintQueryStore for SharedFingerprints {
    fn fingerprint_generation(&self) -> StoreGeneration {
        self.state.lock_or_recover().generation.clone()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Result<Option<FingerprintRecord>, StoreError> {
        let state = self.state.lock_or_recover();
        Ok(state
            .metadata
            .iter()
            .find(|row| &row.path == path)
            .map(|row| FingerprintRecord {
                path: row.path.clone(),
                algorithm_version: row.algorithm_version,
                duration_nanos: row.duration_nanos,
                source_len: row.source_len,
                source_mtime_nanos: row.source_mtime_nanos,
                status: row.status,
                fingerprint: None,
                error: row.error.clone(),
                matched: row.matched,
                computed_at_nanos: row.computed_at_nanos,
            }))
    }

    fn fingerprint_metadata(
        &self,
        path: &TrackId,
    ) -> Result<Option<FingerprintMetadata>, StoreError> {
        Ok(self
            .state
            .lock_or_recover()
            .metadata
            .iter()
            .find(|row| &row.path == path)
            .cloned())
    }

    fn all_fingerprint_metadata(&self) -> Result<Vec<FingerprintMetadata>, StoreError> {
        let mut rows = self.state.lock_or_recover().metadata.clone();
        rows.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        Ok(rows)
    }

    fn fingerprint_metadata_under(
        &self,
        root: &Path,
    ) -> Result<Vec<FingerprintMetadata>, StoreError> {
        let mut rows: Vec<FingerprintMetadata> = self
            .state
            .lock_or_recover()
            .metadata
            .iter()
            .filter(|row| Path::new(&row.path.0).starts_with(root))
            .cloned()
            .collect();
        rows.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        Ok(rows)
    }

    fn ready_fingerprints(
        &self,
        _algorithm_version: u32,
        _after: Option<&TrackId>,
        _limit: usize,
    ) -> Result<Vec<StoredFingerprint>, StoreError> {
        Ok(Vec::new())
    }

    fn duplicate_edges(&self) -> Result<Vec<DuplicateEdge>, StoreError> {
        let state = self.state.lock_or_recover();
        let verified = |path: &TrackId| {
            state.metadata.iter().any(|row| {
                &row.path == path && row.matched && row.status == FingerprintStatus::Ready
            })
        };
        let mut edges: Vec<DuplicateEdge> = state
            .edges
            .iter()
            .filter(|edge| verified(&edge.track_a) && verified(&edge.track_b))
            .cloned()
            .collect();
        edges.sort_by(|a, b| {
            (a.track_a.0.as_str(), a.track_b.0.as_str())
                .cmp(&(b.track_a.0.as_str(), b.track_b.0.as_str()))
        });
        Ok(edges)
    }
}

/// The scenario a Duplicate Tracks test seeds into the mock runtime.
#[derive(Clone)]
struct DupScenario {
    tracks: Vec<Track>,
    metadata: Vec<FingerprintMetadata>,
    edges: Vec<DuplicateEdge>,
    roots: Vec<PathBuf>,
    root_ids: HashMap<PathBuf, Vec<TrackId>>,
    fingerprints: DupFingerprints,
    mutations: MockLibraryMutationStore,
}

impl DupScenario {
    /// The shared scenario every flow starts from: a two-copy group and a
    /// three-copy group in `/music-a`, a cross-root pair spanning
    /// `/music-a` and `/music-b`, one pending Track, and one failed Track.
    /// Total 8 Tracks; 6 analyzed (6 matched), 1 pending, 1 failed.
    fn seeded() -> Self {
        let a1_path = under(ROOT_A, "copies/one.flac");
        let a2_path = under(ROOT_A, "transcodes/one.mp3");
        let a3_path = under(ROOT_A, "transcodes/one.aac");
        let b1_path = under(ROOT_B, "other/one.ogg");
        let cross_a_path = under(ROOT_A, "cross/track.flac");
        let cross_b_path = under(ROOT_B, "cross/track.mp3");
        let pending_path = under(ROOT_A, "pending.wav");
        let failed_path = under(ROOT_B, "failed.wav");
        let a1 = track(
            &a1_path,
            "Same Song",
            "Same Artist",
            Some(Duration::from_secs(200)),
        );
        let a2 = track(
            &a2_path,
            "Same Song",
            "Same Artist",
            Some(Duration::from_secs(201)),
        );
        let a3 = track(
            &a3_path,
            "Same Song",
            "Same Artist",
            Some(Duration::from_secs(202)),
        );
        let b1 = track(
            &b1_path,
            "Same Song",
            "Same Artist",
            Some(Duration::from_secs(200)),
        );
        let cross_a = track(
            &cross_a_path,
            "Cross Root",
            "Artist",
            Some(Duration::from_secs(100)),
        );
        let cross_b = track(
            &cross_b_path,
            "Cross Root",
            "Artist",
            Some(Duration::from_secs(100)),
        );
        let pending = track(
            &pending_path,
            "Pending Track",
            "Artist",
            Some(Duration::from_secs(90)),
        );
        let failed = track(
            &failed_path,
            "Failed Track",
            "Artist",
            Some(Duration::from_secs(90)),
        );
        let tracks = vec![
            a1.clone(),
            a2.clone(),
            a3.clone(),
            b1.clone(),
            cross_a.clone(),
            cross_b.clone(),
            pending.clone(),
            failed.clone(),
        ];
        let mut metadata = Vec::new();
        for t in [&a1, &a2, &a3, &b1, &cross_a, &cross_b] {
            metadata.push(meta(&t.id, FingerprintStatus::Ready, true));
        }
        metadata.push(meta(&failed.id, FingerprintStatus::Unreadable, false));
        for row in &mut metadata {
            let path = row.path.0.as_str();
            row.source_len = if path == a1_path.as_str() {
                1000
            } else if path == a2_path.as_str()
                || path == a3_path.as_str()
                || path == cross_b_path.as_str()
            {
                100
            } else if path == b1_path.as_str() {
                500
            } else if path == cross_a_path.as_str() {
                600
            } else {
                1
            };
        }
        if let Some(failed_row) = metadata
            .iter_mut()
            .find(|row| row.status == FingerprintStatus::Unreadable)
        {
            failed_row.error = Some("truncated frame".to_owned());
        }
        let edges = vec![
            edge(&a1.id, &a2.id, 0.9, 0.8),
            edge(&a1.id, &a3.id, 0.85, 0.75),
            edge(&a2.id, &a3.id, 0.92, 0.82),
            edge(&a1.id, &b1.id, 0.88, 0.78),
            edge(&cross_a.id, &cross_b.id, 0.95, 0.9),
        ];
        let root_a = PathBuf::from(ROOT_A);
        let root_b = PathBuf::from(ROOT_B);
        let root_ids = HashMap::from([
            (
                root_a.clone(),
                vec![
                    a1.id.clone(),
                    a2.id.clone(),
                    a3.id.clone(),
                    cross_a.id.clone(),
                    pending.id.clone(),
                ],
            ),
            (
                root_b.clone(),
                vec![cross_b.id.clone(), failed.id.clone(), b1.id.clone()],
            ),
        ]);
        Self {
            tracks,
            metadata,
            edges,
            roots: vec![root_a, root_b],
            root_ids,
            fingerprints: DupFingerprints::default(),
            mutations: MockLibraryMutationStore::new(),
        }
    }
}

fn track(path: &str, title: &str, artist: &str, duration: Option<Duration>) -> Track {
    let mut t = create_test_track_with_metadata(path, path, artist, title, "Album");
    t.duration = duration;
    t
}

fn meta(path: &TrackId, status: FingerprintStatus, matched: bool) -> FingerprintMetadata {
    FingerprintMetadata {
        path: path.clone(),
        algorithm_version: 1,
        duration_nanos: Some(100),
        source_len: 1,
        source_mtime_nanos: Some(1),
        status,
        error: None,
        matched,
        computed_at_nanos: 1,
    }
}

fn edge(a: &TrackId, b: &TrackId, confidence: f64, overlap: f64) -> DuplicateEdge {
    let (a, b) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    DuplicateEdge {
        track_a: a.clone(),
        track_b: b.clone(),
        confidence,
        overlap_ratio: overlap,
    }
}

/// The probe root: the mock runtime with the scenario's snapshot, the
/// controls a test presses to move the running flag and read the recorded
/// writes back.
#[component]
pub(crate) fn DuplicateProbeApp() -> impl IntoElement {
    let scenario = DupScenario::seeded();
    let library_ids: Vec<TrackId> = scenario.tracks.iter().map(|t| t.id.clone()).collect();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    {
        let mut library = library.lock_or_recover();
        let mut settings = MockSettingsStore::default();
        for root in &scenario.roots {
            library.library_paths.register(root.clone(), &mut settings);
        }
    }

    let library_map: HashMap<TrackId, Track> = scenario
        .tracks
        .iter()
        .map(|t| (t.id.clone(), t.clone()))
        .collect();
    let ignored_pairs: Arc<Mutex<Vec<(TrackId, TrackId)>>> = Arc::new(Mutex::new(Vec::new()));
    let library_generation = StoreGeneration::new();
    let queries = MockLibraryQueryStore {
        library: library_map,
        flat: scenario.tracks.clone(),
        library_counts: LibraryCounts {
            tracks: scenario.tracks.len(),
            artists: 2,
            albums: 1,
            genres: 0,
        },
        folder_tree_ids_by_root: scenario.root_ids.clone(),
        folder_track_counts: HashMap::from([
            (PathBuf::from(ROOT_A), 5),
            (PathBuf::from(ROOT_B), 3),
        ]),
        duplicate_ignores: Arc::clone(&ignored_pairs),
        generation: library_generation.clone(),
        ..MockLibraryQueryStore::default()
    };
    let shared_fingerprints =
        SharedFingerprints::new(scenario.metadata.clone(), scenario.edges.clone());
    let views = SessionViews::new(
        Box::new(queries),
        Box::new(MockPlaylistStore::default()),
        Box::new(shared_fingerprints.clone()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let fingerprints = scenario.fingerprints.clone();
    let removal_fingerprints = shared_fingerprints.clone();
    let mutations = scenario
        .mutations
        .clone()
        .sharing_duplicate_ignores(Arc::clone(&ignored_pairs))
        .sharing_generation(library_generation)
        .on_remove_tracks(Arc::new(move |ids| removal_fingerprints.remove_tracks(ids)));
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        library_mutations: Box::new(mutations.clone()),
        session_views: views,
        fingerprints: Box::new(fingerprints.clone()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let submitted_line = signal(String::new());
    let submitted_out = submitted_line;
    let cancelled_line = signal(String::new());
    let cancelled_out = cancelled_line;
    let favorites_line = signal(String::new());
    let favorites_out = favorites_line;
    let ignored_line = signal(String::new());
    let ignored_out = ignored_line;
    let restored_line = signal(String::new());
    let restored_out = restored_line;
    let removed_tracks_line = signal(String::new());
    let removed_tracks_out = removed_tracks_line;
    let removed_ids_line = signal(String::new());
    let removed_ids_out = removed_ids_line;
    let progress_line = signal(String::new());
    let progress_out = progress_line;
    let open_line = signal(String::new());
    let open_out = open_line;
    let last_submit_line = signal(String::new());
    let last_submit_out = last_submit_line;
    let projected_line = signal(String::new());
    let projected_out = projected_line;

    let fp_submit = scenario.fingerprints.clone();
    let fp_cancel = scenario.fingerprints.clone();
    let fp_running = scenario.fingerprints.clone();
    let fp_progress = scenario.fingerprints.clone();
    let fp_phase = scenario.fingerprints.clone();
    let fp_read = scenario.fingerprints.clone();
    let fp_clear = scenario.fingerprints.clone();
    let fp_report = scenario.fingerprints.clone();
    let fp_serve_clear = scenario.fingerprints.clone();
    let fp_serve_clear_empty = scenario.fingerprints.clone();
    let fp_last_submit = scenario.fingerprints.clone();
    let clear_store = shared_fingerprints.clone();
    let mutate_store = shared_fingerprints;
    let mutation_fav = scenario.mutations.clone();
    let mutation_ignored = mutations.clone();
    let mutation_restored = mutations.clone();
    let mutation_removed = mutations.clone();
    let mutation_removed_ids = mutations.clone();

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui::shell::install(model))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("dup-set-running")
                        .on_press(move || fp_running.running.store(true, Ordering::SeqCst))
                        .child(text("set running")),
                )
                .child(
                    button()
                        .test_id("dup-clear-running")
                        .on_press(move || fp_clear.running.store(false, Ordering::SeqCst))
                        .child(text("clear running")),
                )
                .child(
                    button()
                        .test_id("dup-serve-progress")
                        .on_press(move || *fp_progress.progress.lock_or_recover() = (3, 8))
                        .child(text("serve progress")),
                )
                .child(
                    button()
                        .test_id("dup-serve-matching")
                        .on_press(move || {
                            *fp_phase.phase.lock_or_recover() = FingerprintPhase::Matching;
                        })
                        .child(text("serve matching")),
                )
                .child(
                    button()
                        .test_id("dup-serve-report")
                        .on_press(move || {
                            fp_report
                                .reports
                                .lock_or_recover()
                                .push(FingerprintPassReport {
                                    fingerprinted: 2,
                                    ready: 2,
                                    too_short: 0,
                                    unreadable: 0,
                                    skipped: 5,
                                    match_pending: 0,
                                    matched: 2,
                                    edges_committed: 1,
                                    failed: 0,
                                    first_failure: None,
                                    cancelled: false,
                                });
                        })
                        .child(text("serve report")),
                )
                .child(
                    button()
                        .test_id("dup-serve-clear")
                        .on_press(move || {
                            let root = PathBuf::from(ROOT_A);
                            let removed = clear_store.clear_under(&root);
                            fp_serve_clear.serve_clear(ClearReport {
                                root,
                                removed_tracks: removed,
                                bytes_reclaimed: 393_216,
                                vacuum_batches: 1,
                                error: None,
                            });
                        })
                        .child(text("serve clear")),
                )
                .child(
                    button()
                        .test_id("dup-serve-clear-empty")
                        .on_press(move || {
                            fp_serve_clear_empty.serve_clear(ClearReport {
                                root: PathBuf::from(ROOT_B),
                                removed_tracks: 0,
                                bytes_reclaimed: 0,
                                vacuum_batches: 0,
                                error: None,
                            });
                        })
                        .child(text("serve clear empty")),
                )
                .child(
                    button()
                        .test_id("dup-mutate-away-b")
                        .on_press(move || {
                            mutate_store.clear_under(Path::new(ROOT_B));
                        })
                        .child(text("mutate away b")),
                )
                .child(
                    button()
                        .test_id("dup-read-last-submit")
                        .on_press(move || {
                            let submitted = fp_last_submit.submitted.lock_or_recover();
                            let line = match submitted.last() {
                                Some(FingerprintCommand::RunPass) => "last command pass".to_owned(),
                                Some(FingerprintCommand::RunPassScoped {
                                    scope,
                                    retry_failed,
                                }) => format!(
                                    "last command scoped {} {}",
                                    scope.as_ref().map_or_else(
                                        || "all".to_owned(),
                                        |path| path.display().to_string()
                                    ),
                                    retry_failed
                                ),
                                Some(FingerprintCommand::ClearAnalysis { root }) => {
                                    format!("last command clear {}", root.display())
                                }
                                None => "last command none".to_owned(),
                            };
                            last_submit_out.set(line);
                        })
                        .child(text("read last submit")),
                )
                .child(
                    button()
                        .test_id("dup-read-submitted")
                        .on_press(move || {
                            let submitted = fp_read.submitted.lock_or_recover().clone();
                            submitted_out.set(format!("dup submitted {}", submitted.len()));
                        })
                        .child(text("read submitted")),
                )
                .child(
                    button()
                        .test_id("dup-read-cancelled")
                        .on_press(move || {
                            cancelled_out.set(format!(
                                "dup cancelled {}",
                                fp_cancel.cancelled.load(Ordering::SeqCst)
                            ));
                        })
                        .child(text("read cancelled")),
                )
                .child(
                    button()
                        .test_id("dup-read-favorites")
                        .on_press(move || {
                            let favs = mutation_fav.favorites();
                            let last = favs.last().map_or_else(
                                || "none".to_owned(),
                                |(id, on)| format!("{} {}", id.0, on),
                            );
                            favorites_out.set(format!("dup favorites {} {last}", favs.len()));
                        })
                        .child(text("read favorites")),
                )
                .child(
                    button()
                        .test_id("dup-read-ignored")
                        .on_press(move || {
                            let ignored = mutation_ignored.ignored_pairs().len();
                            ignored_out.set(format!("dup ignored {ignored}"));
                        })
                        .child(text("read ignored")),
                )
                .child(
                    button()
                        .test_id("dup-read-restored")
                        .on_press(move || {
                            let restored = mutation_restored.restored_pairs().len();
                            restored_out.set(format!("dup restored {restored}"));
                        })
                        .child(text("read restored")),
                )
                .child(
                    button()
                        .test_id("dup-read-removed-tracks")
                        .on_press(move || {
                            let removed = mutation_removed.removed_tracks().len();
                            removed_tracks_out.set(format!("dup removed tracks {removed}"));
                        })
                        .child(text("read removed tracks")),
                )
                .child(
                    button()
                        .test_id("dup-read-removed-ids")
                        .on_press(move || {
                            let removed = mutation_removed_ids.removed_tracks();
                            let ids: Vec<String> = removed.iter().map(|id| id.0.clone()).collect();
                            removed_ids_out.set(format!("dup removed ids {}", ids.join(",")));
                        })
                        .child(text("read removed ids")),
                )
                .child(
                    button()
                        .test_id("dup-read-open")
                        .on_press(move || {
                            open_out.set(format!(
                                "dup open {} selected {} scope {}",
                                state.left_tab.get_untracked().label()
                                    == riff_backend::domain::messages::ModelKey::TabDuplicates,
                                state
                                    .duplicate_selected
                                    .get_untracked()
                                    .and_then(|key| {
                                        state
                                            .duplicates
                                            .get_untracked()
                                            .groups
                                            .iter()
                                            .position(|group| group.key == key)
                                    })
                                    .map_or_else(|| "none".to_owned(), |index| index.to_string()),
                                state
                                    .duplicate_scope
                                    .get_untracked()
                                    .map_or_else(|| "all".to_owned(), |p| p.display().to_string())
                            ));
                        })
                        .child(text("read open")),
                )
                .child(
                    button()
                        .test_id("dup-read-projected")
                        .on_press(move || {
                            projected_out.set(format!(
                                "dup projected {} selected {}",
                                state.duplicates.get_untracked().groups.len(),
                                state
                                    .duplicate_selected
                                    .get_untracked()
                                    .and_then(|key| {
                                        state
                                            .duplicates
                                            .get_untracked()
                                            .groups
                                            .iter()
                                            .position(|group| group.key == key)
                                    })
                                    .map_or_else(|| "none".to_owned(), |index| index.to_string())
                            ));
                        })
                        .child(text("read projected")),
                )
                .child(
                    button()
                        .test_id("dup-read-progress")
                        .on_press(move || {
                            let (done, total) = state.fingerprint_progress.get_untracked();
                            progress_out.set(format!("dup progress {done}/{total}"));
                        })
                        .child(text("read progress")),
                ),
        )
        .child(
            text(move || submitted_line.get())
                .test_id("dup-submitted")
                .into_element(),
        )
        .child(
            text(move || cancelled_line.get())
                .test_id("dup-cancelled")
                .into_element(),
        )
        .child(
            text(move || favorites_line.get())
                .test_id("dup-favorites")
                .into_element(),
        )
        .child(
            text(move || ignored_line.get())
                .test_id("dup-ignored")
                .into_element(),
        )
        .child(
            text(move || restored_line.get())
                .test_id("dup-restored")
                .into_element(),
        )
        .child(
            text(move || removed_tracks_line.get())
                .test_id("dup-removed-tracks")
                .into_element(),
        )
        .child(
            text(move || removed_ids_line.get())
                .test_id("dup-removed-ids")
                .into_element(),
        )
        .child(
            text(move || progress_line.get())
                .test_id("dup-progress")
                .into_element(),
        )
        .child(
            text(move || open_line.get())
                .test_id("dup-open")
                .into_element(),
        )
        .child(
            text(move || last_submit_line.get())
                .test_id("dup-last-submit")
                .into_element(),
        )
        .child(
            text(move || projected_line.get())
                .test_id("dup-projected")
                .into_element(),
        )
}

fn desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<DuplicateProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The same desktop on a manual clock, so the pump's projection read can be
/// observed with `run_for` instead of slept.
fn manual_desktop() -> EngineConfig {
    let mut config = desktop();
    config.clock = nsh_core::time::Clock::manual(SystemTime::now());
    config
}

fn open_duplicate_view(app: &mut Headless) {
    // The headless platform trashes paths without touching them once the
    // environment grants file requests.
    app.on_open_dialog(Vec::new()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.wait_for("id:duplicates-pane").unwrap();
}

/// Walk the traversal cursor from nothing to a copy row in the stage: the
/// rail's Duplicates tab, the pane's first group, then the stage's copies.
fn focus_duplicate_copy_row(app: &mut Headless, row: usize) {
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    for _ in 0..row {
        app.press_key("down").unwrap();
    }
}

#[test]
fn the_duplicates_tab_opens_the_split_pane_and_stage_with_no_tools_or_back() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // The title-bar Tools entry is gone. The Duplicates tab is the fourth
    // left tab, after Playlists, with the copy glyph and its visible title.
    assert_eq!(app.screen().count("id:tools-open").unwrap_or(0), 0);
    let nodes = app.screen().layout_nodes();
    let y_of = |id: &str| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .map_or_else(|| panic!("{id} lays out"), |node| node.bounds.origin.y.0)
    };
    assert!(
        y_of("rail-tab-playlists") < y_of("rail-tab-duplicates"),
        "Duplicates follows Playlists in the default rail order"
    );
    app.wait_for("role:tab[Duplicates]").unwrap();
    assert_eq!(
        app.screen()
            .count("id:rail-tab-duplicates >> text:Duplicates")
            .unwrap_or(0),
        1,
        "the Duplicates tab keeps its title visible"
    );

    open_duplicate_view(&mut app);
    assert!(app.screen().selected("id:rail-tab-duplicates").unwrap());
    app.wait_for("id:duplicate-scope").unwrap();
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("id:duplicates-pane >> id:duplicate-coverage")
        .unwrap();
    app.wait_for("id:duplicates-pane >> id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    app.wait_for("role:listbox[Duplicate groups]")
        .expect("the Duplicates pane exposes a Tablist");
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> role:option")
            .unwrap(),
        3,
        "every Duplicate Group row is an Option"
    );
    assert!(
        app.screen()
            .accessibility_state("id:duplicate-group >> nth=0")
            .unwrap()
            .selected,
        "the selected Duplicate Group carries its Option selected state"
    );
    app.wait_for("id:duplicate-stage >> id:duplicate-group-heading")
        .unwrap();
    assert!(
        app.screen().texts().contains(&"Same Song"),
        "the stage names the selected group"
    );
    app.wait_for("id:duplicate-stage >> id:duplicate-evidence")
        .unwrap();
    app.wait_for("id:duplicate-stage >> id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-back").unwrap_or(0), 1);
    assert_eq!(app.screen().count("id:duplicate-copy-reveal").unwrap(), 3);
    assert!(
        !app.screen().texts().join("").contains('\u{25be}'),
        "the scope chip draws a Lucide chevron, not a text glyph"
    );
    assert_eq!(app.screen().count("id:duplicate-title").unwrap_or(0), 0);
    assert_eq!(
        app.screen()
            .count("id:duplicate-stage >> id:duplicate-group")
            .unwrap_or(0),
        0,
        "group rows are pane rows, not a second stage column"
    );
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> id:duplicate-tracks")
            .unwrap_or(0),
        0,
        "track rows are stage rows, not pane rows"
    );
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 3);
    assert!(
        !app.screen().texts().join("\n").contains("Duplicate Tracks"),
        "the old full-stage page title is gone"
    );

    // Split geometry: the 280 px pane sits left of the stage; the scope and
    // pass controls fill its inner width; group rows are 44 px; the stage
    // carries the 12 px gutter.
    let nodes = app.screen().layout_nodes();
    let bounds = |id: &str| {
        nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some(id))
            .map_or_else(|| panic!("{id} lays out"), |node| node.bounds)
    };
    let pane = bounds("duplicates-pane");
    let stage = bounds("duplicate-stage");
    assert_eq!(pane.size.width.0, 280.0, "the Duplicates pane is 280 px");
    assert!(
        pane.origin.x.0 + pane.size.width.0 <= stage.origin.x.0 + 0.5,
        "the pane narrows the stage in flow"
    );
    let scope = bounds("duplicate-scope");
    let pass = bounds("duplicate-pass");
    assert!(
        (scope.size.width.0 - pass.size.width.0).abs() < 0.5,
        "the scope selector and primary pass action share the full width"
    );
    assert!(
        scope.size.width.0 > 200.0,
        "the scope selector spans the pane's inner width, got {}",
        scope.size.width.0
    );
    let group = bounds("duplicate-group");
    assert_eq!(group.size.height.0, 44.0, "group rows are 44 px");
    let back = bounds("duplicate-back");
    let heading = bounds("duplicate-group-heading");
    let content = bounds("duplicate-content");
    assert!(
        (back.origin.x.0 - (content.origin.x.0 + 12.0)).abs() < 1.0,
        "the stage keeps its 12 px padding before the Back control"
    );
    assert!(
        heading.origin.x.0 > back.origin.x.0,
        "the Back control precedes the group heading"
    );
}

#[test]
fn the_split_view_remembers_the_selected_group_and_escape_returns_the_previous_tab() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    open_duplicate_view(&mut app);

    // Groups render; the first is selected and its Tracks are shown.
    app.wait_for("id:duplicates-pane >> id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();
    app.wait_for("id:duplicate-group >> text:Same Song")
        .unwrap();
    app.wait_for("id:duplicate-group >> text:3 tracks").unwrap();
    app.wait_for("id:duplicate-group >> text:2 tracks").unwrap();

    // The group row carries the selection band and the evidence line.
    let first = app
        .screen()
        .view_style("id:duplicate-group >> nth=0")
        .unwrap();
    assert!(
        first.is_some_and(|style| style.background_color.is_some()),
        "the first group is selected by default"
    );
    app.wait_for("text:/These 3 tracks contain the same recording/")
        .unwrap();

    // Track rows show path, format and duration, and carry the standard
    // heart control.
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy-path")
        .unwrap();
    app.wait_for("id:duplicate-tracks >> text:FLAC").unwrap();
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy-duration")
        .unwrap();
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy-favorite")
        .unwrap();

    // Selecting the third group swaps the stage to the cross-root pair,
    // whose evidence is the strongest in the fixture.
    app.press("id:duplicate-group >> nth=2").unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .unwrap();
    app.wait_for("id:duplicate-tracks >> text:Cross Root")
        .unwrap();
    app.press("id:dup-read-open").unwrap();
    app.wait_for("text:dup open true selected 2 scope all")
        .unwrap();

    // Escape returns to the previously active navigation tab (Library),
    // leaving the pane fold as it was.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:track-list").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    app.wait_for("id:library-pane").unwrap();

    // Re-entering Duplicates restores the remembered group.
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .expect("the Duplicates tab remembers its selected group");
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 3);

    // Clicking another tab leaves Duplicates for that tab's view.
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("id:playlists-empty-stage")
        .expect("the Playlists tab lands its empty stage");
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-playlists").unwrap());

    // A folded pane stays folded through Escape, and Escape returns to the
    // tab that opened Duplicates (Playlists).
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicates-pane").unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .expect("the remembered group survives leaving and returning");
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for_gone("id:duplicates-pane", Duration::from_secs(2))
        .expect("the active Duplicates tab folds its pane");
    app.press_key("escape").unwrap();
    app.wait_for("id:playlists-empty-stage")
        .expect("Escape returns to the tab that opened Duplicates");
    assert!(app.screen().selected("id:rail-tab-playlists").unwrap());
    assert_eq!(
        app.screen().count("id:playlists-pane").unwrap_or(0),
        0,
        "Escape does not change the pane's folded state"
    );
}

#[test]
fn the_scope_selector_filters_groups_and_coverage_and_scopes_the_pass() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);

    // All folders: coverage is 8 total, 6 analyzed, 1 pending (pending
    // fingerprint), 1 failed; the failed row is the unreadable one.
    app.wait_for(
        "text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 3);

    // Switch to /music-a: the cross-root group disappears (every Track must
    // be under the root), the three-copy group remains, and coverage is
    // scoped to the five Tracks under /music-a (4 analyzed, 1 pending, 0
    // failed).
    app.press("id:duplicate-scope").unwrap();
    app.press("role:option[/music-a/]").unwrap();
    app.wait_for(
        "text:/Analyzed 4 of 5 tracks . 1 waiting for fingerprinting . 0 could not be decoded/",
    )
    .unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 1);
    app.wait_for("id:duplicate-group >> text:3 tracks").unwrap();
    app.wait_for("id:duplicate-groups >> text:Same Song")
        .unwrap();

    // The pass control runs the selected scope: one scoped pass for /music-a.
    app.press("id:duplicate-pass").unwrap();
    app.press("id:dup-read-submitted").unwrap();
    app.wait_for("text:dup submitted 1").unwrap();
    app.press("id:dup-read-last-submit").unwrap();
    app.wait_for(&format!("text:last command scoped {ROOT_A} false"))
        .unwrap();

    // The Settings → Library card stays library-wide even while the
    // Duplicates tab remembers a path scope; closing Settings restores the
    // scoped projection.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-library-duplicates").unwrap();
    app.wait_for("id:settings-library-duplicates >> text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/")
        .unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.wait_for(
        "text:/Analyzed 4 of 5 tracks . 1 waiting for fingerprinting . 0 could not be decoded/",
    )
    .unwrap();

    // Leaving and returning keeps the chosen scope and paints its scoped
    // projection immediately.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.wait_for(
        "text:/Analyzed 4 of 5 tracks . 1 waiting for fingerprinting . 0 could not be decoded/",
    )
    .unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 1);

    // Switch to /music-b: only the two-copy cross-root group is excluded and
    // no group is wholly under /music-b, so the path-scope empty state shows.
    app.press("id:duplicate-scope").unwrap();
    app.press("role:option[/music-b/]").unwrap();
    app.wait_for("text:No duplicates in this folder").unwrap();
    app.wait_for("text:/Groups spanning multiple folders appear under All folders/")
        .unwrap();
    app.wait_for(
        "text:/Analyzed 2 of 3 tracks . 0 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();

    // Back to All folders restores both groups.
    app.press("id:duplicate-scope").unwrap();
    app.press("role:option[All folders]").unwrap();
    app.wait_for(
        "text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 3);
}

#[test]
fn the_pass_control_states_never_auto_start_and_show_live_progress() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-pass").unwrap();

    // Opening the view starts nothing.
    app.press("id:dup-read-submitted").unwrap();
    app.wait_for("text:dup submitted 0").unwrap();
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Fingerprint remaining").unwrap();

    // Pressing the control submits exactly one library-wide RunPass.
    app.press("id:duplicate-pass").unwrap();
    app.press("id:dup-read-submitted").unwrap();
    app.wait_for("text:dup submitted 1").unwrap();

    // Running: the pass button becomes Cancel and progress is live.
    app.press("id:dup-set-running").unwrap();
    app.press("id:dup-serve-progress").unwrap();
    app.wait_for("id:duplicate-cancel").unwrap();
    app.wait_for("text:Cancel").unwrap();
    app.wait_for("text:3 of 8").unwrap();
    app.wait_for_gone("id:duplicate-pass", Duration::from_secs(2))
        .unwrap();

    // Cancel reaches the service.
    app.press("id:duplicate-cancel").unwrap();
    app.press("id:dup-read-cancelled").unwrap();
    app.wait_for("text:dup cancelled 1").unwrap();

    // Idle again with the same incomplete coverage: Analyze remaining.
    app.press("id:dup-clear-running").unwrap();
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Fingerprint remaining").unwrap();
}

#[test]
fn an_unanalyzed_library_offers_find_duplicates_and_never_auto_starts() {
    // The empty runtime probe has no fingerprints: the pane control says
    // Find duplicates and the stage's empty state names the hint.
    let mut app = Headless::start(empty_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Fingerprint library").unwrap();
    app.wait_for("text:No duplicates checked yet").unwrap();
    app.wait_for("text:/Run Fingerprint library to analyze your tracks for duplicates/")
        .unwrap();
    app.press("id:empty-read-submitted").unwrap();
    app.wait_for("text:empty submitted 0").unwrap();
}

#[test]
fn empty_states_cover_no_folders_partial_complete_and_failed_tracks() {
    // No folders registered: the pane omits scope and pass, keeps its frame,
    // and the stage owns the single shared empty state with Open Settings.
    let mut app = Headless::start(no_folders_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("text:No folders in your library").unwrap();
    assert_eq!(
        app.screen().count("id:duplicate-scope").unwrap_or(0),
        0,
        "no scope selector without Library Paths"
    );
    assert_eq!(
        app.screen().count("id:duplicate-pass").unwrap_or(0),
        0,
        "no dead primary pass action without Library Paths"
    );
    assert_eq!(app.screen().count("id:duplicate-group").unwrap_or(0), 0);
    assert_eq!(
        app.screen().count("id:duplicate-coverage").unwrap_or(0),
        0,
        "the coverage line stays hidden when there are no folders to cover"
    );
    assert_eq!(
        app.screen().count("id:empty-state").unwrap(),
        1,
        "the empty state appears once, in the stage"
    );
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> text:/No folders in your library/")
            .unwrap_or(0),
        0,
        "the pane does not repeat the no-folder explanation"
    );
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> text:/Add a music folder in Settings/")
            .unwrap_or(0),
        0,
        "the pane does not repeat the no-folder hint"
    );
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> id:empty-state")
            .unwrap_or(0),
        0,
        "the pane never repeats empty-state copy"
    );
    app.press("id:duplicate-open-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-settings").unwrap(),
        "Open Settings activates the Settings tab"
    );
    app.wait_for("id:settings-pane").unwrap();
    assert!(
        app.screen().selected("id:settings-page-library").unwrap(),
        "Open Settings lands on the Library page"
    );

    // Complete coverage with no groups, and with failed Tracks named: the
    // pane keeps controls and coverage, leaves the list quiet, and the stage
    // owns the explanation.
    let mut app = Headless::start(complete_empty_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicates-pane >> id:duplicate-scope")
        .unwrap();
    app.wait_for("id:duplicates-pane >> id:duplicate-pass")
        .unwrap();
    app.wait_for("id:duplicates-pane >> id:duplicate-coverage")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap_or(0), 0);
    assert_eq!(
        app.screen()
            .count("id:duplicates-pane >> id:empty-state")
            .unwrap_or(0),
        0,
        "the pane leaves the list area quiet"
    );
    app.wait_for("id:duplicate-stage >> text:No duplicates found")
        .unwrap();
    app.wait_for("text:/All 3 analyzed tracks are unique; 1 could not be decoded\\./")
        .unwrap();
    assert_eq!(app.screen().count("id:empty-state").unwrap(), 1);
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Re-check for duplicates").unwrap();

    // Partial coverage with no verified groups names the pending count.
    let mut app = Headless::start(partial_empty_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-stage >> text:No duplicates found in analyzed tracks")
        .unwrap();
    app.wait_for("text:/2 tracks are still pending analysis\\./")
        .unwrap();
    app.wait_for("id:duplicates-pane >> id:duplicate-pass")
        .unwrap();
}

#[test]
fn a_too_short_track_counts_as_analyzed_and_has_a_complete_empty_state() {
    let mut app = Headless::start(too_short_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for(
        "text:/Analyzed 1 of 1 tracks . 0 waiting for fingerprinting . 0 could not be decoded/",
    )
    .unwrap();
    app.wait_for("text:No duplicates found").unwrap();
    app.wait_for("text:/All 1 analyzed tracks are unique\\./")
        .unwrap();
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Re-check for duplicates").unwrap();
}

#[test]
fn track_rows_play_select_open_the_menu_and_toggle_favorite() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    // Single press updates the open Properties pane for the copy's Track.
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.wait_for("id:inspector >> text:Same Song").unwrap();

    // Right-click opens the shared Track menu.
    app.right_click("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    let menu = app.menu().expect("the shared Track menu opens");
    let labels: Vec<&str> = menu.iter().map(|e| e.label.as_str()).collect();
    assert!(
        labels.contains(&"Play Next") && labels.contains(&"Add to Queue"),
        "the standard Track menu is the row's context menu, got {labels:?}"
    );
    assert!(
        labels.contains(&"Reveal in folder"),
        "the standard Track menu carries the reveal verb, got {labels:?}"
    );
    app.choose_menu_item("Add to Queue").unwrap();

    // The heart toggles the durable favorite write.
    app.press("id:duplicate-tracks >> id:duplicate-copy-favorite >> nth=0")
        .unwrap();
    app.press("id:dup-read-favorites").unwrap();
    app.wait_for(&format!(
        "text:dup favorites 1 {} true",
        under(ROOT_A, "copies/one.flac")
    ))
    .unwrap();

    // Double-click plays the Track.
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.wait_for("label:Pause").unwrap();
}

#[test]
fn keyboard_traversal_reaches_groups_in_the_pane_and_tracks_in_the_stage() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();

    // From nothing: 11 chrome slots then the rail's first tab; Down walks to
    // the Duplicates tab, Right enters the pane's first Duplicate Group row.
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();

    // Down lands on the second group and Space activates it like a press,
    // selecting it and swapping the stage detail.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.press("id:dup-read-open").unwrap();
    app.wait_for("text:dup open true selected 1 scope all")
        .unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .unwrap();
    assert!(
        app.screen()
            .accessibility_state("id:duplicate-group >> nth=1")
            .unwrap()
            .selected,
        "the pane row carries the group selection"
    );

    // Right enters the stage's single Tracks column and Enter activates the
    // focused track row.
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.wait_for("id:inspector >> text:Same Song").unwrap();
}

#[test]
fn now_playing_keeps_the_duplicates_view_and_returns_to_the_selected_group() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    app.press("id:duplicate-group >> nth=1").unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-duplicates").unwrap(),
        "Now Playing keeps the active Duplicates tab selected"
    );
    app.wait_for("id:duplicates-pane")
        .expect("Now Playing keeps the active tab's pane");
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .expect("Now Playing owns the stage while open");

    app.press("id:now-playing-close").unwrap();
    app.wait_for("id:duplicate-stage")
        .expect("closing Now Playing returns to the active tab's view");
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .expect("the selected group survives the Now Playing round trip");
    assert!(app.screen().selected("id:rail-tab-duplicates").unwrap());

    // Clicking another tab while Now Playing is open exits Now Playing for
    // that tab's view.
    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.press("id:rail-tab-library").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("a tab click leaves Now Playing");
    app.wait_for("id:track-list").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
}

#[test]
fn the_projection_reads_while_duplicates_is_active_or_settings_library_shows() {
    let mut app = Headless::start(manual_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:dup-read-projected").unwrap();
    app.wait_for("text:dup projected 0 selected none")
        .expect("no projection is read on the default Library view");

    // Settings → Library shows the card: the pump reads the library-wide
    // projection even though Library is the active left tab.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-library-duplicates").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    app.wait_for("id:settings-library-duplicates >> text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/")
        .unwrap();
    app.press("id:dup-read-projected").unwrap();
    app.wait_for("text:dup projected 3 selected 0")
        .expect("the Settings card triggers the projection read");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:track-list").unwrap();

    // The active Duplicates tab reads and refreshes the projection; select
    // the last group.
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    app.press("id:duplicate-group >> nth=2").unwrap();
    app.press("id:dup-read-projected").unwrap();
    app.wait_for("text:dup projected 3 selected 2")
        .expect("the active tab reads and remembers its selected group");

    // Leaving Duplicates stops the projection read: a store mutation while
    // Library shows leaves the signal stale.
    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:dup-mutate-away-b").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    app.press("id:dup-read-projected").unwrap();
    app.wait_for("text:dup projected 3 selected 2")
        .expect("an inactive Duplicates tab does not pay for the projection read");

    // Returning refreshes immediately, and the remembered selection clamps
    // to the shrunken group list.
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.press("id:dup-read-projected").unwrap();
    app.wait_for("text:dup projected 1 selected 0")
        .expect("returning refreshes and clamps the selected group");
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 1);
    app.wait_for("id:duplicate-group >> text:3 tracks").unwrap();
}

#[test]
fn pending_and_failed_tracks_never_appear_in_groups() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-groups >> id:duplicate-group")
        .unwrap();
    let texts = app.screen().texts().join("\n");
    assert!(
        !texts.contains("Pending Track"),
        "pending rows stay out of groups"
    );
    assert!(
        !texts.contains("Failed Track"),
        "failed rows stay out of groups"
    );
    // All folders coverage counts them, so they exist in the library.
    app.wait_for(
        "text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();
}

#[test]
fn the_settings_card_reports_coverage_and_runs_the_pass_manually() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-library-duplicates").unwrap();
    app.wait_for(
        "text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();

    // Opening the page starts nothing.
    app.press("id:dup-read-submitted").unwrap();
    app.wait_for("text:dup submitted 0").unwrap();
    app.wait_for("id:settings-duplicate-pass").unwrap();
    app.wait_for("text:Fingerprint remaining").unwrap();

    // Pressing the card's control submits one library-wide pass; running
    // turns it into Cancel with live progress.
    app.press("id:settings-duplicate-pass").unwrap();
    app.press("id:dup-read-submitted").unwrap();
    app.wait_for("text:dup submitted 1").unwrap();
    app.press("id:dup-set-running").unwrap();
    app.press("id:dup-serve-progress").unwrap();
    app.wait_for("id:settings-duplicate-cancel").unwrap();
    app.wait_for("text:Cancel").unwrap();
    app.wait_for("text:3 of 8").unwrap();
    app.press("id:settings-duplicate-cancel").unwrap();
    app.press("id:dup-read-cancelled").unwrap();
    app.wait_for("text:dup cancelled 1").unwrap();

    // A settled pass report lands on the card's status line.
    app.press("id:dup-clear-running").unwrap();
    app.press("id:dup-serve-report").unwrap();
    app.wait_for("id:duplicate-pass-status").unwrap();
    app.wait_for("text:/Fingerprint pass: analyzed 2, skipped 5, failed 0/")
        .unwrap();
}

#[test]
fn the_settings_library_clears_analysis_data_per_path_and_reports_the_outcome() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-library-duplicates").unwrap();
    app.wait_for(
        "text:/Analyzed 6 of 8 tracks . 1 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();

    // One Clear analysis data action per registered Library Path, and pressing
    // each row's action submits a clear for that row's path.
    assert_eq!(app.screen().count("id:library-clear-analysis").unwrap(), 2);
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|text| text.contains("Clear analysis data")),
        "the per-path action is labelled Clear analysis data"
    );
    app.press("id:library-clear-analysis >> nth=0").unwrap();
    app.press("id:dup-read-last-submit").unwrap();
    app.wait_for(&format!("text:last command clear {ROOT_A}"))
        .unwrap();
    app.press("id:library-clear-analysis >> nth=1").unwrap();
    app.press("id:dup-read-last-submit").unwrap();
    app.wait_for(&format!("text:last command clear {ROOT_B}"))
        .unwrap();

    // Serving the clear report removes that root's rows and edges (bumping
    // the fingerprint generation the projection observes), lands the status
    // line and settles a toast.
    app.press("id:dup-serve-clear").unwrap();
    app.wait_for(
        "text:/Analyzed 2 of 8 tracks . 5 waiting for fingerprinting . 1 could not be decoded/",
    )
    .unwrap();
    app.wait_for("text:/Cleared analysis data for 4 tracks \\(reclaimed 384\\.0 KB\\)/")
        .unwrap();
    app.wait_for("text:/Analysis data cleared/").unwrap();

    // A clear that removed nothing says so instead of reporting zero tracks.
    app.press("id:dup-serve-clear-empty").unwrap();
    app.wait_for("text:/Nothing to clear for this folder/")
        .unwrap();
}

#[test]
fn the_settings_tab_leaves_duplicates_for_settings_with_no_gear() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-stage").unwrap();
    assert_eq!(app.screen().count("id:settings-open").unwrap_or(0), 0);
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen()
            .accessibility_state("id:rail-tab-settings")
            .unwrap()
            .selected,
        "the Settings rail tab reads active once Settings owns the stage"
    );
    assert_eq!(app.screen().count("id:tools-open").unwrap_or(0), 0);
}

#[test]
fn the_pane_searches_sorts_counts_and_scopes_with_track_counts() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-group-count").unwrap();
    app.wait_for("text:3 groups").unwrap();
    app.wait_for("text:/AAC \\+ FLAC \\+ MP3 . 2 folders/")
        .unwrap();

    // Scope options carry the stored Track count per root.
    app.press("id:duplicate-scope").unwrap();
    app.wait_for("role:option[All folders]").unwrap();
    let scope_texts = app.screen().texts().join("\n");
    assert!(
        scope_texts.contains("music-a (5 tracks)"),
        "the scope option shows the stored Track count: {scope_texts}"
    );
    assert!(
        scope_texts.contains("music-b (3 tracks)"),
        "each scope option shows its own count: {scope_texts}"
    );
    app.press("role:option[All folders]").unwrap();

    // Search narrows by title, artist and path; the count says shown of total.
    app.type_text("id:duplicate-search", "Cross Root").unwrap();
    app.wait_for("text:1 of 3 groups").unwrap();
    assert_eq!(app.screen().count("id:duplicate-group").unwrap(), 1);
    app.wait_for("id:duplicate-group >> text:Cross Root")
        .unwrap();
    app.clear("id:duplicate-search").unwrap();
    app.wait_for("text:3 groups").unwrap();

    // A needle with no group names itself and offers a clear action.
    app.type_text("id:duplicate-search", "zzz-no-match")
        .unwrap();
    app.wait_for("text:No groups match \"zzz-no-match\"")
        .unwrap();
    app.press("id:duplicate-clear-search").unwrap();
    app.wait_for("text:3 groups").unwrap();

    // Sorting by wasted space puts the two-copy group (500 bytes wasted)
    // ahead of the three-copy group (200 bytes wasted).
    app.press("id:duplicate-sort").unwrap();
    app.press("role:option[Most wasted space]").unwrap();
    app.wait_for("id:duplicate-group >> nth=0 >> text:2 tracks")
        .unwrap();
    app.wait_for("id:duplicate-group >> nth=1 >> text:3 tracks")
        .unwrap();
}

#[test]
fn complete_coverage_requires_confirmation_before_rechecking() {
    let mut app = Headless::start(too_short_desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-pass").unwrap();
    app.wait_for("text:Re-check for duplicates").unwrap();

    app.press("id:duplicate-pass").unwrap();
    app.wait_for("id:duplicate-recheck-band").unwrap();
    app.press("id:duplicate-recheck-cancel").unwrap();
    app.wait_for_gone("id:duplicate-recheck-band", Duration::from_secs(2))
        .unwrap();
    app.press("id:empty-read-submitted").unwrap();
    app.wait_for("text:empty submitted 0").unwrap();

    app.press("id:duplicate-pass").unwrap();
    app.wait_for("id:duplicate-recheck-band").unwrap();
    app.press("id:duplicate-recheck-confirm").unwrap();
    app.press("id:empty-read-submitted").unwrap();
    app.wait_for("text:empty submitted 1").unwrap();
}

#[test]
fn failed_fingerprints_open_a_review_and_retry_their_tracks() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-failures-toggle").unwrap();
    app.press("id:duplicate-failures-toggle").unwrap();
    app.wait_for("id:duplicate-failures-title").unwrap();
    app.wait_for("text:1 track could not be decoded").unwrap();
    app.wait_for("text:/failed\\.wav: truncated frame/")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-failure-row").unwrap(), 1);
    app.press("id:duplicate-failures-retry").unwrap();
    app.press("id:dup-read-last-submit").unwrap();
    app.wait_for("text:last command scoped all true").unwrap();
}

#[test]
fn checkbox_band_confirms_two_selected_copies_and_the_group_leaves_the_pane() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    // Ticking two copies shows the selection band's count.
    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // The band's move action arms the inline confirmation; the selection
    // stays visible while armed.
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.wait_for("id:duplicate-trash-band >> text:/Move 2 selected tracks to Trash\\?/")
        .unwrap();
    app.wait_for("id:duplicate-checked-band")
        .expect("the selection band stays visible while armed");

    // Confirm moves exactly those ids to Trash and clears the bands.
    app.press("id:duplicate-trash-confirm").unwrap();
    app.press("id:dup-read-removed-ids").unwrap();
    app.wait_for("text:/2 tracks moved to Trash\\./").unwrap();
    app.wait_for(&format!(
        "text:dup removed ids {},{}",
        under(ROOT_A, "copies/one.flac"),
        under(ROOT_A, "transcodes/one.aac")
    ))
    .unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("id:duplicate-trash-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("id:duplicate-trash-checked", Duration::from_secs(2))
        .unwrap();

    // The group drops below two copies and leaves the pane; the next
    // visible group takes the stage.
    app.wait_for("id:duplicate-stage >> text:Cross Root")
        .unwrap();
    app.press("id:dup-read-open").unwrap();
    app.wait_for("text:dup open true selected 0 scope all")
        .unwrap();
}

#[test]
fn copy_clicks_select_one_toggle_and_range_with_checkboxes_sharing_the_selection() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    // A plain click replaces the selection with one copy.
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();

    // Ctrl-click adds a second copy without clearing the first.
    app.hold_keys("ctrl", true).unwrap();
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=2")
        .unwrap();
    app.hold_keys("ctrl", false).unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // Shift-click ranges from the last Ctrl-clicked copy to the clicked
    // one, inclusive.
    app.hold_keys("shift", true).unwrap();
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.hold_keys("shift", false).unwrap();
    app.wait_for("id:duplicate-checked-band >> text:3 selected")
        .unwrap();

    // Clear, then tick a checkbox and Shift-click another row: the tick is
    // the anchor and both controls write one selection.
    app.press("id:duplicate-checked-cancel").unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.hold_keys("shift", false).unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // A plain row click replaces the checkbox selection; a checkbox tick
    // joins the row's selection.
    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=2")
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();
    app.press("id:duplicate-copy-check >> nth=2").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
}

#[test]
fn delete_arms_the_selection_then_a_second_delete_confirms_it() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // A checkbox press moves the traversal cursor to its row, so Delete
    // names the selection.
    app.press_key("delete").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.wait_for("id:duplicate-trash-band >> text:/Move 2 selected tracks to Trash\\?/")
        .unwrap();
    app.wait_for("id:duplicate-checked-band")
        .expect("the selection band stays visible while armed");

    // A second Delete naming the same ids confirms instead of re-arming.
    app.press_key("delete").unwrap();
    app.wait_for("text:/2 tracks moved to Trash\\./").unwrap();
    app.press("id:dup-read-removed-ids").unwrap();
    app.wait_for(&format!(
        "text:dup removed ids {},{}",
        under(ROOT_A, "copies/one.flac"),
        under(ROOT_A, "transcodes/one.aac")
    ))
    .unwrap();
}

#[test]
fn delete_with_an_empty_selection_arms_the_focused_copy() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    focus_duplicate_copy_row(&mut app, 1);
    app.press_key("delete").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.wait_for("id:duplicate-trash-band >> text:/Move 1 selected track to Trash\\?/")
        .unwrap();
    assert_eq!(
        app.screen().count("id:duplicate-checked-band").unwrap_or(0),
        0,
        "an empty selection keeps the selection band hidden"
    );

    app.press("id:duplicate-trash-confirm").unwrap();
    app.wait_for("text:/1 track moved to Trash\\./").unwrap();
    app.press("id:dup-read-removed-ids").unwrap();
    app.wait_for(&format!(
        "text:dup removed ids {}",
        under(ROOT_A, "transcodes/one.aac")
    ))
    .unwrap();
}

#[test]
fn the_band_action_arms_and_a_second_press_confirms_the_same_snapshot() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // First press arms, second press on the same action confirms.
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("text:/2 tracks moved to Trash\\./").unwrap();
    app.press("id:dup-read-removed-ids").unwrap();
    app.wait_for(&format!(
        "text:dup removed ids {},{}",
        under(ROOT_A, "copies/one.flac"),
        under(ROOT_A, "transcodes/one.aac")
    ))
    .unwrap();
}

#[test]
fn cancel_and_escape_disarm_the_confirmation_and_keep_the_selection() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();

    // Cancel closes only the confirmation band.
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.press("id:duplicate-trash-cancel").unwrap();
    app.wait_for_gone("id:duplicate-trash-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();
    app.wait_for("id:duplicate-stage >> text:Same Song")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-copy").unwrap(), 3);

    // Escape disarms the same band without touching the selection.
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:duplicate-trash-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-copy").unwrap(), 3);
}

#[test]
fn a_selection_change_disarms_and_a_new_confirmation_names_the_new_snapshot() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.press("id:duplicate-copy-check >> nth=1").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:2 selected")
        .unwrap();
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band >> text:/Move 2 selected tracks to Trash\\?/")
        .unwrap();

    // Changing the selection disarms the old snapshot; the stale confirm
    // cannot fire and the next request arms the new selection.
    app.press("id:duplicate-copy-check >> nth=2").unwrap();
    app.wait_for_gone("id:duplicate-trash-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:3 selected")
        .unwrap();
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band >> text:/Move 3 selected tracks to Trash\\?/")
        .unwrap();
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("text:/3 tracks moved to Trash\\./").unwrap();
    app.press("id:dup-read-removed-ids").unwrap();
    app.wait_for(&format!(
        "text:dup removed ids {},{},{}",
        under(ROOT_A, "copies/one.flac"),
        under(ROOT_A, "transcodes/one.aac"),
        under(ROOT_A, "transcodes/one.mp3")
    ))
    .unwrap();
}

#[test]
fn switching_group_scope_or_sort_clears_the_selection_and_confirmation() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    // Switching the Duplicate Group clears both bands.
    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.press("id:duplicate-trash-checked").unwrap();
    app.wait_for("id:duplicate-trash-band").unwrap();
    app.press("id:duplicate-group >> nth=1").unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("id:duplicate-trash-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-stage >> text:/These 2 tracks contain the same recording/")
        .unwrap();

    // Returning to the first group and changing scope clears again.
    app.press("id:duplicate-group >> nth=0").unwrap();
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();
    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.press("id:duplicate-scope").unwrap();
    app.press("role:option[/music-a/]").unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();

    // A sort change clears a fresh selection too.
    app.press("id:duplicate-copy-check >> nth=0").unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.press("id:duplicate-sort").unwrap();
    app.press("role:option[Most wasted space]").unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn clear_selection_empties_the_band_and_leaves_the_group() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    app.press("id:duplicate-tracks >> id:duplicate-copy >> nth=0")
        .unwrap();
    app.wait_for("id:duplicate-checked-band >> text:1 selected")
        .unwrap();
    app.press("id:duplicate-checked-cancel").unwrap();
    app.wait_for_gone("id:duplicate-checked-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:duplicate-stage >> text:Same Song")
        .unwrap();
    assert_eq!(app.screen().count("id:duplicate-copy").unwrap(), 3);
}

#[test]
fn ignore_group_with_undo_and_restore_still_works() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-tracks >> id:duplicate-copy")
        .unwrap();

    // Not a duplicate records all three pairs and removes the group.
    app.press("id:duplicate-ignore-group").unwrap();
    app.press("id:dup-read-ignored").unwrap();
    app.wait_for("text:dup ignored 3").unwrap();
    app.wait_for("text:2 groups").unwrap();
    app.wait_for("id:duplicate-ignore-undo").unwrap();

    // Show ignored restores the row with its ignored tag.
    app.press("id:duplicate-show-ignored").unwrap();
    app.wait_for("text:3 groups").unwrap();
    app.wait_for("id:duplicate-group-ignored").unwrap();

    // Undo deletes the ignore pairs and restores the group.
    app.press("id:duplicate-undo").unwrap();
    app.press("id:dup-read-restored").unwrap();
    app.wait_for("text:dup restored 3").unwrap();
    app.wait_for_gone("id:duplicate-ignore-undo", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn the_pane_shows_phase_progress_and_settled_status() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-pass").unwrap();
    app.press("id:duplicate-pass").unwrap();

    app.press("id:dup-set-running").unwrap();
    app.press("id:dup-serve-progress").unwrap();
    app.wait_for("id:duplicate-pass-phase").unwrap();
    app.wait_for("text:Fingerprinting").unwrap();
    app.wait_for("text:3 of 8").unwrap();

    app.press("id:dup-serve-matching").unwrap();
    app.wait_for("text:Matching").unwrap();

    app.press("id:dup-clear-running").unwrap();
    app.press("id:dup-serve-report").unwrap();
    app.wait_for("id:duplicate-pass-status").unwrap();
    app.wait_for("text:/Fingerprint pass: analyzed 2, skipped 5, failed 0/")
        .unwrap();
}

#[test]
fn the_stage_back_control_returns_to_the_previous_tab() {
    let mut app = Headless::start(desktop()).unwrap();
    open_duplicate_view(&mut app);
    app.wait_for("id:duplicate-back").unwrap();
    app.press("id:duplicate-back").unwrap();
    app.wait_for_gone("id:duplicate-stage", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:track-list").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
}

// --- Secondary probes -----------------------------------------------------

/// A probe with no fingerprint metadata and no edges: an unanalyzed library.
#[component]
fn EmptyDupApp() -> impl IntoElement {
    let scenario = DupScenario::seeded();
    scenario_probe(ScenarioProbe {
        scenario,
        metadata: Vec::new(),
        edges: Vec::new(),
        roots: vec![PathBuf::from(ROOT_A), PathBuf::from(ROOT_B)],
        root_ids: HashMap::new(),
    })
}

#[component]
fn NoFoldersDupApp() -> impl IntoElement {
    let scenario = DupScenario::seeded();
    scenario_probe(ScenarioProbe {
        scenario,
        metadata: Vec::new(),
        edges: Vec::new(),
        roots: Vec::new(),
        root_ids: HashMap::new(),
    })
}

/// Complete coverage over three unique Tracks plus one unreadable Track.
#[component]
fn CompleteEmptyDupApp() -> impl IntoElement {
    let one = track(&under(ROOT_A, "u1.flac"), "Unique One", "Artist", None);
    let two = track(&under(ROOT_A, "u2.flac"), "Unique Two", "Artist", None);
    let three = track(&under(ROOT_A, "u3.flac"), "Unique Three", "Artist", None);
    let failed = track(&under(ROOT_A, "bad.flac"), "Bad File", "Artist", None);
    let ids = vec![
        one.id.clone(),
        two.id.clone(),
        three.id.clone(),
        failed.id.clone(),
    ];
    let metadata = vec![
        meta(&one.id, FingerprintStatus::Ready, true),
        meta(&two.id, FingerprintStatus::Ready, true),
        meta(&three.id, FingerprintStatus::Ready, true),
        meta(&failed.id, FingerprintStatus::Unreadable, false),
    ];
    scenario_probe(ScenarioProbe {
        scenario: DupScenario {
            tracks: vec![one, two, three, failed],
            metadata: metadata.clone(),
            edges: Vec::new(),
            roots: vec![PathBuf::from(ROOT_A)],
            root_ids: HashMap::from([(PathBuf::from(ROOT_A), ids)]),
            fingerprints: DupFingerprints::default(),
            mutations: MockLibraryMutationStore::new(),
        },
        metadata,
        edges: Vec::new(),
        roots: vec![PathBuf::from(ROOT_A)],
        root_ids: HashMap::new(),
    })
}

/// Complete coverage over one too-short Track: analyzed, no group.
#[component]
fn TooShortDupApp() -> impl IntoElement {
    let short = track(&under(ROOT_A, "short.flac"), "Short Clip", "Artist", None);
    let ids = vec![short.id.clone()];
    let metadata = vec![meta(&short.id, FingerprintStatus::TooShort, false)];
    scenario_probe(ScenarioProbe {
        scenario: DupScenario {
            tracks: vec![short],
            metadata: metadata.clone(),
            edges: Vec::new(),
            roots: vec![PathBuf::from(ROOT_A)],
            root_ids: HashMap::from([(PathBuf::from(ROOT_A), ids)]),
            fingerprints: DupFingerprints::default(),
            mutations: MockLibraryMutationStore::new(),
        },
        metadata,
        edges: Vec::new(),
        roots: vec![PathBuf::from(ROOT_A)],
        root_ids: HashMap::new(),
    })
}

/// Partial coverage: two matched-unique Tracks plus two pending Tracks.
#[component]
fn PartialEmptyDupApp() -> impl IntoElement {
    let one = track(&under(ROOT_A, "u1.flac"), "Unique One", "Artist", None);
    let two = track(&under(ROOT_A, "u2.flac"), "Unique Two", "Artist", None);
    let p1 = track(&under(ROOT_A, "p1.flac"), "Pending One", "Artist", None);
    let p2 = track(&under(ROOT_A, "p2.flac"), "Pending Two", "Artist", None);
    let ids = vec![one.id.clone(), two.id.clone(), p1.id.clone(), p2.id.clone()];
    let metadata = vec![
        meta(&one.id, FingerprintStatus::Ready, true),
        meta(&two.id, FingerprintStatus::Ready, true),
    ];
    scenario_probe(ScenarioProbe {
        scenario: DupScenario {
            tracks: vec![one, two, p1, p2],
            metadata: metadata.clone(),
            edges: Vec::new(),
            roots: vec![PathBuf::from(ROOT_A)],
            root_ids: HashMap::from([(PathBuf::from(ROOT_A), ids)]),
            fingerprints: DupFingerprints::default(),
            mutations: MockLibraryMutationStore::new(),
        },
        metadata,
        edges: Vec::new(),
        roots: vec![PathBuf::from(ROOT_A)],
        root_ids: HashMap::new(),
    })
}

struct ScenarioProbe {
    scenario: DupScenario,
    metadata: Vec<FingerprintMetadata>,
    edges: Vec<DuplicateEdge>,
    roots: Vec<PathBuf>,
    root_ids: HashMap<PathBuf, Vec<TrackId>>,
}

fn scenario_probe(probe: ScenarioProbe) -> impl IntoElement {
    let scenario = probe.scenario;
    let library_ids: Vec<TrackId> = scenario.tracks.iter().map(|t| t.id.clone()).collect();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);
    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);
    let library = Arc::new(Mutex::new(LibrarySession::default()));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    {
        let mut library = library.lock_or_recover();
        let mut settings = MockSettingsStore::default();
        for root in &probe.roots {
            library.library_paths.register(root.clone(), &mut settings);
        }
    }
    let library_map: HashMap<TrackId, Track> = scenario
        .tracks
        .iter()
        .map(|t| (t.id.clone(), t.clone()))
        .collect();
    let queries = MockLibraryQueryStore {
        library: library_map,
        flat: scenario.tracks.clone(),
        library_counts: LibraryCounts {
            tracks: scenario.tracks.len(),
            artists: 1,
            albums: 0,
            genres: 0,
        },
        folder_tree_ids_by_root: probe.root_ids,
        ..MockLibraryQueryStore::default()
    };
    let fingerprint_queries = riff_persistence::test_support::StubFingerprintQueryStore::empty()
        .with_metadata(probe.metadata)
        .with_edges(probe.edges);
    let views = SessionViews::new(
        Box::new(queries),
        Box::new(MockPlaylistStore::default()),
        Box::new(fingerprint_queries),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::clone(&library),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        library_mutations: Box::new(scenario.mutations.clone()),
        session_views: views,
        fingerprints: Box::new(scenario.fingerprints.clone()),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);
    let submitted_line = signal(String::new());
    let submitted_out = submitted_line;
    let read = scenario.fingerprints.clone();
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui::shell::install(model))
        .child(
            button()
                .test_id("empty-read-submitted")
                .on_press(move || {
                    submitted_out.set(format!(
                        "empty submitted {}",
                        read.submitted.lock_or_recover().len()
                    ));
                })
                .child(text("read submitted")),
        )
        .child(
            text(move || submitted_line.get())
                .test_id("empty-submitted")
                .into_element(),
        )
}

fn empty_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<EmptyDupApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn no_folders_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<NoFoldersDupApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn complete_empty_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<CompleteEmptyDupApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn partial_empty_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<PartialEmptyDupApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn too_short_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<TooShortDupApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// Switching from the Library stage to Duplicates with the same nav view
/// fields still clears the stage cursor: Space on the newly active tab runs
/// the global transport toggle instead of a stale stage row verb. Duplicates
/// is opened once first so its remembered projection already has rows when
/// the switch lands, leaving the old cursor valid against the new stage.
#[test]
fn switching_from_library_to_duplicates_clears_the_stage_cursor() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    // Populate the Duplicates projection, then return to Library so the
    // next switch finds rows already published for the new stage.
    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.wait_for("id:duplicate-group").unwrap();
    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-row").unwrap();

    // From no cursor: twelve Downs reach the Library rail tab, two Rights
    // enter its pane row then the flat stage's first row.
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();

    app.press("id:rail-tab-duplicates").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("label:Pause")
        .expect("the stage cursor cleared, so Space toggles playback");
}
