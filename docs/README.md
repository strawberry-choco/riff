# riff Documentation

Welcome to the documentation for **riff** — an offline-first desktop collection manager and player for large local music libraries, built in Rust with the nsh UI stack. This is the single place for everything about the product, its architecture, and how to work on it.

riff is a Cargo workspace that manages and plays local audio files (MP3, AAC, Opus, FLAC, OGG Vorbis, WAV) using pure-Rust libraries. It catalogs large collections across internal drives, external disks and a NAS into a local SQLite Application Store, verifies what is there, and runs cross-platform on Linux, Windows and macOS with no network calls in v1.

## How this documentation is organized

The docs are split into four reader-facing buckets that follow how different readers approach the project. This structure is loosely inspired by the [Diátaxis](https://diataxis.fr/) framework, adapted for a small desktop application: one axis separates *using* the product from *understanding* it, and the other separates *working on* it from *looking things up*.

| Bucket | For | Question it answers |
|---|---|---|
| [Product](product/overview.md) | Users, prospective users, and anyone explaining the product | "What is riff, what does it do, and who is it for?" |
| [Technical](technical/architecture.md) | Maintainers and contributors | "How is it built and how does it work internally?" |
| [Engineering](engineering/development-setup.md) | Contributors | "How do I build and change it correctly?" |
| [Reference](reference/glossary.md) | Everyone | "What does term X mean, and where does state Y live?" |

If you are new, start with [Product → Overview](product/overview.md). If you want to build or change riff, start with [Engineering → Development setup](engineering/development-setup.md) and read [Coding standards](engineering/coding-standards.md) before your first change.

## Document index

### Product

What riff is, what it does, and how to use it.

**Orientation**
- [Overview](product/overview.md) — what riff is: an offline-first collection manager for large local audio libraries, its Store-first philosophy, who it is for, and what it deliberately is not.
- [Personas](product/personas.md) — the target users (the hoarder first, with the collector/audiophile and the archivist sharpening the boundary) and how riff serves each.
- [Features](product/features.md) — the canonical feature catalog: every epic and feature with current status, dependencies, and the deferred items.
- [Roadmap](product/roadmap.md) — the work order for the collection-manager direction: catalog + audit (v1), cleanup, daily cockpit, and the later items.
- [Market research: music hoarders and archivers](product/market-hoarders-archivers.md) — a STORM survey (2026-12-26) of the market for large local audio collections: segments, players, toolchain, self-hosted servers, archival institutions, trends, white space, and implications for riff.

**Product decisions**
- [001: Offline-first design](product/decisions/001-offline-first.md) — why riff makes no network calls in v1, and the one future exception on the list.
- [003: Track identity is the file path](product/decisions/003-track-identity-is-path.md) — why the full file path is the canonical track ID, including offline volumes.
- [005: Native picker on macOS/Windows, text input on Linux](product/decisions/005-native-picker-platform-split.md) — why the add-library dialog differs by platform.
- [006: Local-only discovery and metadata strategy](product/decisions/006-local-only-discovery.md) — why metadata is Store-first, discovery comes from local smart playlists, and online lookups are a future tool.

**Architecture decisions (ADRs)**

- [ADR 0001: SQLite is the authoritative Application Store](adr/0001-sqlite-is-the-authoritative-application-store.md) — amended 2026-12-20: incremental auto-vacuum, one-time conversion, and bounded vacuum/checkpoint reclaim after a per-path clear.
- [ADR 0002: The UI reads the store through Session Projections](adr/0002-ui-reads-the-store-through-session-projections.md).
- [ADR 0003: Store query model](adr/0003-store-query-model.md).
- [ADR 0004: Dual-theme tokens despite a dark-only design source](adr/0004-dual-theme-tokens.md) — two palettes with High Contrast as a variant over each, and `riff-gui`'s `Signal<Palette>` as the single store and read source for every design value (amended 2026-11-21: the egui design crate was deleted with its frontend).
- [ADR 0005: Custom window chrome (frameless) on all platforms](adr/0005-frameless-window-chrome-on-all-platforms.md) — amended 2026-09-28: the decision stands on Windows and Linux; macOS keeps its native decorations, with a transparent title bar and the system's traffic lights as the window controls; the windowed macOS spike passed and its gate is closed, with the native path confirmed as the shipping path.
- [ADR 0006: Background workers behind app-layer service seams](adr/0006-background-workers-behind-app-layer-service-seams.md) — Tag Edit and Cover services replace the worker threads spawned inline by `RiffApp`.
- [ADR 0007: No write-side SessionStore facade](adr/0007-no-write-side-sessionstore-facade.md) — the three store-mutation ports stay separate; the store owns generation bumps, so a facade would be a pass-through.
- [ADR 0009: Vertical crate split of the backend](adr/0009-vertical-crate-split-of-the-backend.md) — the backend is split by capability into a strict, compiler-enforced dependency chain.
- [ADR 0010: Inline tag editor in the detail panel](adr/0010-inline-tag-editor-in-the-detail-panel.md) — the Edit Tags modal moves into the detail panel (now the Properties pane) as an inline editor with album-level tag aggregation and batch save.
- [ADR 0011: Retire the grid browser layout and the content top bar](adr/0011-retire-grid-and-content-top-bar-search-in-titlebar.md) — the search field becomes shared titlebar chrome; the browser is permanently list-only and its persisted setting is migrated out of the store.
- [ADR 0012: A narrow port gets a real adapter, not a blanket impl](adr/0012-narrow-port-gets-a-real-adapter.md) — `StorePlaybackLibrary` replaces the blanket impl so the engine's port stays fakeable.
- [ADR 0013: ReplayGain 2.0 via BS.1770, never 1.0](adr/0013-replaygain-2-via-bs1770-never-1.md) — the measurement standard, the −18 LUFS reference, and the `ebur128` adapter behind the `LoudnessAnalyzer` port.
- [ADR 0015: Commit messages are a machine-read interface](adr/0015-commit-messages-are-a-machine-read-interface.md) — the message format matters because the release-notes generator parses it; one validator, generated release notes, rebase-and-merge only, and the pinned pre-1.0 bump semantics in `cliff.toml`.
- [ADR 0016: The commit history was retrofitted to conform](adr/0016-history-retrofit.md) — the 2026-10-07 one-time rewrite that made the whole log satisfy the commit profile, what it destroyed (pre-rewrite SHAs, the merge structure), and the constraint that justified it.
- [ADR 0017: Reduce motion resolves to tempo, not palette](adr/0017-reduce-motion-resolves-to-tempo-not-palette.md) — the Reduce motion setting is a `UiFlags` peer of High contrast but resolves into a temporal policy at the theme boundary; `Palette` stays a pure colour set and the `0.0` sentinel snaps washes to their settled tint with no repaint loop.
- [ADR 0018: The frontend widgetry splits into a Theme crate and a Component crate](adr/0018-gui-widgetry-splits-into-theme-and-component-crates.md) — the design authority and the presentation primitives become two crates no business crate can reach; the manifest edge replaces the file-name sweep, and the frontend keeps the composites and the host adapters.
- [ADR 0019: Folder drops are the third Library Path entry point](adr/0019-folder-drop-is-the-third-library-path-entry-point.md) — a folder dropped onto the window joins the picker and the typed path on one acceptance and one fact-set, with the one deliberate divergence (a drop auto-scans because it is an impatient gesture) and no platform conditional added.
- [ADR 0020: Rule matching lowercases at query time](adr/0020-rule-matching-lowercases-at-query-time.md) — Custom Smart Playlist Rules fold case in the predicate (`lower(column)` against a Rust-lowercased needle) rather than in stored lowercase twins; SQLite's ASCII-only folding is accepted, so non-Latin tags do not fold, and reversing the choice means superseding the ADR rather than editing it.
- [ADR 0021: Smart playlist rules are collection data](adr/0021-smart-playlist-rules-are-collection-data.md) — a Custom Smart Playlist's Rules are authored on a Settings page but stored as collection data in their own typed tables; the same change widens name uniqueness across both list tables and rewrites the ordinary playlist port's duplicate-name contract.
- [ADR 0022: The nsh UI stack replaces egui, behind a second binary until parity](adr/0022-nsh-ui-stack-replaces-egui.md) — the presentation rewrite landed as the `riff` binary; seven exact pins at 0.6.1, a trimmed platform feature list, MSRV 1.97, and the coexistence amendments to ADR 0004. N15 deleted the three egui crates.
- [ADR 0023: Acoustic duplicate detection via chromaprint-next and a first-party matcher](adr/0023-acoustic-duplicate-detection.md) — `chromaprint-next` 0.1.0 behind `AudioFingerprinter` with its LGPL compliance plan, the Gate 0 threshold and transient blocking, migration 25's derived fingerprint tables and generation, per-path clear with incremental auto-vacuum, and the rejected alternatives.
- [ADR 0024: The Application Store is the source of truth; file tags are import and export](adr/0024-application-store-is-the-source-of-truth.md) — the Store is authoritative for descriptive metadata and derived data; files are read-only unless the user explicitly requests an export; external tag changes surface as drift for review.
- [ADR 0025: Removable drives are Library Paths with explicitly confirmed path relocation](adr/0025-removable-drives-library-paths-and-path-relocation.md) — one Local/Removable/Network Library Path lifecycle, record-backed identity and path policy, derived indexed path keys, cross-platform volume observation, pure availability states, and one atomic confirmed relocation; no drive-local database or cache.
- [ADR 0026: The nsh frontend splits into a Theme crate and a Components crate](adr/0026-nsh-frontend-splits-into-theme-and-components-crates.md) — three frontend crates with compiler-enforced manifest edges, a declared public surface, the `Palette` authority and two source rules fencing the leaves; supersedes the crate shape of ADR 0018 for the nsh stack.
- [ADR 0027: The nsh frontend splits into view crates](adr/0027-nsh-frontend-splits-into-view-crates.md) — the boundary model for the console library, the view vocabulary, the bridge, the shell, the View surfaces and the app crate: the layer edges, the wide-DAG shape, the inversions that broke the module cycles, the deviations from the spec's sketch, and the rejected re-export façade.

The numbering skips 0008: no ADR 0008 was ever written, so a missing `0008` is expected rather than a lost file.

### Technical

How riff is built and how it works at runtime.

- [Architecture](technical/architecture.md) — the workspace crate split, the dependency chain, each crate's membership criterion, boundary rules, validation checklist, and anti-patterns.
- [Design tokens](engineering/coding-standards.md#design-tokens) — where a design value lives (`riff-gui-theme`), what view code may read and derive, and the per-crate source sweeps that enforce it.
- [Threading model](technical/threading-model.md) — the threads (all workers spawned by the Composition Root), the crossbeam channels between them, shared state, and real-time constraints.
- [Data flow](technical/data-flow.md) — step-by-step sequences for the primary flows: play a track, scan a library, resolve cover art, read paged listings, run a Fingerprint Pass and review Duplicate Tracks, clear analysis data for a Library Path, and relocate a removable Library Path.
- [Data model](technical/data-model.md) — the domain entities, `AppState`, the Application Store ports, the Library Path records, path identity and volume types, relocation DTOs, and the port traits.
- [Volume adapter smoke path](technical/volume-adapter-smoke.md) — how the cross-platform volume observer is contract-tested and manually smoke-tested with one real removable volume per platform.
- [Frontend split research memo](research/splitting-riff-gui.md) — the evidence base for ADR 0027: the Zed, rust-analyzer and Helix wide-DAG precedent, the Lapce and Tokio counterexamples, and the module cycles the inversions break.

### Engineering

How to work on riff correctly.

- [Development setup](engineering/development-setup.md) — prerequisites, the command set, and build-profile notes.
- [Coding standards](engineering/coding-standards.md) — layering rules, the per-OS branch rule, clippy, rustdoc and formatting configuration, the error-handling pattern, and the implementation gotchas.
- [Contributing](engineering/contributing.md) — how to orient yourself and the pull-request checklist.
- [Commit conventions](engineering/commit-conventions.md) — the commit-message profile the validator enforces, the type-to-section-to-bump table from `cliff.toml`, and the three enforcement points.
- [Testing strategy](engineering/testing-strategy.md) — the per-crate suites, the workspace-root integration suite, the nsh bridge and flow suites, and prioritized recommendations.
- [Performance benchmarking](engineering/performance-benchmarking.md) — how to run the manual core-path benchmark suite, what its cases measure, the fingerprint and duplicates budgets and recorded results, and how to read a comparison.
- [Duplicate detection Gate 0 report](engineering/fingerprint-gate0.md) — the selected engine, the fixed matcher threshold and blocking rules, per-pair corpus results, and the fixed 10k/50k matching budgets and recorded results.
- [Fidelity findings Gate 0 report](engineering/fidelity-gate0.md) — the calibrated finding-rule thresholds, per-fixture measurements, pass-bar results, the ALAC decode outcome, and the analyzer's timing/memory numbers.
- [Performance practice](engineering/performance-practice.md) — how mature projects run continuous performance work, what riff adopts now, and when to promote the suite into CI.

### Reference

Quick lookup.

- [Glossary](reference/glossary.md) — product and technical terms, alphabetized.

## Conventions

- All documents are plain Markdown with no YAML front-matter.
- Cross-links are relative, so the tree renders correctly anywhere Markdown is supported.
- "Current State" sections describe the repository as verified; "Recommendations" sections are clearly labeled suggestions that are not yet implemented.
- Source filenames in examples are the real ones from the workspace crates (`riff-backend/src/`, `riff-gui/src/`, and so on).
