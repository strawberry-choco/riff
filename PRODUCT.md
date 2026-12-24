# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

One product on macOS, Windows and Linux, adapting native affordances per OS rather than shipping a platform-neutral shell: tray icon and native folder picker on macOS/Windows, no tray and a validated text path field on Linux. The window itself is self-drawn frameless chrome on all three (ADR 0005), and the UI is built on the nsh stack (ADR 0022). Every surface in this record is a desktop app screen; there is no website, marketing page, or mobile build.

## Users

Primary: **the collector (Maya)**. Music accumulated over decades, spread across an internal drive, an external SSD and a NAS mount, in mixed formats (FLAC for listening, MP3 from older purchases, a growing pile of Opus), added by copying folders in from another machine and occasionally deleted or reorganized. She wants one collection view regardless of which disk a file sits on, new music appearing without a refresh ritual, browsing by artist/album when exploring and by folder when she knows where something is, and playback continuing with the window out of the way.

Confirmed prioritization: **when the three personas conflict, the collector wins.** The other two sharpen the boundary rather than split the difference — the minimalist (Jonas: small, fast, quiet, no accounts, no telemetry, no network) and the archivist (Priya: lossless, tags honored exactly as written, album artist respected on compilations, embedded cover art authoritative) constrain what the collector's screens may do, but a collector need outranks a minimalist or archivist preference.

## Product Purpose

Play the audio files the user already owns, from wherever they live on disk, with no account, no cloud and no network access at all. riff indexes folders into one searchable library — cover art, tags, search, playlists, standard transport — and keeps that index locally so launch lands on a browsable collection instead of re-walking every drive.

Success means the player disappears into the act of listening: it opens instantly, finds the track in seconds, plays it correctly, and never asks the user to manage it, sign into it, or wonder what it is doing on the network.

## Positioning

Offline **by definition**, not "cloud-capable but works offline". The entire data model is the user's own files, their tags and their cover art — there is no server to depend on, no API that can break, no account that can leak, and nothing to configure off. A cloud-first player cannot truthfully copy this: the feature list has no network code to remove, and the collection stays the record of truth while the app's database is disposable and rebuildable from disk.

Second half of the position: **nothing is imported.** riff never copies, converts, renames or reorganizes a file, and removing a library folder deletes index entries only — not a byte of the collection.

## Operating Context

- Users download pre-1.0 builds from GitHub Releases or build from source. The Windows, macOS and Linux builds are unsigned: SmartScreen or Gatekeeper warns on first launch, and the Linux `.deb`, `.rpm` and Flatpak packages are release downloads rather than a signed repository. Linux needs GTK 4.14 or newer and ALSA (the Flatpak runtime supplies both). The README carries the download and installation steps, and CONTRIBUTING.md lists the source-build prerequisites.
- A session usually starts with music already playing or resumes into the library. Window hidden is a normal state, not an exit, on macOS/Windows.
- Collections are large and heterogeneous: hundreds of gigabytes, several roots, partial albums, missing art, files deleted since the last scan. Broken data is the expected case, not the edge case.
- Users tag their own files and care about the result. Tag corrections happen in-app and write back to the file; the library then updates without a rescan.
- The tray menu (play/pause, next, previous) and global keyboard use are the working modes while the window is out of the way.
- Screenshots and docs in the repo use a demo library whose artists and albums are invented for testing.

## Capabilities and Constraints

Confirmed and shipped:

- **Formats**: MP3, FLAC, AAC (M4A), Opus, OGG Vorbis, WAV. Decode only — no encoding, ripping, burning or conversion.
- **Library**: multiple roots (internal, external, mounted network share); artist → album → track, genre → artist → album → track, and a folder tree mirroring disk exactly; one search box on `Ctrl+K` across artist, album and track.
- **Scanning**: batched commits (~10 tracks) with a freshness filter; an interrupted scan keeps what it committed; optional folder watching picks up additions and deletions within seconds.
- **Storage**: one SQLite Application Store (`riff.sqlite3`) in the app-data directory holding library, playlists, play history and settings. Album identity is `(album artist, title)`; track identity is the full file path. No in-memory mirror — views read the store through bounded projections.
- **Playback**: gapless across an album, opt-in ReplayGain 2 (BS.1770; never 1.0), shuffle, repeat, an explicit queue, and a Now Playing view with large art and full metadata.
- **Playlists**: create, rename, add from any listing, reorder. A track whose file has vanished stays visible, struck through, and is skipped on playback rather than breaking the list. Smart playlists are collection data (rule-based, ADR 0021).
- **Discovery lists**: built on-device from local play history.
- **Tool rails and panes**: 40px left and right rails with foldable in-flow panes — Library, Smart Lists, Playlists, Duplicates and Settings on the left, Properties on the right — with every tab's rotated title always visible and content-sized, plus persisted order, active tab and open state; the titlebar keeps only the brand, search, `?` shortcuts and platform captions.
- **Tag editing**: inline in the Properties pane — title, artist, album, genre, year, track number; album readout edits the whole set at once; writes to the file and updates the library without a rescan. File tags are the source of truth (ADR 0014).
- **System integration**: tray on macOS/Windows; Linux runs window-only by design; native folder picker on macOS/Windows.
- **Accessibility baseline**: the whole app is operable from the keyboard with a visible focus ring, plus a high-contrast theme and reduce-motion support that resolves to tempo rather than palette (ADR 0017).

Hard out of scope, permanently:

- No streaming, online catalog, internet radio or HTTP streams.
- No cloud, no sync across machines. A NAS works only because the OS presents it as a folder.
- No accounts, no telemetry, no phone-home — nothing to turn off because none exists.
- No artwork or metadata lookup; tags and covers come from the files as written.
- No DRM, no CD ripping, no conversion.

Explicitly deferred rather than forbidden (catalogued in `docs/product/features.md` § Deferred / Future, which is authoritative): features that need no server but are not built yet.

Technical constraints that shape design work:

- Frontend is `riff-gui-nsh` on the nsh UI stack; its only `riff-*` dependency is `riff-backend`. The design system lives in `crates/riff-gui-nsh/src/theme/` with dual-theme tokens (ADR 0004).
- Rust, edition 2024, `rust-version = "1.97"`; clippy warnings are errors; CI enforces fmt, clippy, tests, a link step and warning-free rustdoc.
- Inter and Lucide are embedded in the binary, so type and icons travel with the executable.

## Brand Commitments

- **Name**: riff (lowercase, always).
- **Voice**: plain, declarative, unhurried. States what the product does and what it refuses, without marketing inflation or exclamation. "A quiet music player for the collection you already own" is the standing one-line position.
- **Personality**: quiet, respectful, opinionated about fidelity, uninterested in delight for its own sake. Restraint is the brand; spectacle would contradict the promise.
- **Assets**: `docs/assets/readme/*.png` screenshots, the embedded Inter and Lucide sets, and the Apache-2.0 license.

## Evidence on Hand

- Real screenshots in `docs/assets/readme/` (library, playlist + queue, now playing) — captured against an invented demo library.
- `docs/product/features.md` — canonical feature catalog including what is deferred and why.
- `docs/product/personas.md`, `docs/product/overview.md` — user goals, frustrations and design philosophy.
- 22 ADRs in `docs/adr/` recording decisions with their rejected alternatives.
- No real-customer testimonials, no press, no benchmarks against other players, no pricing, no download figures. Future work must not invent any of these.

## Product Principles

1. **The files are the record; the app is a view.** Anything the app knows can be rebuilt from disk, and no action may damage or rearrange the collection to serve the app's own convenience.
2. **Absence is a feature.** No network, no account, no telemetry, no "helpful" lookup. A capability that would require any of them is out of scope before it is evaluated on merit.
3. **First frame is the library, never a spinner.** Speed that the user can feel — launch, search, scroll — outranks any feature that would slow the path to a track.
4. **Fidelity beats convenience.** Show tags exactly as written, honor album artist on compilations, trust embedded art. Never silently "correct" a curator's decision.
5. **The collection can be broken and the interface must not flinch.** Missing files, absent art, half-populated tags and 300 GB of FLAC across three drives are the normal input; degrading gracefully is part of the feature, not error handling.

## Accessibility & Inclusion

Keyboard operability of the entire app with a visible focus ring, a high-contrast theme, and reduce-motion support that shortens transitions rather than desaturating the palette. These are shipping commitments, not aspirations: every new surface must keep the keyboard path complete and legible in high contrast.
