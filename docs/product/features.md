# Feature Catalog

This is the canonical reference for what riff does today and what the collection-manager direction commits to. The product framing is in [./overview.md](./overview.md); the work order is in [./roadmap.md](./roadmap.md); the reasoning behind the Store-first rule is [ADR 0024](../adr/0024-application-store-is-the-source-of-truth.md).

Status values:

- **implemented** — in the product today.
- **next** — part of the v1 catalog + audit work (Phase A of the roadmap).
- **planned** — Phase B/C or a later roadmap item.
- **deferred** — considered and not planned for v1.

The Application Store is the source of truth for everything riff knows (ADR 0001, ADR 0024). Audio files are read-only unless the user explicitly asks for a write.

## Collection Store and Library

The system that discovers, imports, stores and organizes local audio files: scanning folders, importing metadata, resolving cover art, and keeping the record persistent.

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Application Store | Single local SQLite database (`riff.sqlite3`) holding the Library, descriptive metadata, derived data, playlists, play history and settings | implemented | — |
| Library Paths | Register any number of root folders on local disk, removable media or a mounted network share; one lifecycle for registration, readiness, Watch State and watcher; Path Type choice; Forget, Locate, Diagnostics; remove a root without touching its files | implemented | — |
| Library Path Types | Local, Removable and Network roots share one lifecycle with different identity rules: Local by path, Removable by stable volume identity (volume GUID/UUID or label fallback, never a drive letter or mount-path name), Network by configured identity or path-only until one is set | implemented | Library Paths |
| Removable Drive Relocation | A removable volume returning at a new mount path shows relocation-pending; an explicit preview lists old/new roots, volume identity, counts, missing files and collisions, and a confirmed relocation rewrites stored paths in one Store transaction; no automatic rewrite | implemented | Library Paths |
| Library Scanning | Recursively scan roots for supported audio files; batched durable commits; incremental; manual or automatic; skips unavailable roots and rechecks root identity before each durable batch | implemented | Library Paths |
| Folder Watching | Opt-in per root; debounced rescan on additions and deletions; warning state where the OS cannot watch | implemented | Library Scanning |
| Metadata Import | Read title, artist, album, album artist, genre, year, track number, ReplayGain values and embedded cover art into the Store at first catalog | implemented | Library Scanning |
| Library Persistence | Catalog available at launch from the Store; scan batches (~10 tracks) commit incrementally; a corrupt store is set aside and replaced | implemented | Application Store |
| Cover Art Resolution | Embedded artwork first, then a fixed case-insensitive file-name fallback in the Track's directory; no online lookup | implemented | Metadata Import |
| Library Search | Titlebar search filters the open Library section's columns (Artists, Albums, All Tracks, Folders) by artist, album artist, album and title; case-insensitive, non-Latin aware | implemented | Metadata Import |
| Library Counts & Status | Tool-pane counts, per-folder track counts and the last full-scan timestamp, cached per generation | implemented | Library Persistence |
| Tag Editing | Inline tag editor in the Properties pane for a Track or an Album; commits descriptive metadata and ReplayGain to the Application Store only | implemented | Metadata Import |
| Smart Playlists | Built-in discovery lists computed from local facts and play history; user-authored Custom Smart Playlists | implemented | Library Persistence |
| Custom Playlists | Named, ordered playlists with create, rename, delete, add-from-listing and reorder; missing files stay visible and are skipped in playback | implemented | Playback Queue, Library Scanning |
| Offline volumes | Tracks on an unavailable volume stay cataloged and visible as `not connected` / last-seen; scans and analysis passes skip the root, a play attempt fails cleanly without losing history or Favorites, and an absent volume never deletes catalog rows | implemented | Library Paths |
| Store-first guardrails | External file-tag changes surface as drift for review instead of being silently re-imported; writing tags to files becomes an explicit Tag Export (ADR 0024) | next | Application Store, Tag Editing |
| Store backup / export / restore | Back up, restore and export the Store; write tags to files only on explicit request | next | Application Store |
| Scale hardening | Catalog, scan, Fidelity Pass and Fingerprint Pass hardened for the 100k–1M-track / 5–20 TB envelope spread across drives and a NAS | next | Library Scanning |
| Clear Library | Wipe the indexed collection (Tracks, albums, artists, play history) while preserving playlists and settings | implemented | Application Store |

**Library Paths.** A Library Path is one fact-set and one lifecycle for Local, Removable and Network roots: registration, readiness, Watch State, its running filesystem watcher, and its rows in the Store. Each record keeps a stable local id, display label, last mount path, path inside the volume, Path Type, volume identity source and value, path identity policy, last-seen time, and forgotten flag. On macOS and Windows, "Add Library" opens the native OS folder picker; on Linux it is a validated text input with autocomplete and clear errors. Folders can also be dropped onto the window. Adding an existing path is a no-op; **Remove** deletes the Library Path and its catalog rows, never the files on disk, while **Forget** hides the active registration and keeps its rows so **Locate** can re-enable it. Removing a path leaves Playlist references dangling, matching the existing contract.

**Library Path readiness, identity and relocation.** Local roots are available by path; removable roots require the same stable volume identity (Windows volume GUID, macOS filesystem UUID, Linux by-uuid, or a label fallback only when no stable identifier exists) and never match on drive letter, mount name or path alone; network roots match a configured network identity or are path-only until one is configured. Volume identities are observed by the platform volume adapter and applied continuously, so an unplugged drive shows `Label · not connected`, a drive that returns at a different path shows relocation-pending (`connected at a different path`), and a different volume at the old path shows a conflict — no raw internal state name appears in Settings. The row offers Path Type (Local / Removable / Network, with an advisory suggestion), Locate, Diagnostics (observed identity, policy and path key), Forget and Remove. Locate opens the system folder picker (a relocation-pending row opens the preview directly). Readiness stays independent of Watch State, and an unavailable volume keeps its cataloged Tracks; scans, Scan All and analysis passes skip it, and playing an unavailable Track fails cleanly without removing its history or Favorite state. A returning removable drive never rewrites paths automatically: the listener opens a read-only preview naming the old and new roots, volume identity, affected Track/Playlist/Fingerprint/Fidelity/duplicate-edge counts, missing files and any collision, then confirms one atomic Store transaction that moves every path-keyed row and rebinds the watcher. Confirmation is refused while a scan, analysis pass, affected playback queue, stale preview or collision would race or corrupt the rewrite. Cancel writes nothing. No drive-local database or cache exists.

**Library Scanning.** Each root is walked recursively and every file with a supported audio extension is indexed. Scans run off the UI thread; a Track's identity is its full file path, so the same file is never indexed twice. Batches of about ten Tracks commit incrementally, so an interrupted scan keeps everything already committed; rescans are incremental. A scan of an unavailable root is refused or reported as a clear failure rather than completing with zero files, and each durable batch rechecks root availability so an unplugged volume cannot commit a stale partial batch. A successful manual scan raises a silent OS notification when system notifications are on, and a failed scan shows an in-app Error card. While any root is scanning, Settings → Library offers **Cancel scans** to cancel every running root, and each scanning root row offers **Cancel** for that root alone; cancelling keeps every committed batch, returns the row to idle readiness, and publishes no completion.

**Metadata Import.** Tags are read with lofty: title, artist, album, album artist, genre, year, and track number. ReplayGain's four values — track gain, track peak, album gain, album peak — are read too, including the R128-convention tags Opus carries per RFC 7845. The album artist field drives album grouping (with a fallback to the track artist), which keeps compilations coherent. Files with missing tags still index and play. Under the Store-first decision, this import happens at first catalog; file tags are afterwards an export target, not the authority.

**Cover Art Resolution.** Cover resolution follows a deterministic priority: embedded artwork in the file's metadata first (ID3v2 APIC frames, FLAC/Vorbis picture blocks, M4A covr atoms), then a case-insensitive filesystem fallback in the Track's directory — `cover`, `folder`, `album` or `front` images in JPEG or PNG, in that name priority order. Images decode on a background thread, each display size is kept as a Thumbnail on disk, and oversized or corrupt images fall back to a placeholder. Online artwork lookup does not exist in v1.

**Library Persistence.** The Library — Tracks, Artists, Albums and per-track play history — lives in the Application Store (`riff.sqlite3`) in the platform data-local directory. Every logical change commits as one small durable transaction. The library is available at launch and read through Session Projections over store queries, so it is browsable on the first frame instead of waiting for a disk walk. A missing store starts fresh; a corrupt one is set aside automatically (preserved beside a fresh copy) and the app continues.

**Tag Editing.** Tags are shown and edited in the Properties pane's inline editor: Title, Artist, Album, Album Artist, Genre, Year, Track Number. An Album readout aggregates each field across its Tracks (the shared value; `Mixed across N tracks` when they disagree; `(none)` when none carry it), and saving applies the changed fields to every Track as its own durable change, so a batch may partially fail and the failure is reported. Right-clicking a Track offers **Edit Tags**, which selects the Track and focuses the editor's first field. Every edit commits to the Application Store only (ADR 0024): the Store keeps imported file tags separate from the user's sparse edits and merges them into one effective Track, so no audio file is touched. Blanking a dirty field records an explicit clear that survives rescans. Writing metadata back into audio files is a separate, explicit Tag Export, still on the [roadmap](./roadmap.md).

**Clear Library.** Settings' "Clear Library" action, guarded by a confirmation dialog, wipes the indexed collection — Tracks, albums, artists and play history — while playlists and settings remain; entries pointing at wiped Tracks stay in playlists and recover when the files return. Because the Store is the source of truth, Clear Library also removes metadata and analysis that may exist only in the Store; keep a backup or export before using it.

## Verification and Audit

The evidence riff records about the files themselves, and the review surfaces built on it.

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Fidelity Pass | Decode Library Tracks and record measured Fidelity Passports; after-scan preference and force re-analysis live in Settings → Advanced; coverage, start/cancel, progress and settled status live in the Flagged Tracks pane | implemented | Library Persistence |
| Fidelity Passport & Findings | Per-Track evidence: measured faults (clipping, truncation, FLAC checksum mismatch) and `Possible` provenance readings (transcode, upscale, inflated bit depth); no score, confidence colour or `fake` label | implemented | Fidelity Pass |
| Flagged Tracks | Left-rail tool tab listing every analyzed Track with a Finding or failed analysis, with the four-count coverage header; read-only review | implemented | Fidelity Pass |
| Fingerprint Pass | Library-wide acoustic fingerprinting and matching in durable batches; resumable; shares the background work budget and cancel tree with the ReplayGain and Fidelity Passes | implemented | Library Persistence |
| Duplicate Groups / Duplicate Tracks | Verified pairwise-clique groups of Tracks with different paths whose recorded audio is the same recording; split tool with scope selector, search, sort, coverage, group review and explicit resolution | implemented | Fingerprint Pass |
| Collection-wide audit | Problem lists across the whole collection: fake lossless, duplicates, gaps and suspicious tags | next | Fidelity Passport, Duplicate Groups |

**Fidelity Pass and Findings.** The Fidelity Pass decodes Library Tracks and stores a **Fidelity Passport** in the Application Store. Findings are evidence-backed statements: direct measurements (`Clipped`, `Truncated`, a FLAC checksum mismatch) and provenance readings (`Possible transcode`, `Possible upscale`, `Possible inflated bit depth`), plus one `Could not analyze` statement for a failed analysis. Every provenance Finding says `Possible` — there is no score, probability number, confidence colour or `fake` label. A clean result is `No flags found` with the note `A clean spectrum is not a certificate of lossless provenance.` A Track analyzed at an older analysis version counts as unanalyzed. The Fidelity pane's header carries an `Analyze` action while a Track is selected that re-runs targeted analysis for that Track. The Flagged Tracks tab lists every Track with a Finding or failed analysis and carries the pass run controls in its pane; its after-scan preference and force re-analysis option live in Settings → Advanced.

**Duplicate Tracks.** riff finds duplicate Tracks by their recorded audio, not by tags or file bytes. A **Fingerprint Pass** decodes Tracks through `chromaprint-next` behind the `AudioFingerprinter` port, stores compressed fingerprints in the Application Store (never in file tags), and matches pending Tracks through first-party blocking and verification at the fixed Gate 0 threshold (ADR 0023). A **Duplicate Group** is a maximal clique of size ≥ 2 over verified edges: every pair in the group verifies, so a chain of matches does not join Tracks that do not match each other. The Duplicates tool tab shows verified groups only, with scope, search, sort, coverage, a per-copy selection model (checkbox, plain click, Ctrl/Cmd-click to toggle, Shift-click for a range) with an always-visible Trash action and an armed move-to-Trash confirmation, per-copy Reveal in folder, Not a duplicate with undo/restore, failed-read review with retry, and the shared Fingerprint Pass control.

## Cleanup (Phase B — planned)

Explicit, previewed, reversible operations carried out from inside riff, only when the user asks.

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Duplicate resolution | Select copies to remove in a Duplicate Group by checkbox, plain click, Ctrl/Cmd-click or Shift-click, then confirm the move-to-Trash from the always-visible Trash action; never automatic | implemented | Duplicate Groups |
| Tag repair | Fix missing or inconsistent tags inside riff; Store-first and previewed | planned | Tag Editing |
| Rename / move | Reorganize files into a chosen folder/filename structure | planned | Library Scanning |
| Preview and undo | Every cleanup action shows what will change before it runs and can be reversed | planned | — |

File mutations from cleanup are explicit and previewed; nothing runs automatically.

## Playback

The full local player stays inside riff. Manager surfaces lead and player features are not a priority.

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Multi-format Decoding | Decode MP3, AAC (raw ADTS and M4A, including ALAC), Opus, FLAC, OGG Vorbis and WAV via symphonia; streaming decode | implemented | — |
| Playback Control | Play, pause, stop, seek and volume through cpal output | implemented | Multi-format Decoding |
| Playback Queue | Ordered queue, next/previous, shuffle, repeat | implemented | Playback Control |
| Gapless Playback | Pre-decode the next Track for gap-free transitions at Track boundaries | implemented | Playback Queue |
| ReplayGain Normalization | Track- or album-gain leveling from Store values, peak-capped per mode, opt-in | implemented | Playback Control |
| ReplayGain Pass | Measure tracks and albums (ReplayGain 2.0 / BS.1770) and commit the values; writing tags to files is an explicit export under ADR 0024 | implemented | Metadata Import, Library Persistence |

**Multi-format Decoding.** MP3, AAC in M4A containers (including ALAC), Opus in OGG containers, FLAC, OGG Vorbis and WAV are supported. Decoding is streaming — even very large FLAC files are read packet by packet — and failures surface as structured errors naming the file and the reason, never as crashes. Output always opens at the device's default sample rate; the requested rate is not negotiated with the device.

**Playback Control, Queue and Gapless.** A dedicated audio engine owns the decoder and the cpal output stream; decoded samples flow through a bounded shared ring buffer. Standard transport covers play, pause, resume, stop, seek and volume; the queue supports next/previous, shuffle, repeat and explicit insert/append. About two seconds before the current Track ends, the engine starts pre-decoding the next entry to make same-format handoffs sample-continuous; a different-format or shuffled successor falls back to the ordinary gapped path.

**ReplayGain Normalization.** When enabled, the pair chosen by the ReplayGain Mode — Track (the default) or Album, falling back to the Track pair when the Album value is absent — is applied at the volume-scaling stage, capped by the Mode's peak so a boost cannot push samples into clipping. The toggle is opt-in and a change takes effect on the next Track; unmeasured Tracks play untouched at their native level.

**ReplayGain Pass.** riff measures loudness itself — ReplayGain 2.0 (BS.1770 against a −18 LUFS reference, true-peak measurement; ADR 0013). A targeted pass runs from the Track menu (one Track's values) or the Album menu (the Album's aggregate over its Track set, or every member's own values) and ignores the Settings state. A library-wide pass runs from Settings → Advanced, gated by the track-values and album-values checkboxes with an optional Force re-measure, and also runs automatically after every completed Library Scan when enabled, filling in only unmeasured Tracks. Progress, an outcome report and a cancel control are available while it runs. Under ADR 0024, measurement commits Store facts in durable batches and never writes an audio file; writing ReplayGain tags to files is an explicit Tag Export.

## Browse, Playlists and Discovery

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Library Browser | Section-driven elastic columns: Artists → Albums → Tracks; Genres → Artists → Albums → Tracks; All Tracks and a folder tree; foldable Properties readout | implemented | Library Search, Library Persistence |
| Folders Browse | Folder tree mirroring disk; tracks under a folder; folder playback | implemented | Library Scanning |
| Custom Playlists | Named, ordered playlists: create, rename, delete, add from any listing, reorder; missing files stay visible struck-through and are skipped in playback | implemented | Library Persistence |
| Built-in Smart Playlists | Locally generated discovery lists from play history (Recently Added, Most Played, Never Played, Lost Gems) | implemented | Library Persistence |
| Custom Smart Playlists | User-authored Rules in all-of/any-of Rule Boxes nested up to seven levels; stored as collection data (ADR 0021) and recomputed from the Library on open | implemented | Library Persistence |
| Smart Playlist Rules | Matchable Fields over tags and play history, with comparisons and AND/OR Rule Boxes | implemented | Custom Smart Playlists |

**Library Browser.** The library stage is elastic: columns follow the selected facet and the drill-down depth instead of a fixed three-pane shape. Artists drills Artists → Albums → Tracks; Albums drills Albums → Tracks; Genres drills Genres → Artists → Albums → Tracks; All Tracks, playlists, Smart Playlists and the folder tree render one full-width listing. Every Track listing draws the same Track row, with the same row menu, context and actions. The Track's identity is independent of which listing shows it.

**Smart Playlists.** Built-in discovery lists are computed from local play history: Recently Added, Most Played, Never Played and Lost Gems. Custom Smart Playlists are authored in the Smart Playlist editor — Rules of one Matchable Field, a comparison and a value, combined in all-of / any-of Rule Boxes inside a Root Box, nested up to seven levels deep. Membership is derived on demand; the list is not stored. Three behaviours are deliberately left as they are in v1: `.m4a` classifies as lossy for the `Lossless` Rule (the Fidelity Passport reads the real codec and reports ALAC as lossless); non-Latin tags do not fold case in Rules (SQLite ASCII folding); and a Rule naming an unknown field or comparison stays visible as an Unreadable Rule and blocks saving until removed.

## Interface and Accessibility

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| Main Application Window | Desktop window; platform-shaped chrome; close-to-tray hides to the tray with playback continuing | implemented | — |
| Command-Line Interface | The same `riff` binary takes one-shot noun-verb commands: `path` manages Library Paths (including a relocation preview and confirm), `scan` scans roots to completion, `library` reads the collection and its maintenance writes (`favorite`, `clear --force`, `rebuild-path-keys`), `playlist` and `smart` manage playlists, `tag` writes a track's tags, `replaygain` and `fidelity` run the analysis passes, `fingerprint` runs and clears acoustic fingerprinting, `duplicate` reads and resolves duplicate groups, `cover` clears the Thumbnail cache, `settings` reads and changes the exposed operational settings; no arguments opens the app, arguments run one command and exit without a window; `--json` prints one parseable document, `--store` points at another Application Store; results on stdout, diagnostics on stderr | implemented | Application Store |
| Tool Rails and Panes | 40px left and right rails with foldable 280px/300px in-flow panes: Library, Smart Lists, Playlists, Duplicates, Flagged Tracks, Settings on the left; Properties and Fidelity on the right | implemented | Main Application Window |
| Titlebar Search | Global "Search your library…" field on every screen; Ctrl+K activates Library and focuses it; Escape dismisses | implemented | Library Search |
| Player Control Bar | Transport, progress with seek, volume with mute, shuffle and repeat | implemented | Playback Control |
| Now Playing | Stage override with large art, full metadata and the up-next queue | implemented | Playback Queue, Cover Art Display |
| Properties Pane | Right-rail readout and inline tag editor for the current selection | implemented | Tag Editing |
| Settings | Six pages: Library, Playback, Appearance, Language, Advanced, About | implemented | Main Application Window |
| Keyboard Accessibility & High Contrast | One keyboard traversal cursor, visible focus rings, Ctrl+B/Ctrl+I pane toggles, Alt+Up/Down rail reorder, F1/? shortcut sheet, dark/light/system and high-contrast themes | implemented | Main Application Window |
| Reduce Motion | Removes riff's own animation while preserving state changes; honours the OS Reduce Motion setting for native surfaces | implemented | Main Application Window |
| Localisation | The whole app follows the OS locale and preferred-language list, falling back through shorter tags to English; 17 dictionaries (English, Polish, Czech, German, Spanish, French, Italian, Dutch, Portuguese (Brazil), Russian, Ukrainian, Swedish, Turkish, Japanese, Korean, Simplified Chinese, Traditional Chinese) are compiled in and every user-facing string is a typed key | implemented | Main Application Window |

**Main Application Window.** The UI runs on the nsh stack; window size and position persist. On Windows and Linux the window is frameless with riff-drawn caption controls; on macOS it keeps the native title bar and traffic lights (ADR 0005). Closing the window hides it to the tray while playback continues (unless "Quit on close" is on).

**Command-Line Interface.** The `riff` binary is also a one-shot console front end: with no arguments it opens the app exactly as before, and with arguments it runs one command and exits without opening a window or initialising the UI toolkit. The grammar is a two-level noun-verb tree, `--json` prints one parseable JSON document instead of aligned human text, and `--store <PATH>` points the command at a specific Application Store. Results go to stdout, logs and errors to stderr, and the exit code distinguishes a success (0), a runtime failure (1) and a usage error (2). `path` manages the Library Paths — list, add, remove (which requires `--force`), forget, restore, kind, watch, watch-all and network-identity — and a path argument matches stored records by exact path first, then by canonicalised equality. `scan` submits a manual scan for each named Library Path, or for every active root when none is named, and waits for every root to settle; a failed root reports its reason and exits 1. `library` reads the collection — `stats`, a paged `tracks` listing with query, sort, limit and offset, `track`, `artists`, `albums`, `genres`, `folder`, `flagged` and `passport` — and track ids are the full file path. `playlist` creates, renames, deletes and reorders user playlists, reporting added and skipped counts and refusing an order that is not a permutation of the current entries. `smart` lists the six built-in kinds and every custom list, authors a custom list from a JSON rule document — a box is `match` plus `rules`, a leaf is `field`, `op`, an optional `negate` and an optional `value` — and reports the tree and its match count back in the same document shape. `tag set` writes a track's descriptive tags, the file first and the Application Store second. `replaygain` runs the `ReplayGain` Pass — one track, an album's members (per-track values by default, the album aggregate with `--aggregate`), or the library-wide pass over the values `--track-values` and `--album-values` enable with `--force` re-measuring — and reports the measured, skipped and failed counts plus the first failure. `fidelity` runs the Fidelity Pass for one track or the whole library (`--force` re-analyzes fresh rows) and `fidelity inspect` prints one track's spectrogram dimensions, duration and maximum frequency with its loudness histogram, never the raw image grid. `fingerprint run` runs the Fingerprint Pass over the whole library or one Library Path (`--root`), retrying that scope's unreadable tracks with `--retry-failed`, and `fingerprint clear` deletes one Library Path's stored analysis. `duplicate list` reads the Duplicate Tracks projection — coverage, groups and copies — for the whole library or one Library Path (`--root`), `duplicate ignore` records a pair as not a duplicate and `duplicate restore` removes that record. `library favorite <TRACK_ID> <on|off>` sets or clears one track's favorite flag, `library clear --force` wipes the catalogued collection (the guard names `--force` and changes nothing), and `library rebuild-path-keys` recomputes the indexed path keys. `cover clear-cache` clears the Thumbnail cache and exits 1 with the reason when it cannot. `settings list` and `settings get <KEY>` read a fixed registry of operational settings — `volume`, the operational booleans, `appearance`, `replaygain_mode`, `repeat_mode`, `scan_formats`, `load_profile` and `language` — and `settings set <KEY> <VALUE>` writes one field through the scalar row; window geometry and tool-rail layout keys are never exposed. `path relocate <ID> <CANDIDATE>` previews a Library Path relocation without changing anything, and `--confirm` applies the same previewed draft, refusing when the draft is not confirmable or concurrent work blocks it. Read-only commands open the store through a lightweight view session that starts no workers, watchers or audio engine; every command that changes state or runs background work spawns the full runtime and shuts it down through the lifecycle on every exit path.

**Tool Rails and Panes.** The left rail holds Library, Smart Lists, Playlists, Duplicates, Flagged Tracks and Settings; the right rail holds Properties and Fidelity. Every tab shows its rotated title at all times; the active tab keeps its raised band whether its pane is open or folded. Left-rail tabs reorder by drag or Alt+Up/Down and persist; the right rail has no reordering. The left pane starts open, the right pane starts folded with Properties active; selection never auto-opens a pane.

**Titlebar Search.** A single search field lives in the shared titlebar on every screen. Ctrl+K activates the Library and focuses it; typing filters the open Library section by artist, album artist, album and title in real time; Escape dismisses.

**Localisation.** Every user-facing string in the shell, the screens, the menus, the tray and the OS notifications renders through a typed key from the `riff-i18n` crate, which compiles its per-locale, per-namespace dictionaries into the binary. By default the app follows the OS locale and the ordered preferred-language list, falls back through shorter tags to English, and re-renders when the locale changes at runtime; Settings → Language persists an explicit choice that wins over the OS preference and restores on the first frame. The shipped dictionaries are English, Polish, Czech, German, Spanish, French, Italian, Dutch, Portuguese (Brazil), Russian, Ukrainian, Swedish, Turkish, Japanese, Korean, Simplified Chinese and Traditional Chinese, each listed in the picker under its own name. Counted messages pick their grammatical form through ICU plural categories. Backend errors and notices cross crate boundaries as a key plus an opaque, never-translated detail, and backend log lines stay English. A source rule in the architecture gate bans translated string literals outside the translations crate, and the rendering path takes a key, so a raw literal does not typecheck.

**Player Control Bar and Now Playing.** The always-visible bottom bar carries previous / play-pause / next, a click-to-seek progress bar with elapsed and total time, a volume slider with mute (restoring the previous volume), shuffle and repeat; Stop is available in advanced mode. Now Playing is a stage override: large cover art, the full metadata set and the up-next queue with clickable rows; closing it returns to the active left tab's view.

**Properties and Settings.** Properties is the default right-rail readout for the selected entity or Track: art, title, secondary line, tag rows and detail rows, plus the inline tag editor. The right pane is shared with Fidelity and has one open/folded state. Settings lists its six pages in the pane and renders the selected page in the stage.

**Keyboard Accessibility & High Contrast.** Every surface is reachable from the keyboard through one traversal cursor with visible focus rings. Track-row verbs have keys (play, play next, add to queue, favorite, row menu, playlist reorder/remove, queue promote/remove), transport has shortcuts, and Escape has a documented order. Dark, Light, System and both High Contrast themes are available and persist.

**Reduce Motion.** A Reduce motion preference removes riff's own interface animation (hover washes and state colours land on the first frame; authored entrances are omitted; the spinner holds still) and honours the OS setting for native surfaces.

## Platform Integration

| Feature | Summary | Status | Depends On |
|---|---|---|---|
| System Tray Icon | Hide-to-tray, restore, playback controls and quit on all desktops; GNOME needs the AppIndicator extension | implemented | Main Application Window |
| Linux Folder Picker | Validated text-input folder picker with autocomplete and clear errors | implemented | Library Paths |
| Cross-platform Support | Windows, macOS and Linux window, audio and integration support; all three are first-class from day one | implemented | Main Application Window |

**System Tray Icon.** riff lives in the system tray through nsh's desktop services. The close gesture hides the window to the tray with playback continuing; the tray menu offers Play/Pause, Next, Previous, Show riff and Quit. On Linux the tray is a StatusNotifierItem; KDE Plasma hosts it natively and GNOME needs the AppIndicator extension.

**Linux Folder Picker.** On Linux, where the native-dialog dependency stack is not assumed, adding a Library Path is a text input with autocomplete and validation; nonexistent paths and non-directories get clear error messages.

**Cross-platform Support.** The same binary pattern builds and runs on all three platforms: cpal selects ALSA/PipeWire/PulseAudio on Linux, WASAPI on Windows and CoreAudio on macOS. Windows, macOS and Linux are all first-class from day one (build, test and release all three).

## Deferred / Future

These capabilities are considered and not part of v1. The order for committed work is in [./roadmap.md](./roadmap.md).

- **Online tagging tool** (on the list, not v1) — explicit, user-triggered MusicBrainz/Discogs lookups; accepted values are written into the Store. No background network traffic.
- **Streaming** — not part of the plan for now; may be considered later.
- **Equalizer / audio effects** — per-band EQ, reverb and similar; not a priority.
- **Lyrics display** — embedded or fetched lyrics; not a priority.
- **Out of scope for v1:** drive-local databases or caches on removable media (removable drives are Library Paths in the Application Store); multi-user/server/mobile deployments, institutional preservation compliance workflows, new player-feature investment, monetisation/GTM.
- **Permanently out:** accounts, telemetry, phone-home; DRM; CD ripping or conversion.
