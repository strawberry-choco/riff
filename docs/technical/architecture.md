# Architecture

riff is a lightweight, offline-first desktop collection manager and player written in Rust. The frontend renders through the nsh UI stack. It is a Cargo **workspace** with no code-generation step and no plugin system; persistence runs through ordered, checksummed SQLite migrations. The architecture is a **vertical capability split**: the headless backend is divided into crates by capability with a strict, compiler-enforced dependency chain, infrastructure adapters that wrap external crates sit in one dedicated crate at the edge, and a single composition root wires everything together at startup.

This document is the reference for how the workspace is organized, how the crates are allowed to depend on one another, and what belongs where. For the runtime view of the system see [./threading-model.md](./threading-model.md) and [./data-flow.md](./data-flow.md); for the concrete types that flow between layers see [./data-model.md](./data-model.md). The split decision and its rationale are recorded in [ADR 0009](../adr/0009-vertical-crate-split-of-the-backend.md). The nsh rewrite decision is recorded in [ADR 0022](../adr/0022-nsh-ui-stack-replaces-egui.md).

## Overview

The workspace members:

| Crate | Role | Responsibility |
|-------|------|----------------|
| `riff-persistence` | Persistence contract | The stored entities and the Application Store contract (store ports and DTOs, including the fidelity, fingerprint and duplicate-edge DTOs and ports). Pure `std` — no dependencies at all. |
| `riff-library` | Collection capability | Scanning, Session Projections (including duplicate groups and coverage), playlist management, cover resolution and service, acoustic duplicate detection (Fingerprint Pass, blocking, matcher, grouping), library-wide Fidelity pass planning/batching plus targeted Fidelity analysis and in-memory inspection over their ports, the ports it consumes, its error type. |
| `riff-playback` | Playback capability | The Playback Queue, the audio engine, gapless logic, the playback coordinator, the Transport trait, the playback ports, the playback session, and the Up Next read model. |
| `riff-infra` | Adapter crate | Every port implementation and every native/external dependency, so toolchain requirements exist in exactly one place. Includes the SQLite fingerprint and Fidelity store (the `fidelity_stamps` and `fidelity_coverage` reads included), migration 25, migration 26 (the persisted tool-tab layout columns), migration 27 (the `track_fidelity` table and `right_tool_active` scalar) and migration 28 (the `fidelity_pass_after_scan` scalar), auto-vacuum maintenance, the `chromaprint-next` fingerprint adapter, and the Fidelity analyzer, inspector and source-stamp adapters. |
| `riff-backend` | Application API | The Backend Events inbox (typed events and notices), the app-layer application services (including the Fingerprint Pass service, the targeted and library-wide Fidelity Pass service, and the Fidelity inspect service), the library session state, and the Composition Root that owns the worker threads. |
| `riff-gui-nsh` | Frontend | The nsh UI set, the ported design system (`src/theme/`), the platform layer, and the `riff` binary entry point — a thin composition over `riff-backend`. Its only `riff-*` edge is `riff-backend`. |
| `riff-tests` (directory `tests/`) | Integration tests | The single workspace-root integration-test crate (cross-crate integration and the nsh bridge, shell, flow, layout and duplicate-detection UI suites). |
| `riff-arch` (directory `tools/arch`) | Developer tooling | Dev-only architecture gate: one binary wrapping `cargo-strata` (`strata.toml` crate/module rules) and `ast-grep` (`sgconfig.yml` source rules). The only crate allowed to depend on those two tools, and only behind the non-default `tool` feature so ordinary workspace builds never compile them. |

### Dependency chain

```
riff-gui-nsh (frontend, `riff` binary)
    | depends on
    +--> riff-backend (application API + Composition Root)
    |        | depends on all four below
    |        |
    |        |--> riff-infra (adapters + native deps)
    |        |        | depends on all three below
    |        |        v
    |        |--> riff-library -------> riff-persistence
    |        |--> riff-playback ------> riff-persistence
    |        +-----------------------> riff-persistence
    |
    
             | depends on
             v
          


    | depends on
    +--> nsh-core / nsh-base / nsh-engine
    +--> one nsh-platform-* crate per desktop OS
    +--> riff-backend from N3 (no riff-* edge at N1)
```

``riff-gui-nsh` is the only frontend. It points at `riff-backend` and the nsh framework crates, and at no egui crate (ADR 0022).

Read precisely, the edges are:

- `riff-persistence` depends on **nothing** (`std` only).
- `riff-library` and `riff-playback` each depend on `riff-persistence` (plus pure-Rust utilities such as `crossbeam-channel`, `thiserror`, `tracing`, `fastrand`). They are **true siblings with no edge between them** — neither can import a type from the other, and the compiler enforces it.
- `riff-infra` depends on all three (`riff-persistence`, `riff-library`, `riff-playback`) and implements their ports. This is where `rusqlite` (bundled SQLite, a C compiler), `cpal` (platform audio libraries), `symphonia`, `ebur128`, `realfft`, `lofty`, `image`, `walkdir`, `notify`, and `chromaprint-next` live.
- `riff-backend` depends on all four. It is the only crate that names both the slice-defined ports and the concrete `riff-infra` adapters.
- `riff-gui-nsh` depends on `nsh-core`, `nsh-base` and `nsh-engine`, plus one `nsh-platform-*` crate per desktop OS, and on `riff-backend` for the bridge. It names no egui crate and no `riff-gui-*` crate.
- `riff-tests` (directory `tests/`) depends on the backend crates and `riff-gui-nsh` by name so each suite reaches the type it needs directly.
- `riff-arch` (directory `tools/arch`) is dev-only tooling: it depends on `ast-grep` and `cargo-strata` and on no workspace crate. No product crate depends on it or inherits its dependencies (`strata.toml` pins them to the `tooling` layer, and the `tool-deps-only-in-riff-arch` source rule bans naming them elsewhere).

The arrows point inward in the inversion-of-control sense: slices define ports and code against `Box<dyn Port>`; `riff-infra` depends on the slices and implements their traits; runtime control flows slices → adapters while the dependency arrow points adapters → slices.

## Crate Definitions and Membership Criteria

Each crate owns the types and ports it consumes; there is no shared catch-all crate.

### `riff-persistence` — types that cross the persistence boundary

**Membership criterion**: a type belongs here iff it crosses the persistence boundary.

It owns the stored entities (`Track`, `TrackId`, `TrackMetadata`, `Album`, `Artist`, `Playlist`, `PlaylistId`, `SmartPlaylistKind`, `CoverSource`) and `METADATA_VERSION`, the Application Store ports (migrations, settings, playlists, library query, library mutation, fingerprint query, fingerprint mutation, fidelity, store maintenance), and the store DTOs (`Settings`, `ScalarSettings`, `WatchState`, `PlaylistEntry`, `StoreGeneration`, `StoreChanged`, the Lost Gems threshold, the fidelity types `AudioCodec`, `FidelityStatus`, `IntegrityOutcome`, `FidelityFacts`, `TrackFidelity`, and the fingerprint records `FingerprintStatus`, `FingerprintRecord`, `FingerprintMetadata`, `FingerprintWrite`, `StoredFingerprint`, `DuplicateEdge`, `VacuumBytes`) plus the `StoreError` type. It is `std`-only and implements nothing — the SQLite adapter lives in `riff-infra`. The settings port and DTOs live here — not in a capability slice — because ports must sit below the adapter crate and the Application Store is one table family with one generation scheme; this is a contract placement, not a capability claim.

The acoustic duplicate-detection contract lives in `crates/riff-persistence/src/fingerprint.rs` beside the library ports. Fingerprints stay **off** `Track`: `FingerprintMetadata` is the BLOB-free shape selection and coverage read (`FingerprintRecord` carries the compressed BLOB for single-Track inspection; `StoredFingerprint` is the matcher's streaming payload), and `FingerprintQueryStore::fingerprint_generation` is the third session generation beside the Library and Playlist counters. `FingerprintMutationStore` owns the batch writes, the atomic match commit, and `clear_under`; `StoreMaintenance` owns bounded incremental vacuum and the WAL checkpoint.

The Fidelity Passport also lives beside the Track, not on it. `crates/riff-persistence/src/fidelity.rs` owns the shared `AudioCodec`, `FidelityStatus`, `IntegrityOutcome`, `FidelityFacts` and `TrackFidelity` types; the `FidelityStore` port in `store.rs` owns the one-immediate-transaction `upsert_fidelity_batch`, the single-Track `track_fidelity` read, the `fidelity_stamps` and `fidelity_coverage` reads and `fidelity_generation`, and `StoreChanged::Fidelity` carries committed generations. The fidelity generation is independent of the Library generation in both directions. `ScalarSettings` carries the persisted tool layout: `properties_open` is the shared right-pane open flag and `right_tool_active` names the active right tab (`properties` by default), kept as an opaque id the frontend normalizes, plus the Fidelity Pass preference `fidelity_pass_after_scan` (default off).

**A paged listing is read as two reads, not one.** The read seam answers **"give me row *i*"** and, separately, **"how many rows does this listing have"**. Both land on the same `WindowedListProjection` in `riff-library`, which owns the whole paged-listing protocol: the window a row is fetched in, the refetch that happens only when the row leaves the window already in hand, the reuse of rows it already holds, and the total beside them, all at one generation. Nothing else derives a position inside a window — a render site names a row index and receives that row, and it never opens a page to learn a total. The arithmetic this removed was written once per paged read in the seam and re-derived in every render site, where an off-by-one was a rendering bug that only the rendered frame could catch; it is now a seam test failure (`docs/engineering/testing-strategy.md`).

The store's own read shape is unchanged and is a separate fact: each paged listing still declares one `*_page` method on `LibraryQueryStore` (`tracks_page`, `search_page`, `hit_albums_page`, `hit_artists_page`, `artists_page`, `albums_page`, `genres_page`, `artists_in_genre_page`, `artist_albums_in_genre_page`) returning a `Page<T>` — a total and a window taken under **one connection acquisition**, carrying no generation. A seam count read reaches that method asking for **zero** rows, so the total costs no window; the seam takes the total alone and discards nothing it fetched. Everything a cached level needs to decide — observe the generation once, serve while it is current, otherwise load and commit — is `GenerationCache::level` in `levels.rs`, beside the `GenerationCache` primitive it drives. Placement follows the cache primitive's own rule: the two capability crates are siblings with no edge between them, and playback's generation caches adopt the same procedure later.

`METADATA_VERSION` sits beside `TrackMetadata` because it versions that struct's shape, and the scan reads and stamps it through the two Library ports (`LibraryQueryStore::metadata_version`, `LibraryMutationStore::stamp_metadata_version`) rather than through `SettingsStore`: the scan worker holds the Library pair, and a value the app writes on a scan's behalf is not a user preference — it never enters `ScalarSettings` and never renders in Settings, though `app_settings` is where the column physically lives.

**Library Path and relocation contract.** `crates/riff-persistence/src/path_identity.rs` owns the pure `PathIdentityPolicy` bits (`DEFAULT`, `bits`, `from_bits`); `store.rs` owns `LibraryPathKind`, `VolumeIdentitySource`, `LibraryPathRecord`, the `Settings::library_path_records` field, and the relocation DTOs and port (`RelocationRequest`, `PathRewrite`, `RelocationCollision`, `RelocationPreview`, `RelocationPlan`, `RelocationResult`, `RelocationPreviewStore::{preview_relocation, commit_relocation}`). These stay `std`-only contract types.

### `riff-library` — the collection capability

**Membership criterion**: collection use cases and the ports they consume.

It owns the scan-side Track construction and the Library Scan Service (`scan.rs`, `scan_service.rs`), the shared background/interactive `WorkBudget` and `CancelToken` tree (`work_budget.rs`, `cancel_token.rs`), playlist entry validity (`playlist_manager.rs`), cover resolution and the cover service (`cover_resolver.rs`, `cover_service.rs`), acoustic duplicate detection (`duplicate_detection/{blocking,matcher,matching}.rs` — raw-`u32` blocking and matching, no engine code — plus `fingerprint_pass.rs` for selection, typed outcomes, batched commits, coverage, and pass orchestration), the Library Session Projections (`projection/` — one module per projection: browsing, counts, duplicates, folders, genres, hits, playlists, smart, and the generic `windowed_list` every paged read is built on, whose `row` and `count` are the seam's two reads and which owns the window alignment, the refetch decision, and the window-start arithmetic behind them; `duplicates.rs` builds verified Duplicate Groups as maximal cliques over BLOB-free fingerprint metadata and verified edges, cached by the fingerprint and Library generations), the ports it consumes (`traits.rs`: `MetadataReader`, `MetadataWriter` with the `TagEdit` DTO, `CoverLoader` with the decoded-image DTO, `FilesystemWatch`, `AudioFingerprinter` with `TrackFingerprint` and `FingerprintOutcome`), its own `LibraryError` type, and re-exports of the store contract from `riff-persistence`. Fidelity use cases and ports sit beside them: `app/fidelity.rs` owns `FIDELITY_ANALYSIS_VERSION`; `app/fidelity_pass.rs` owns `FidelityCommand::{Track, LibraryWide}`, `FidelityReport` and `FidelityPass` (targeted analysis overwriting the Track's Passport; library-wide planning over `all_track_ids` and `fidelity_stamps` with a fresh-Track skip, path-ordered ~10-Track batches, cancellation at Track and flush boundaries, and stored `Failed` rows on decode/stamp failures; no row for a missing Track); and `infra/ports.rs` declares `FidelityAnalyzer` (`TrackAnalysis`), `FidelitySourceStamps` (`SourceStamp`) and `FidelityInspector` (`Spectrogram`, `TrackInspection`), re-exported through `app/traits.rs`. `LibraryError::Fidelity` carries decode, inspection and metadata failures with the path and reason. It has no edge to `riff-playback`, no native dependencies, and never names `chromaprint-next` (or its library name `chromaprint`), `symphonia`, `ebur128`, or `realfft`: the matcher scores the raw `u32` sequence the `AudioFingerprinter` port hands back, the analyzer measures through `FidelityAnalyzer`, and the inspector draws its grid through `FidelityInspector`.

**Volume observation, path identity and root gating.** `crates/riff-library/src/domain/path_identity.rs` re-exports `PathIdentityPolicy` and owns the pure comparison rules (`path_key`, `key_prefix_range`, `key_is_within`, `is_within`, `relocate_raw_path`); `domain/volume.rs` owns `VolumeKind`, `VolumeIdentity`, `ObservedVolume`, `VolumeSnapshot`, `VolumeChangeEvent` and re-exports `LibraryPathKind` / `VolumeIdentitySource`. `infra/ports.rs` declares `VolumeObserver` (implemented by platform adapters and `test_support::FakeVolumeObserver`) and `RootAvailability` (with `AlwaysAvailable` and the test closure adapter). The scan service and ReplayGain, Fingerprint and Fidelity passes consult `RootAvailability` to skip an unavailable root's Tracks without reporting analysis failures or committing a zero-file scan as success.

### `riff-playback` — the playback capability

**Membership criterion**: playback use cases and the ports they consume.

It owns the Playback Queue and repeat mode (`domain/queue.rs`), the playback command/update/state/position types, the playback session (`PlaybackSession` — the half of the former `AppState` the engine, coordinator, and transport touch), its ports (`infra/ports.rs`: `AudioDecoder`, `DecoderFactory`, `AudioOutput`, `AudioFormatInfo`), its own `PlaybackError` type, the pure-Rust audio engine (`infra/audio_engine.rs` — decode scheduling and gapless handoff over the port traits, no codec code), gapless eligibility and frame/duration math (`gapless.rs`), the playback coordinator (`playback_coordinator.rs` — commits play history for the finished track, then asks `domain/continuation.rs`, the pure arbiter of queue continuation, for the answer; the engine asks the same arbiter for a listener's skip), the `Transport` trait with `ChannelTransport` (`transport.rs` — the adapter owns the intent→command mapping, seek clamping, and effective-volume math), and the Up Next / playback read model (`projection.rs` — a Session Projection that reads the Playback Queue, placed here so the library slice never imports a playback type).

### `riff-infra` — every port implementation and every native dependency

**Membership rule**: an item belongs here iff it implements a port defined in another crate or wraps a native/external dependency — nothing else.

Concretely: the SQLite Application Store (`store/`: `SqliteStore`, migrations including migration 25's `track_fingerprints` and `duplicate_edges`, migration 27's `track_fidelity` table plus `right_tool_active` scalar, and migration 28's `fidelity_pass_after_scan` scalar, corruption recovery, `fingerprints.rs` for the fingerprint store ports and `clear_under`, `fidelity.rs` for `FidelityStore`'s batch write, Track read, `fidelity_stamps` and `fidelity_coverage` reads and generation, incremental auto-vacuum conversion and bounded `StoreMaintenance` maintenance, plus `StorePlaybackLibrary` — the store's read side narrowed to the Audio Engine's two queries, a named adapter rather than a blanket impl so the port stays fakeable, ADR 0012), the symphonia decoder and cpal output (`audio/`), the Fidelity analyzer (`audio/fidelity_analyzer.rs`: `SymphoniaFidelityAnalyzer` behind `FidelityAnalyzer`, decoding once through symphonia with `ebur128` loudness/peak metering and a streamed `realfft` STFT, never writing files, tags or the store), the Fidelity inspector (`audio/fidelity_inspector.rs`: `SymphoniaFidelityInspector` behind `FidelityInspector`, producing the bounded at-most-1024×256 grid and 120-bin short-term loudness histogram without writing anything), the `chromaprint-next` fingerprint adapter (`audio/fingerprinter.rs`: `ChromaprintFingerprinter` behind `AudioFingerprinter`, with `CURRENT_ALGORITHM_VERSION` derived from `Algorithm::Test2` and compressed raw BLOBs), the lofty metadata reader/writer and image cover loader (`media/`), and the walkdir scanner, notify watcher and Fidelity source-stamp reader (`filesystem/source_stamp.rs`: `FileSourceStamps` behind `FidelitySourceStamps`). This crate is the **only** one that names `chromaprint-next` / `chromaprint`. The reason is isolation: bundled SQLite needs a C compiler and cpal needs platform audio libraries (ALSA on Linux), so keeping adapters out of the slices is what makes the slices pure Rust and testable anywhere. The crate preserves clean internal module seams (store / audio / media / filesystem) so it can be split further later without redesign if compile times ever demand it.

**Volume adapters, path keys and relocation store.** `crates/riff-infra/src/filesystem/volumes/` implements `SystemVolumeObserver` with platform leaves (`windows.rs` volume GUID paths, `macos.rs` filesystem UUIDs, `linux.rs` by-uuid and label fallback), pure conversion helpers, and neutral change diffing; `store/migrations.rs` migration 30 adds `library_path_records`, `tracks.path_key` and `idx_tracks_path_key`; `store/sqlite.rs` computes and recomputes path keys and runs folder, subtree, fingerprint-clear and removal reads through the indexed policy-key predicate; and `store/relocation.rs` implements `preview_relocation` and the single-transaction `commit_relocation` rewrite.

### `riff-backend` — the application API

**Membership criterion**: the frontend-facing event surface, the app-layer application services, and the one place that knows both ports and adapters.

It owns the Backend Events inbox (`events.rs` — the `BackendEvent` enum, notices with source and severity, the coalesced `LibraryChanged` and `FidelityChanged` generations, and the two inputs that feed it: recorded transport commands and the store's `StoreChanged` stream), the app-layer application services (the Session Views read seam `views.rs`, which takes the Library query, Playlist, Fingerprint query and Fidelity query ports and exposes `duplicate_groups`/`duplicate_coverage` and the `track_fidelity`/`fidelity_coverage` reads with the `TrackFidelityRead` DTO cached on the Fidelity and Library generations; the Tag Edit service `tag_edit_service.rs`; the Fingerprint Pass service `fingerprint_service.rs` with the `Fingerprints` front end, `FingerprintCommand::{RunPass, ClearAnalysis { root }}`, `ClearReport`, and the serial worker; the targeted and library-wide Fidelity Pass service `fidelity_service.rs` with the `FidelityService` front end (`submit`, `cancel`, `is_running`, `poll`, `poll_progress`) implemented by `FidelityPassService`, `FidelityServicePorts` over the analyzer, source stamps, Library query port and `FidelityStore`, and the serial `FidelityPassWorker`; the Fidelity inspect service `fidelity_inspect_service.rs` with the `FidelityInspectService` front end implemented by `FidelityInspectHandle` and the latest-request-wins `FidelityInspectWorker`, one pending Track at a time, returning `FidelityInspectResult` tagged with the Track id and never writing the store; and the Library Path module `library_paths.rs`, which owns each root's live filesystem watcher and its deferred-rescan ledger), the library half of the session state (`state.rs`: `LibrarySession`, `ViewMode`, `BrowseMode`, `LibraryStatus`, `UiFlags` — the playback half lives in `riff-playback`; `UiFlags` carries the persisted tool layout including `right_tool_active` and the shared `properties_open`), the Composition Root (`composition.rs`: `AppRuntime::spawn` opens the Application Store, constructs every real adapter — including the `SymphoniaFidelityAnalyzer`, `SymphoniaFidelityInspector` and `FileSourceStamps` adapters — mints the one shared `WorkBudget` and root `CancelToken`, wires the adapters and the shared budget and cancellation tree into the slice-defined ports, installs the filesystem watcher into the session's Library Path module for its lifetime, drops it at shutdown, and spawns the worker threads; `AppRuntime` exposes the `fidelity` and `fidelity_inspect` service front ends and `RuntimeLifecycle` joins every worker), and the re-export surface that keeps historical `riff_backend::…` import paths resolving for the frontend and the test suite. The crate carries no native dependencies of its own and no UI crate dependencies.

**Library Path state, availability and relocation flow.** `app/library_paths.rs` owns the record-backed `LibraryPaths` module, the pure availability decision (`Availability::{Available, Unavailable, RelocationPending, Conflict}`, `availability_for`, `evaluate_availability`), the Locate / Path Type / Forget actions, relocation preview/confirm orchestration and its concurrent-work gate, and `LibraryRootAvailability` implementing `RootAvailability` over the live `LibrarySession`. `app/state.rs` carries the extended `LibraryStatus` states (`Offline`, `PendingRelocation`, `Conflict`, `Failed`). The Composition Root constructs `SystemVolumeObserver`, applies the launch snapshot, and spawns the volume-observer poll worker that applies changed snapshots under the library-session lock.

### `riff-gui-nsh` — the frontend

**Membership criterion**: rendering, input, and platform integration on the nsh UI stack.

It owns the `riff` binary and the nsh UI set that binary mounts: `src/theme/` (the ported palette, tokens, fonts and icons), `src/bridge/` (the `AppRuntime` owner and the one signal writer, the pump, which polls the Fingerprint Pass/clear outcomes, the Fidelity Pass progress/status, and the Fidelity analysis and inspect workers, keeps `fidelity_revision` and the bounded spectrogram/histogram scene in `bridge/fidelity.rs`, and reads the duplicate projection only while the Duplicates tab is active or Settings → Library is showing), `src/model.rs` (the view vocabulary, including `LeftTab`, `RightTab` (Properties then Fidelity) and `DuplicateView`), `src/shell/` (the titlebar — brand, search, `?` shortcuts and the caption region only — the 40px left tool rail `tool_tabs.rs`, the foldable 280px left tool panes built by `sidebar.rs`, the 40px right tool rail with its two fixed-order tabs and the shared 300px right pane dispatch with the Properties `FIDELITY` section in `screens/inspector.rs`, the player bar, layout and the keyboard map), `src/screens/` (library, Properties and tag editor, the Fidelity pane in `screens/fidelity.rs`, smart lists, playlists, queue, Now Playing, Duplicates as the split pane/stage tool in `duplicate_tracks.rs`, Settings as the fifth left tab with its five pages in the pane and the selected page in the stage, and the Settings → Library Duplicate detection card and per-path Clear analysis data), `src/components/`, `src/menus/` (including the Track menu's `Analyze Fidelity` and `Inspect Fidelity` items) and `src/platform/`. The tool layout persists through migration 26's three left-tool scalars and `properties_open` plus migration 27's `right_tool_active` — `left_tool_order`, `left_tool_active`, `left_tool_open` (default open), `properties_open` (default folded, shared as the right pane's open state) and `right_tool_active` (default `properties`) — owned as opaque strings/flags by the frontend and committed through the existing Preferences frame-end diff; the frontend normalizes the stored order and ids (unknown/duplicate left tab ids dropped, missing left tabs appended in default order, an unknown right tab falling back to Properties). `src/shell/focus.rs` carries the one traversal cursor across Chrome, Left Rail, Left Pane rows, Stage, Right Rail (Properties then Fidelity) and Queue. The UI test seams stay the headless production shell over mock ports (`tests/nsh_*_tests.rs`) and the real SQLite `Store` integration tests in `riff-infra/tests/store_tests.rs` (which cover migrations 26 and 27 and the scalar round-trip); there is no PNG comparator in the nsh suite, and layout/style baselines are asserted through `nsh_layout_tests.rs`'s laid-out boxes and palette styles. A `riff-gui-nsh` manifest that gains an egui token, a `riff-*` token other than `riff-backend`, or a `[profile.*]` table fails the scaffold test.

**Settings Library Path surface.** `crates/riff-gui-nsh/src/screens/settings/library.rs` and `model.rs` render the record-backed rows: readable readiness sentences (`Vacation Drive · not connected`, `connected at a different path`), Path Type control with advisory suggestion, Forget / Locate / Diagnostics / Remove actions, observed-volume Locate chooser, and the relocation preview band (old/new roots, identity, policy, counts, missing files, collisions, disabled reason, Confirm and Cancel). The frontend owns only wording and interaction; it never decides availability or writes Store rows directly.

## Dependency Rules

The executable form of these rules lives in two files: [`strata.toml`](../../strata.toml) enforces the crate graph, per-crate external allowlists, and the `domain`/`app`/`theme` module boundaries, while [`sgconfig.yml`](../../sgconfig.yml) with [`rules/`](../../rules/) and [`rule-tests/`](../../rule-tests/) enforces the source-level bans. Both run through one binary: `cargo install --path tools/arch --locked --features tool` once, then `riff-arch check` (it also runs the rule fixtures first). The tool's dependencies sit behind that `tool` feature, so ordinary workspace builds never compile them; only installing or explicitly building `riff-arch` (and the CI `architecture` job) does. The validation checklist below explains the intent behind both.

The core rule is that **dependencies follow the chain above and nothing bypasses it**. Specific rules:

- `riff-persistence` has zero dependencies — not even `serde`. It performs no I/O.
- `riff-library` and `riff-playback` depend only on `riff-persistence` and pure-Rust utilities. They never name a concrete adapter, never import from each other, and never import `egui`, `rusqlite`, `symphonia`, `cpal`, `ebur128`, `realfft`, `lofty`, `image`, or the fingerprint engine (`chromaprint-next`, whose Rust library name is `chromaprint`).
- Each slice defines the port traits for every external dependency it has, and `riff-infra` implements them. A slice never names a concrete adapter type. The fingerprint engine stays behind `AudioFingerprinter` in `riff-infra`; `riff-library` owns the blocking, matcher, and grouping over raw `u32` sequences and the compressed BLOBs, never the engine crate. The Fidelity analyzer, inspector and source-stamp reader stay behind `FidelityAnalyzer`, `FidelityInspector` and `FidelitySourceStamps`; `riff-library` owns the targeted and library-wide pass and the grid/histogram contracts without naming symphonia, `ebur128` or `realfft`.
- `riff-infra` implements slice-defined ports; it contains no business logic (no play-order or shuffle decisions, no scan policy, no matcher thresholds).
- `riff-backend` is the only place that names both a port and its concrete implementation (`composition.rs`). Concrete adapters are not re-exported to the frontend.
- `riff-gui-nsh` names no egui crate and no `riff-gui-*` crate; the theme is ported, not shared. Its only permitted `riff-*` edge is `riff-backend`. A scaffold test fails the build on any other `riff-*` token, any egui token, or a `[profile.*]` table in its manifest.

Inside each slice, the historical layering is preserved as module convention: `domain/` (pure types and logic), `app/` (use cases, session state, projections), `infra/` (port traits the adapter crate implements). What the split added is compiler enforcement of the boundaries *between* capabilities.

### Data crossing boundaries

- **Persistence contract to slices**: owned stored entities and DTOs (`Track`, `TrackId`, `Settings`, `LibraryPathRecord`, `LibraryPathKind`, `VolumeIdentitySource`, `PathIdentityPolicy`, `PlaylistEntry`, `FingerprintMetadata`, `DuplicateEdge`, `FidelityFacts`, `TrackFidelity`, and the relocation DTOs `RelocationRequest`, `PathRewrite`, `RelocationCollision`, `RelocationPreview`, `RelocationPlan`, `RelocationResult`).
- **Slices to infrastructure (volume and gating)**: `VolumeObserver::{snapshot, poll_changes}` returning neutral `VolumeSnapshot` / `VolumeChangeEvent` values (never native handles) and `RootAvailability::is_path_available(&Path)` returning whether a worker may scan or analyse that root.
- **Slices to infrastructure**: trait method calls passing owned data or immutable references (for example `MetadataReader::read_all(&self, path: &Path)`, `AudioFingerprinter::fingerprint_track(&self, path: &Path)` returning raw sub-fingerprints and compressed bytes, `FidelityAnalyzer::analyze_track(&self, path: &Path)` returning `TrackAnalysis`, `FidelityInspector::inspect_track(&self, id: &TrackId)` returning `TrackInspection`, or `FidelitySourceStamps::stamp(&self, path: &Path)` returning `SourceStamp` — never an engine type). `ThreadQos::apply(ThreadQosClass)` requests the calling thread's OS scheduling class (`Normal` or `Background`) and returns nothing: it is advisory, never fails work, and the production `SystemThreadQos` lives in `riff-infra`. The shared `WorkBudget` carries the port (`NoopThreadQos` by default) and only dedicated background workers and the Fingerprint match phase call it.
- **Infrastructure to slices**: results returned through trait methods. Infrastructure never holds a reference to application state.
- **Backend to frontend**: the `AppRuntime` handles — the two session mutexes, the event inbox, the transports, the service front ends, and the store port views — plus channel messages drained by the UI each frame.

## Boundary Rules

### Synchronous calls, channels, and shared state

Three communication mechanisms are used, each for a different kind of interaction:

- **Synchronous calls** for fast, deterministic operations: queue manipulation, library queries, state reads, and `RootAvailability::is_path_available` (a side-effect-free lookup that locks the Library Session only for the availability check).
- **Volume observation:** the volume-observer poll worker takes the library-session lock to apply one fresh snapshot to `LibraryPaths`; platform adapters return neutral observed facts only. Availability decisions write no Store rows and start no scans; a watcher start/stop follows the decision.
- **Channels** (`crossbeam_channel::unbounded`) for all cross-thread communication: UI/tray to audio engine, engine to playback coordinator, scan service to worker, watcher events to the Library Path module, tag-edit and cover request/response pairs, Fingerprint Pass commands and polled outcomes, Fidelity Pass commands (targeted and library-wide) and polled reports, Fidelity inspect requests and results, store change notifications to the event inbox.
- **Shared state** for read-heavy concurrent access: `Arc<Mutex<PlaybackSession>>` and `Arc<Mutex<LibrarySession>>` (the split of the former single `AppState`, each behind its own mutex), plus `Arc<Mutex<BackendEvents>>`. The audio ring buffer between the decode loop and the cpal callback lives inside `riff-infra`'s output adapter and is not part of the application surface. The scan, ReplayGain, Fidelity, Fingerprint, and Fidelity inspect workers additionally share one `WorkBudget` and one root `CancelToken` tree (both in `riff-library`), which bound background and interactive permits and propagate cancellation without being session mutexes. The Fidelity pane's one bounded grid/RGBA frame pair lives in the frontend model on the engine thread, never in a backend cell or the cover cache.

### Manual dependency injection

There is no DI container. `composition.rs` performs manual constructor injection: it builds the concrete adapters and passes them — boxed as trait objects where appropriate — into the services and engine that need them. The `CoverResolver`, for example, is constructed over a `MetadataReader` and a `CoverLoader` port; it never knows those are backed by lofty and the `image` crate. No file outside the Composition Root constructs an adapter.

### Thread boundaries

- The `riff` binary's UI and backend workers share one process; nsh runs the reactive graph and every signal on the engine thread, and the backend's worker threads never touch a signal.
- Audio decoding runs on a dedicated audio engine thread; the Playback Coordinator runs on its own thread.
- Library scanning, filesystem-watch event processing, volume-observer polling, tag editing, cover decoding, ReplayGain measurement, the Fingerprint Pass (extraction, blocking, and matching), targeted and library-wide Fidelity analysis, and Fidelity inspection (latest-request-wins, no store writes, interactive-reserve permit only) each run on dedicated worker threads — all spawned by the Composition Root in `riff-backend`, not by the frontend.
- Root availability is the scan and analysis workers' read across the slice boundary: they ask `RootAvailability` before touching a root or durable batch and never hold the Library Session lock across their own work; the filesystem-event forwarder collects roots under that lock and requests the scans only after dropping it.
- The cpal callback runs on an OS-owned real-time audio thread.

All thread-to-thread communication uses `crossbeam_channel`. See [./threading-model.md](./threading-model.md) for the full thread inventory and constraints.

### Unsafe code

`unsafe_code` is `deny` at the workspace level (`[workspace.lints.rust]`), and the four capability crates (`riff-persistence`, `riff-library`, `riff-playback`, `riff-backend`) plus `riff-gui-nsh` also carry `#![forbid(unsafe_code)]` at their root, which `strata.toml` enforces; `riff-tests` and `tools/arch` inherit the deny only. `riff-infra` is the one crate allowed `unsafe`, because two native leaves cannot be written without it: the Win32 volume observer (`filesystem/volumes/windows.rs`, `#[cfg(target_os = "windows")] mod native`, with a module-scoped `#![allow(unsafe_code)]`) and the `perf` example's process-resource capture (`examples/perf/resources.rs`, with a file-scoped `#![allow(unsafe_code)]`). Both allows are scoped to their leaf on purpose; `unsafe-ratchet.json` pins `riff-infra`'s counted `unsafe` sites in `src/` at 10, so the Win32 leaf can neither grow nor shrink without an explicit ratchet edit. New `unsafe` belongs in neither crate unless a port cannot express the OS call.

### Error propagation

- Errors are typed per owner: `StoreError` in `riff-persistence`, `LibraryError` in `riff-library`, `PlaybackError` in `riff-playback` — each defined with `thiserror`, string-based so adapters can map into whichever port's error they answer. Fidelity decode, metadata and inspection failures are `LibraryError::Fidelity` carrying the path and reason; the targeted pass stores a `Failed` Passport row with that reason instead of propagating it to the UI.
- Infrastructure maps external crate errors into the owning port's error at the adapter boundary, so crate-specific error types never leak above `riff-infra`.
- Playback failures surface to the session as typed notices through the event inbox's notice channel (source + severity), not as a cross-slice state write.
- The UI displays user-friendly messages and never panics on a recoverable error.
- Mutex access uses the `MutexExt::lock_or_recover` helper, defined once in `riff-persistence/src/sync.rs` and re-exported by `riff-backend`, which recovers a poisoned lock instead of panicking, so a panic on one thread does not cascade into every other thread that shares a session mutex.

## Validation Checklist

Use this checklist when adding or reviewing a component:

- [ ] **Crate placement**: each module is in the crate whose membership criterion it satisfies (see above), and in the conventional `domain/`/`app/`/`infra/` layer for its responsibility.
- [ ] **Dependency direction**: the crate's `Cargo.toml` gains no edge that violates the chain. The slices never gain a dependency on `riff-infra`, on each other, or on any native crate (including `chromaprint-next`, `ebur128` and `realfft`, which only `riff-infra` may name).
- [ ] **Trait abstraction**: every external dependency of a slice crosses a port trait defined in that slice and is implemented in `riff-infra`.
- [ ] **Purity**: `riff-persistence` builds with no dependencies; the slices stay pure Rust. If a change needs a C compiler or platform audio libraries, it belongs in `riff-infra`.
- [ ] **Thread safety**: shared state between threads is synchronized with `Arc<Mutex<_>>` (one mutex per session — never nested), and cross-thread communication uses channels.
- [ ] **Error handling**: errors are owned by the crate that raises them; `riff-infra` maps external errors into the owning port's error; the UI shows user-friendly messages.
- [ ] **No UI in logic**: UI code lives only in `riff-gui-nsh`, and there is no audio decoding there. `riff-gui-nsh` names no egui crate at all.
- [ ] **Composition root**: only `riff-backend/src/composition.rs` constructs and wires infrastructure; no other file calls `::new()` on a concrete adapter and injects it across a boundary.

## Anti-Patterns

- **Native crates in a slice**: a `Cargo.toml` of `riff-library` or `riff-playback` gains `rusqlite`, `cpal`, `symphonia`, `ebur128`, `realfft`, `lofty`, `image`, or `chromaprint-next`. Move the code to `riff-infra` behind a port.
- **Fingerprint engine in a slice**: `riff-library` names the `chromaprint` library type or engine configuration instead of scoring the raw `u32` sequence behind `AudioFingerprinter`. The engine stays in `riff-infra`'s adapter; the matcher thresholds and blocking live in `riff-library`.
- **A slice imports the other slice**: `riff-library` code touches a `riff-playback` type (or vice versa). Move the shared type down into `riff-persistence`, or move the code into `riff-backend`.
- **An egui dependency in the frontend**: `riff-gui-nsh` gains an `egui` or `egui_*` dependency, or a `riff-*` dependency other than `riff-backend`. The scaffold test fails the build.
- **Second composition root**: a file other than `composition.rs` calls `SymphoniaDecoder::new()` (or any concrete adapter constructor) and injects it across a boundary. Route the wiring through the Composition Root.
- **UI thread blocking**: a `riff-gui-nsh` handler performs scanning, image decoding or audio analysis synchronously. Move it to a worker thread and use a channel.
- **Callback spaghetti**: an audio callback calls UI methods directly. Use channels for all thread-to-thread communication; never call UI code from a non-UI thread.
- **Stringly typed errors**: errors passed as bare `String` across a port. Use the owning crate's typed error enum so callers can match on variants.

## Ambiguity Signals

These are decisions with more than one defensible answer. Surface them explicitly rather than choosing silently:

- **Where the app-layer services belong.** The Session Views seam, Tag Edit service, and Library Path module live in `riff-backend` because they orchestrate the event surface the frontend renders; the use cases and ports beneath them live in `riff-library`. The Library Path module owns the live watcher and the rescan ledger, while the Composition Root constructs, installs, and drops that watcher. If a service ever needs to serve a non-frontend consumer, moving it into its slice is the considered step.
- **Where cover caching belongs.** The decoded-cover map lives in `riff-gui-nsh`'s model (bounded by `COVER_VIEWS_CAP` and the RGBA byte budget) and the decision half in `bridge/covers.rs`. If the policy ever becomes a business rule, it may warrant a home in a slice.
- **Shared state versus message passing for playback position.** Position flows as a `PlaybackUpdate::PositionChanged` channel message rather than a shared atomic. The channel approach is more explicit and easier to trace; an atomic would be marginally faster.
- **Recovery from corrupted files.** Whether the decoder should skip a bad frame and continue or stop playback is a product decision with valid arguments on both sides.
- **Library index structure.** The Application Store is the single implementation of collection semantics: tracks, albums, and artists live in SQLite, and every view reads them through Session Projections over store queries or direct port calls. There is no second in-memory copy to keep consistent; if a future feature needs a different index shape, the decision is which store query (and projection) serves it.

## Error Handling Patterns

- **Per-owner error types**: `riff_persistence::errors::StoreError` (store/invalid-operation failures), `riff_library::app::errors::LibraryError` (metadata read/write, cover load, scan, I/O, track lookup), and `riff_playback::app::errors::PlaybackError` (decode, audio output) — all `thiserror`-derived and `Clone`, variants carrying a `String` message.
- **Infrastructure mapping**: each adapter in `riff-infra` converts its crate's error type into the appropriate owning port's error at the boundary, typically with `map_err`, so external error types never cross above the adapter crate.
- **Typed notices for playback failures**: the Playback Coordinator sends pre-formatted failure messages over the notice channel; BackendEvents stamps them with playback source and error severity. No slice ever writes into another slice's session state.
- **UI display**: the frontend matches on results and shows brief, user-facing messages. Technical detail goes to the log, not the screen.
- **Logging**: the `tracing` crate provides structured logging, initialized in `riff-gui-nsh/src/main.rs` via `tracing_subscriber::fmt::init()`. That installs the `log` bridge through `tracing-subscriber`'s default `tracing-log` feature, so nsh's `log` records surface through the same subscriber. A second `LogTracer::init()` panics at startup. Use ERROR for failures, WARN for recoverable issues (for example, a failed store write or a failed cover decode), INFO for notable state changes, and DEBUG for detailed tracing.
- **Lock poisoning**: `MutexExt::lock_or_recover` recovers from a poisoned mutex instead of panicking, so an isolated thread panic does not take down the whole application.

## See also

- [./threading-model.md](./threading-model.md) — threads, channels, shared state, and real-time constraints.
- [./data-flow.md](./data-flow.md) — step-by-step sequences for playback, scanning, and cover resolution.
- [./data-model.md](./data-model.md) — the entities, the two session structs, the store ports, and the port traits.
- [ADR 0009](../adr/0009-vertical-crate-split-of-the-backend.md) — the crate-split decision and its consequences.
- [ADR 0022](../adr/0022-nsh-ui-stack-replaces-egui.md) — the nsh rewrite decision, the parallel-binary window, and the N15 flip that deleted the egui crates.
- [ADR 0023](../adr/0023-acoustic-duplicate-detection.md) — the acoustic duplicate-detection decision: the `chromaprint-next` engine and its LGPL compliance plan, Gate 0 thresholds and transient blocking, migration 25's derived fingerprint tables, auto-vacuum reclaim, and the rejected alternatives.
