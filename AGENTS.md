# riff — Collection Manager & Player (Rust)

A lightweight, offline-first desktop collection manager and player for large local audio libraries. A Cargo workspace of seventeen members: five backend capability crates, the shared `riff-load-balancer` coordination crate beneath them, one translations crate, eight frontend crates on the nsh UI stack (the app, the console library, the view vocabulary, the bridge, the shell, the View surfaces, the ported design system crate and the presentation primitives), an integration-test crate, and the dev-only architecture-tool crate (`tools/arch`). The `riff` binary renders through nsh (ADR 0022). See `docs/technical/architecture.md` for the split.

## Quick Start

```bash
cargo run                          # dev build of the `riff` binary (opt-level=1)
cargo build --release              # LTO, stripped, optimized release
cargo check --workspace            # fast type-check without codegen
cargo install --path tools/arch --locked --features tool  # optional, once: riff-arch bundles strata + ast-grep
riff-arch check                    # optional local gate: fixtures + source rules + crate/module boundaries
cargo install cargo-delta --locked  # required by the pre-commit hook: diff-scoped clippy/test
git config core.hooksPath .githooks  # wire the git hooks (CI is the real gate)
```

No codegen step, no migrations to run by hand. The `riff` binary builds with no feature flags to pass: its one default-on feature, `dev-env`, is what keeps a development run off the production data, and release builds pass `--no-default-features`. The nsh platform crates carry a trimmed feature list (`shader` and `svg`), single-sourced in the root manifest (ADR 0022).

## Architecture

A vertical capability split with a strict, compiler-enforced dependency chain (full reference in `docs/technical/architecture.md`; decision records in `docs/adr/0009-vertical-crate-split-of-the-backend.md`, `docs/adr/0018-gui-widgetry-splits-into-theme-and-component-crates.md` and `docs/adr/0022-nsh-ui-stack-replaces-egui.md`):

```
riff-gui (frontend app crate, `riff` binary)
    -> riff-backend (application API + Composition Root)
        -> riff-infra (adapters + native deps)
            -> riff-library / riff-playback -> riff-persistence
            -> riff-load-balancer -> riff-persistence
        -> riff-library / riff-playback / riff-load-balancer
    -> riff-i18n (compiled translation dictionaries; no riff-* edge)
    -> riff-cli (console library; no nsh UI-stack edge)
    -> riff-gui-model (view vocabulary; backend + i18n + theme)
    -> riff-gui-theme (ported design system; no riff-* edge)
    -> riff-gui-components (presentation primitives; theme crate + contract crate)
    -> riff-gui-bridge (pump, menus, shortcuts, intent registry)
    -> riff-gui-shell (chrome, traversal contracts)
    -> riff-gui-screens (the View surfaces)
    -> nsh-core / nsh-base / nsh-engine, one nsh-platform-* crate per OS
```

Each crate's contents and membership criterion, one line each; `docs/technical/architecture.md#crate-definitions-and-membership-criteria` is the full reference.

- **`riff-persistence`** — types that cross the persistence boundary, and shared `std`-only utilities that belong to no single capability; the standing case is `MutexExt` (poison recovery), defined once in `riff-persistence/src/sync.rs` and re-exported as `riff_backend::app::MutexExt`.
- **`riff-load-balancer`** — background-load policy, work admission and scheduling, shared work cancellation, and the load/QoS ports those consume, independent of any collection or playback capability: `LoadProfile`/`LoadSample` and the pressure policy, `WorkBudget`/`WorkPermit`/`PermitError`, `run_ordered_parallel` with `RunControl`/`WorkPause`/`OrderedRunOutcome`, the `CancelToken` tree, `LoadCoordinator` with its monitor worker helper, and the `LoadMonitor`/`ThreadQos` ports with `NoopThreadQos` and the `RecordingThreadQos` test fake. A shared coordination primitive below the slices, not a sixth capability slice: it depends on `riff-persistence` plus `crossbeam-channel` and `tracing` only, carries no native dependencies, and no capability crate's code flows back into it.
- **`riff-library`** — the collection capability: collection use cases and the ports they consume. Sibling of `riff-playback` — no edge between them.
- **`riff-playback`** — the playback capability: playback use cases and the ports they consume.
- **`riff-infra`** — an item belongs here iff it implements a port defined in another crate or wraps a native/external dependency — nothing else.
- **`riff-backend`** — the frontend-facing event surface, the app-layer application services, and the one place that knows both ports and adapters (the Composition Root).
- **`riff-i18n`** — the compiled translation dictionaries and locale plumbing handed to nsh at startup; it depends on no `riff-*` crate, and the frontend crates that render copy (`riff-cli`, `riff-gui-model`, `riff-gui-bridge`, `riff-gui-shell`) are its only dependents.
- **`riff-gui-theme`** — the ported design system on nsh: the palette, tokens, type roles, motion, fonts, icons, brand mark and `theme_tokens()`. It depends on no `riff-*` crate.
- **`riff-gui-components`** — the state-free presentation primitives on nsh: the time readout, the empty state, the text button, the cover tile, the track row and the sort header. Its `riff-*` edges are `riff-gui-theme` and the shared contract crate `riff-persistence` (for `RequestedSize` and `TrackSort`).
- **`riff-cli`** — the one-shot console front end of the `riff` binary: the noun-verb grammar (`clap`), the human/JSON report (`serde_json`), the keyed sentences and one module per noun. It names no nsh UI-stack crate; `riff_cli::run(args, riff_gui::cli_store_path)` takes the store-location resolver as a parameter. Its `riff-*` edges are `riff-backend` and `riff-i18n`.
- **`riff-gui-model`** — the view vocabulary: the view types (`LeftTab`, `RightTab`, `DuplicateView`, …), the translation helpers (`tr`/`tr_args`/`tr_plural`), the intent enums (`RowVerb`, `TrackMenuIntent`, `QueueRowIntent`, `PlatformIntent`) and the Smart Playlist draft vocabulary. Its `riff-*` edges are `riff-backend`, `riff-i18n` and `riff-gui-theme`.
- **`riff-gui-bridge`** — the one signal writer: the `AppRuntime` owner, the pump, the menus, the shortcuts, the intent registry, the cover decision half, and the contracts the signals carry (`FocusRequest`, the right-pane-supported predicate). Its `riff-*` edges are `riff-backend`, `riff-i18n`, `riff-gui-model`, `riff-gui-theme` and `riff-gui-components`.
- **`riff-gui-shell`** — the chrome and the traversal contracts: the titlebar, the tool rails and their drag/reorder, the foldable tool panes, the player bar, the window-geometry loop, `Focus`/`Slot`/`Dir`/`ChromeSlot`/`Shape`, the pane-shell chrome and the `Surfaces` trait seam. It names no View surface. Its `riff-*` edges are `riff-backend`, `riff-i18n`, `riff-gui-model`, `riff-gui-theme`, `riff-gui-components` and `riff-gui-bridge`.
- **`riff-gui-screens`** — the View surfaces: Library, Playlists, Smart Lists, Duplicates, Flagged Tracks, Settings, Properties, Fidelity, the queue panel, Now Playing and the debug fixtures. Its `riff-*` edges are `riff-backend`, `riff-gui-model`, `riff-gui-theme`, `riff-gui-components`, `riff-gui-bridge` and `riff-gui-shell`; it names no app-crate or platform path.
- **`riff-gui`** — the frontend app crate, on the nsh UI stack: the `riff` binary, `nsh.json`, the assets, the platform adapters and the composition that wires the View surfaces into the shell's slots. Its `riff-*` edges are `riff-backend`, `riff-gui-model`, `riff-gui-theme`, `riff-gui-bridge`, `riff-gui-shell`, `riff-gui-screens` and `riff-cli`; it names no egui crate.
- **`riff-arch`** (`tools/arch`) — dev-only architecture gate: one binary bundling `cargo-strata` (manifest/module boundaries from `strata.toml`) and `ast-grep` (source rules from `sgconfig.yml`). It is the only crate allowed to depend on them; no product crate depends on it. Built and run as `riff-arch check`.

Domain types (`Track`, `TrackId`, `PlaybackQueue`, …) live in `riff-persistence` and `riff-playback` and import nothing from app, infra, or UI code. Each slice codes against its own port traits; `riff-infra` implements them; dependency arrows point adapters → slices.

Inside the slices, the layering is preserved as module convention: `domain/` (pure types), `app/` (use cases, session state, projections), `infra/` (port traits the adapter crate implements).

## Threading Model

The Composition Root (`crates/riff-backend/src/composition.rs`) spawns and joins worker threads: `AppRuntime::spawn` returns `(AppRuntime, RuntimeLifecycle)` — the handles the frontend renders with, and the worker threads plus the flags that end them. `RuntimeLifecycle::shutdown` is explicit and idempotent, and joins in dependency order (audio engine first, since its exit disconnects the coordinator). The thread inventory — one entry per worker, with the channels between them — lives in `docs/technical/threading-model.md`; it includes the volume-observer poll worker, which applies observed snapshots to the Library Path module under the Library Session lock.

Cross-thread communication: `crossbeam_channel::unbounded()` for all message passing. The load monitor worker is spawned by `riff-load-balancer`'s app-layer helper (`spawn_load_monitor_worker`) that the Composition Root calls with the stop flag it creates; the Composition Root still stores the join handle in `RuntimeLifecycle` and joins it on shutdown in the existing order. Shared state: `Arc<Mutex<PlaybackSession>>` and `Arc<Mutex<LibrarySession>>` (one mutex per session — never nested), `Arc<Mutex<BackendEvents>>`, an `Arc<AtomicBool>` cancel flag for library scans, one `Arc<AtomicBool>` stop flag per request-channel worker (engine, scan, tag-edit, cover), and a quit flag. The audio ring buffer between decode loop and cpal callback lives inside `riff-infra`'s output adapter.

## Platform-Specific Code

- **macOS / Windows / Linux**: the tray, the native folder picker and OS notifications all go through nsh's desktop services (`set_tray`, `pick_paths`, `show_notification`) in `riff-gui/src/platform/`.
- **Linux**: The tray is an nsh StatusNotifierItem. KDE Plasma hosts it natively. GNOME needs the AppIndicator extension. The folder picker is a text input field (no native file dialog).
- **nsh frontend**: Platform integration comes from the `nsh-platform-*` crates, one per desktop OS.
- **Volume observation**: `SystemVolumeObserver` in `riff-infra/src/filesystem/volumes/` implements the `VolumeObserver` port per OS (Windows volume GUID paths, macOS filesystem UUIDs, Linux by-uuid with label fallback only without a stable id); the `macos-volume-adapters` CI job compiles and tests the macOS leaf.

## Commands (Dev Workflow)

```bash
cargo fmt                                  # format
riff-arch check                            # optional architecture gate (not built by cargo test/check)
cargo check --all-targets                  # type/borrow checking across all targets
cargo clippy --all-targets -- -D warnings  # lint with warnings as errors
cargo test --all-targets                   # run all unit and integration tests
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items  # build docs, rustdoc warnings are errors
cargo run                                  # run in dev mode
cargo build --release                      # release build (LTO, stripped)
cargo run --release -p riff-backend --example perf -- run --profile smoke  # manual core benchmark harness check
```

**Test suite**: Per-crate suites sit with the code they cover; cross-crate integration and the nsh bridge, shell and flow suites sit in the single workspace-root `riff-tests` crate. Each frontend crate carries its own manifest fence (`tests/fence_tests.rs`), the app crate's scaffold tests sit in `crates/riff-gui/tests/` with the theme sweeps in `crates/riff-gui/tests/token_sweeps.rs`, the dictionary guard in `crates/riff-gui-model/tests/i18n_tests.rs` and the cover decision-half probes in `crates/riff-gui-bridge/tests/cover_cache_tests.rs`. `docs/engineering/testing-strategy.md` is authoritative on placement.

**CI**: `.github/workflows/ci.yml` runs `cargo fmt --check`, `cargo clippy --all-targets`, `cargo test --all-targets` and a `cargo build --locked --workspace --bins` link step on push/PR to `master` (Linux + Windows matrix, Linux packages from the shared `.github/actions/linux-deps` action), plus a warning-free rustdoc build (`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items`) on the Linux leg, plus the `commit-lint` jobs that validate every commit message against the Conventional Commits profile (`docs/engineering/commit-conventions.md`). A separate `macos-volume-adapters` job runs `cargo check --locked --all-targets -p riff-infra` and `cargo test --locked -p riff-infra --test volume_adapter_tests` on macOS; the manual one-drive-per-OS smoke path is `docs/technical/volume-adapter-smoke.md`. A commit-message hook is available locally (`git config core.hooksPath .githooks`) — optional, with the CI jobs as the real gate. The same hooks directory carries a `pre-commit` hook running the architecture gates plus diff-scoped `fmt`/`clippy`/`test` over the changed crates and their dependents (the latter via `cargo-delta`, which the hook requires — a missing tool aborts the commit).

## State Persistence

- Library: the authoritative indexed collection lives in the Application Store (`riff.sqlite3`, same data-local dir) — artists, albums identified by `(album artist, title)`, and tracks keyed by path, with strict foreign keys and a derived lowercased `search_text` column. Scans commit in ~10-track batches (an interrupted scan keeps committed batches) with a store-backed freshness filter. There is no in-memory mirror: every view reads the store through bounded Session Projections invalidated by a session-local generation counter (bumped inside the store's mutation impls on each committed mutation). Per-track play history (`play_count`, `last_played`, `date_added`) lives in the store's `tracks` table. The legacy `library_cache.json` is never read or written.
- Playlists: user data in the Application Store via the `PlaylistStore` port — every mutation commits as one immediate durable transaction. The legacy `playlists.json` is never read or written.
- Library Paths and watch states: persisted in the Application Store's typed settings tables as `library_path_records` (stable local id, label, path inside the volume, `Local`/`Removable`/`Network` kind, identity source/value, path identity policy, forgotten flag) beside the legacy `library_paths` list, plus watch states. Migration 30 also adds the derived indexed `tracks.path_key` comparison column, recomputed when a Library Path policy changes; scans and analysis passes gate on Library Path availability (`RootAvailability`), and relocation is one explicit previewed confirmation transaction. No drive-local database or cache exists.
- TrackId: string key derived from `PathBuf::to_string_lossy()` — track identity is its full file path.

## Important Gotchas

- **Development data isolation**: a debug build of `riff` keeps the Application Store, its Thumbnail cache and the nsh engine's data under `<workspace>/.tmp` (gitignored) instead of the platform's data-local directory, so a debug run never touches production data on the same machine. The workspace `.env` (gitignored) overrides the directory with `RIFF_DATA_DIR`; the file is read as data, never applied to the process environment. Release builds pass `--no-default-features`, which drops the `dotenvy` dependency entirely. `RIFF_N3_STORE` still wins over all of it and is what the headless fixture tests use.
- **msrv**: `rust-version = "1.97"` in every crate manifest (edition 2024), and no job enforces it. The floor is the nsh framework's, whose crates declare 1.97. The same string lives in `clippy.toml`, `docs/engineering/development-setup.md`, `CONTRIBUTING.md` and the `ci.yml` MSRV comment, and all six declarations move together. CI pins one exact toolchain (`toolchain:` in `.github/workflows/ci.yml`) and is bumped deliberately, so a Rust release cannot make CI fail on its own; the root `rust-toolchain.toml` carries the same version so local `clippy`/`rustfmt` match CI's, and the bump moves both the file and every `toolchain:` value in `.github/workflows/ci.yml` and `.github/workflows/release.yml` together.
- **nsh pinned to 0.11.1**: all seven framework crates are pinned exactly and aligned as one set. nsh makes no compatibility promise for its Rust crates, so an upgrade is its own PR that runs the full suite and the perf fixture.
- **Release profile**: workspace-level LTO, codegen-units=1, strip=true.
- **Audio device**: The output stream always opens at the **device default** sample rate. `build_stream_config` (in `riff-infra`'s `audio_output.rs`) takes the track's requested rate as `_requested_rate` and never reads it, so the "falls back when the track's rate is unsupported" behaviour (common on Windows WASAPI shared mode at 48 kHz) is really "always the default" — the requested rate is not consulted. The rate achieved is readable only as a concrete `pub fn CpalAudioOutput::effective_sample_rate`, which **no production code calls**; it is *not* a method on the `AudioOutput` port, so the Audio Engine cannot see it through its interface. Wiring the fact through the port belongs in the same change as the consumer that reads it, never on its own.
- **Session state is two structs**: `PlaybackSession` (`riff-playback`) and `LibrarySession` (`riff-backend`), each behind its own `Arc<Mutex<>>`. Plan lock ordering carefully; never hold one session's lock while acquiring the other's. The one cross-slice interaction (a playback failure setting a scan-status message) is a typed notice through the event inbox, not a state write.
- **Cover caches**: two in RAM and one on disk, and they are not interchangeable. The RAM one is deliberately **split in two halves that never merge**: the decision half — the cache key, the requested size, the in-flight set and its LRU order, what to request, what arrived — is `CoverCache` in `crates/riff-gui-bridge/src/covers.rs` and holds no picture (the `CONTEXT.md` term as written); the View half is the `ImageSrc` map and its byte budget, in `crates/riff-gui-model/src/lib.rs` and `crates/riff-gui-bridge/src/covers.rs`. The map is bounded twice over — `COVER_VIEWS_CAP` = 200 entries **and** `COVER_VIEWS_BYTE_BUDGET` = 64 MB of RGBA, with the shared placeholder tile exempt from both the accounting and the eviction — and the two bounds are not redundant: the canonical boxes span 80x in bytes, so 200 entries is 2.4 MB of thumbnails or ~200 MB of heroes. Both halves die with the process, and they meet in the pump's `settle` drain and the cover tile's lookup: the map has one writer, so it is the only thing that can report which arrivals its own bounds dropped, and that report is what keeps the two from drifting. The decision half is assertable with no UI context at all (`crates/riff-gui/tests/cover_cache_tests.rs`). The Cover Service (`riff-library`) keeps **no decoded-cover cache**: its only cache is `negative`, an artless-verdict LRU of the same cap. What survives a restart is the **Thumbnail cache** — encoded rungs under `<data_local_dir>/covers/`, keyed on the cover *Source's* path with its `(mtime, len)` carried in the filename, so there is no index to keep in sync and no automatic eviction; Settings → Library → "Clear Thumbnail cache" is the only reclaim, and it runs on the cover worker and reports a polled outcome like Tag Edit. There is deliberately no content hash (reading the sources to decide what to re-decode defeats the point) and no decoded-pixel cache in RAM.
- **Library Paths**: never compare roots with raw `PathBuf` equality or byte prefixes; use the record's Path Identity Policy and the indexed `tracks.path_key` component-boundary membership (separator normalization, case folding only on case-insensitive volumes, Unicode NFC only on normalizing volumes). Removable availability requires a stable volume identity (GUID/UUID), never a path alone; a label-only fallback is only a user-reviewable candidate until explicitly confirmed, and the opt-in collection marker (`.riff-library`, never written by default) is paired with a stable volume check. The observed volume policy updates the record before an availability decision or relocation preview. Relocation preview/confirmation runs on a background worker (no Store or VolumeObserver calls on the UI thread) and commits as one atomic Store transaction, never automatic; `RootAvailability` gates scans and analysis without holding the Library Session lock across worker I/O.
- **No DI framework** — manual constructor injection in `crates/riff-backend/src/composition.rs` only.
- **Buffer management**: `SymphoniaDecoder` (`riff-infra`) buffers oversize decoded packets in `pending_samples`. `CpalAudioOutput` uses a lock-free SPSC ring buffer (`ringbuf`) between the producer (decode loop) and the consumer (cpal callback).

## Config Files

`clippy.toml` configures Clippy (msrv, tool-level options). Lint levels are set in the root `Cargo.toml` under `[workspace.lints.clippy]` (pedantic with selected allowances), `[workspace.lints.rustdoc]` (`private_intra_doc_links` allowed) and `[workspace.lints.rust]` (`unsafe_code` denied), inherited by every crate via `[lints] workspace = true` except `crates/riff-gui`, `crates/riff-gui-model`, `crates/riff-gui-bridge`, `crates/riff-gui-shell`, `crates/riff-gui-screens`, `crates/riff-cli`, `crates/riff-infra`, `tests` and `tools/arch`, which hand-mirror the table (Cargo forbids `workspace = true` alongside crate overrides); whenever `[workspace.lints]` changes, the mirrored tables in those manifests must be updated in the same change. The nsh frontend's app metadata lives in `crates/riff-gui/nsh.json`, and its `nsh_base` theme file in `crates/riff-gui-theme/theme.json` (ADR 0022). CI config is `.github/workflows/ci.yml`; no `rustfmt.toml` (defaults apply). Architecture rules live in `docs/technical/architecture.md`. Feature statuses live in `docs/product/features.md`. The full documentation index is in `docs/README.md`.

## Domain docs

Single-context: `CONTEXT.md` and `docs/adr/` at the repo root.

## Agent skills

### Issue tracker

Local markdown: issues and specs live as files under `.scratch/` (gitignored). See `docs/agents/issue-tracker.md`.

### Triage labels

The five canonical roles, recorded as a `Status:` line in each issue file. See `docs/agents/triage-labels.md`.

### Domain docs

single-context. See `docs/agents/domain.md`.
