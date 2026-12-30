# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

One product on macOS, Windows and Linux, all three first-class from day one. It adapts native affordances per OS rather than shipping a platform-neutral shell: on macOS and Windows, a tray icon and native folder picker; on Linux, a tray icon and a validated text path field, with the AppIndicator extension on GNOME. The window itself is self-drawn frameless chrome on all three (ADR 0005), and the UI is built on the nsh stack (ADR 0022). Every surface in this record is a desktop app screen; there is no website, marketing page, mobile build, server, or multi-user deployment.

## Users

Primary: **the hoarder / archiver** — someone with a huge local collection: roughly 100,000 to a million tracks, 5–20 TB, spread across internal drives, external/removable disks and a NAS share, in mixed formats, with some volumes offline when riff runs. They need to know what they actually have, trust it, and get it in order without an app touching their files unless asked. The full persona is in `docs/product/personas.md`.

Two secondary personas sharpen the boundary rather than split the difference: the **collector / audiophile** (provenance, lossless, bit-perfect playback, tags honored as written) and the **archivist** (long-term preservation, metadata fidelity, explicit and reversible operations). Where they conflict, the hoarder's needs — scale, audit and safety — win. riff is a personal, single-user project with no business model.

## Product Purpose

Make a huge local audio collection knowable and trustworthy. riff catalogs one or more Library Paths into a local SQLite Application Store and works from that record: the Store is the single source of truth for descriptive metadata and for everything riff derives — ReplayGain values, Fidelity Passports, fingerprints, duplicate edges, play history. Audio files are read-only unless the user explicitly asks for a write; file tags are an import source; writing them back to files is a planned explicit export; and external tag changes surface as drift for review instead of being silently re-imported (ADR 0024).

The direction is built in three stages, in order: **catalog + audit** (v1), then **explicit, previewed, reversible cleanup** (duplicates, tag repairs, renames/moves), then the **daily collection cockpit**. The full local player remains: playback, queue, playlists, ReplayGain and the rest stay, but manager surfaces lead and player features are not a priority.

Success in 6–12 months means all five hold: **scale** (the envelope above without crashing or taking days, with offline volumes still shown as offline/last-seen); **trust** (problem lists — fake lossless, duplicates, gaps/bad tags — good enough to act on without hand re-checking); **safety** (zero audio-file writes unless explicitly asked, plus Store backup/restore/export); **cleanup** (explicit, previewed, reversible actions); **daily use** (it is the collection manager actually run on the hoard).

## Positioning

A **local-first collection manager for hoarders**, not another player with a library drawer. The Store is the record; anything riff knows can be audited without touching the audio files, and Store backup, export and restore are on the roadmap. Against players: they treat the library as a disposable index, choke at scale, and their management tools stop at tags. Against cloud services: no account, no upload, no network in v1.

## Operating Context

- Personal project, single machine, single user, no monetisation. Builds come from source or GitHub Releases: unsigned pre-1.0 builds, so SmartScreen or Gatekeeper warns on first launch (see README for install steps).
- Collection envelope: ~100k–1M tracks, 5–20 TB; internal drives, external/removable drives and a NAS share; some volumes are offline when riff runs. Windows, macOS and Linux are all first-class. Removable drives and mounted network shares are Library Paths in the one Application Store: an absent volume keeps its Tracks cataloged, a drive returning at a new mount path is relinked only through an explicit, previewed relocation, and no drive-local database or cache exists.
- Files are read-only by default. A file's tags are imported into the Store when it is first cataloged; after that, external tag edits are drift for review, and writing tags back to files is a planned explicit export. **Clear Library removes Store facts that may exist nowhere else — keep the Store backed up.**
- A full local player remains part of riff for day-to-day listening; manager surfaces lead and player features are not a priority.
- No network calls in v1: no streaming, no online lookups, no telemetry. The online tagging tool (MusicBrainz/Discogs lookups) is on the future list; streaming is not in the plan for now.
- Screenshots and docs in the repo use a demo library whose artists and albums are invented for testing.

## Capabilities and Constraints

In the product today:

- **Formats**: MP3, FLAC, AAC (M4A, including ALAC decode), Opus, OGG Vorbis, WAV. Decode only — no encoding, ripping or conversion.
- **Library**: multiple Library Paths (internal, external, mounted network share), recursive scanning, folder watching, artist → album → track / genre / folder browsing, library search, library counts and status. Local, removable-drive and network roots share one lifecycle; an ejected drive or unmounted share stays listed with its Tracks cataloged, and a removable drive returning at a new mount path is relinked only through an explicit, previewed relocation. No drive-local database or cache exists.
- **Persistence**: the SQLite Application Store (`riff.sqlite3`); Tracks keyed by full file path; scan batches commit durably; the library is browsable on the first frame.
- **Verification**: Fidelity Pass / Fidelity Passport and the Flagged Tracks review list (clipping, truncation, checksum mismatch, possible transcode/upscale/inflated bit depth — evidence-backed findings, never a `fake` verdict); acoustic Duplicate Tracks via fingerprints and verified Duplicate Groups, with selectable copies and a confirmed move to the system Trash.
- **Playback (full player)**: gapless across an album, opt-in ReplayGain 2 (never 1.0), shuffle, repeat, an explicit queue, Now Playing, playlists, smart playlists and discovery lists; tray on all three desktops, with the AppIndicator extension on GNOME.
- **Tag editing**: inline in the Properties pane for single Tracks and Albums. Saves commit descriptive metadata and ReplayGain to the Application Store only; no audio file is written.
- **Command line**: the same `riff` binary runs one-shot commands for Library Paths, scans, playlists, tag edits, ReplayGain, Fidelity, fingerprinting, duplicate groups and settings, with `--json` and `--store` options.
- **Languages**: 17 compiled interface dictionaries, following the OS locale or a persisted choice in Settings → Language.
- **Accessibility**: full keyboard operation, visible focus ring, high-contrast theme, and reduce-motion that shortens tempo rather than desaturating the palette (ADR 0017).

Committed direction (not built yet):

- **Store-first guardrails (ADR 0024)**: external tag changes surface as drift for review instead of being re-imported; writing Store-held tags or ReplayGain values to files becomes an explicit Tag Export; Store backup, export and restore; Clear Library guidance for metadata that lives only in the Store.
- **Scale and offline volumes**: harden catalog, scan, Fidelity Pass and Fingerprint Pass for the 100k–1M-track / 5–20 TB envelope; offline volumes keep their Tracks visible as offline / last-seen.
- **Collection audit**: collection-wide problem lists over the Fidelity Passport and Duplicate Groups.
- **Cleanup (phase B, remaining)**: tag repair and renames/moves, each explicit, previewed and reversible.
- **Daily collection cockpit (phase C)**: manager-first surfaces.
- **Later**: online tagging tool (explicit MusicBrainz/Discogs lookups, results stored locally); streaming (not in the plan now).

Out of scope for v1:

- Streaming; the online tagging tool; multi-user, server or mobile deployments; institutional preservation compliance workflows; new player-feature investment (equalizer, lyrics, etc.); drive-local databases or caches on removable media; monetisation, marketing and GTM.
- Permanently out: accounts, telemetry, phone-home; DRM; CD ripping or conversion.

Technical constraints that shape design work:

- Frontend is `riff-gui` on the nsh UI stack; its `riff-*` dependencies are `riff-backend`, `riff-i18n`, `riff-gui-theme` and `riff-gui-components`. The design system lives in `crates/riff-gui-theme/` with dual-theme tokens (ADR 0004).
- Rust, edition 2024, `rust-version = "1.97"`; clippy warnings are errors; CI enforces fmt, clippy, tests, a link step and warning-free rustdoc.
- IBM Plex Sans and Lucide are embedded in the binary, so type and icons travel with the executable.

## Brand Commitments

- **Name**: riff (lowercase, always).
- **Voice**: plain, declarative, unhurried. States what the product does and what it refuses, without marketing inflation or exclamation. "A quiet collection manager for the music you already own" is the standing one-line position.
- **Personality**: quiet, exacting, evidence-first, respectful of the collection. Restraint is the brand; spectacle would contradict the promise.
- **Assets**: `docs/assets/readme/*.png` screenshots, the embedded IBM Plex Sans and Lucide sets, and the Apache-2.0 license.

## Evidence on Hand

- `docs/product/market-hoarders-archivers.md` — STORM survey of the market for large local audio collections (2026-12-26): segments, players, toolchain, self-hosted servers, archival institutions, trends, white space, and implications.
- `docs/product/features.md` — canonical feature catalog, current statuses and the direction.
- `docs/product/personas.md`, `docs/product/overview.md`, `docs/product/roadmap.md` — users, framing and the ordered work plan.
- 23 ADRs in `docs/adr/` recording decisions with their rejected alternatives, including ADR 0024 (Store-first) and ADR 0025 (removable-drive Library Paths and relocation).
- No real-customer testimonials, no press, no pricing, no download figures. Future work must not invent any of these.

## Product Principles

1. **The Store is the record; files are inputs and explicit outputs.** Everything riff knows lives in the Application Store and can be audited without touching an audio file; Store backup, export and restore are required safety work (ADR 0024).
2. **Nothing writes your audio files unless you ask.** No scan, measurement, analysis or edit mutates a file as a side effect; writing tags back to files is an explicit export.
3. **Evidence, not verdicts.** Fidelity findings are facts and `Possible` provenance readings — no scores, confidence colours or `fake` labels; a clean spectrum is not a certificate of lossless provenance.
4. **Scale is a feature.** The product is judged on 100k–1M tracks across drives and a NAS with offline volumes, not on a demo library.
5. **The collection can be broken and the interface must not flinch.** Missing files, absent art, half-populated tags, bad encodes and offline disks are the normal input; degrading gracefully is part of the feature.
6. **Offline-first by default.** No network calls in v1, no accounts, no telemetry. A future online tagging tool is explicit and user-triggered, never a background service.

## Accessibility & Inclusion

Keyboard operability of the entire app with a visible focus ring, a high-contrast theme, and reduce-motion support that shortens transitions rather than desaturating the palette. These are shipping commitments, not aspirations: every new surface must keep the keyboard path complete and legible in high contrast.
