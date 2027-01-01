# Data Flow

This document walks through the primary runtime flows in riff — playing a track, scanning a library, editing tags in the Store, resolving cover art, reading a paged listing, answering a column action, running a Fingerprint Pass and reviewing Duplicate Tracks, clearing analysis data for a Library Path, and relinking a removable Library Path — as step-by-step sequences. Each flow crosses several threads and crates; the filenames referenced are the real ones in the workspace. For the threads involved and the constraints that govern them, see [./threading-model.md](./threading-model.md).

## Flow 1: Play a Track

This is the central flow. It begins with a click in the UI and ends with samples reaching the audio device, with the Playback Coordinator auto-advancing when the track finishes.

```
User clicks "Play" in the UI (riff-gui/src/ui/)
  -> The UI's Box<dyn Transport> dispatches the intent: the ChannelTransport
     sends PlaybackCommand::Play(track_id) on the command channel (a dispatch is
     not an event; the event inbox carries only the store stream and notices)
  -> Audio engine thread (AudioEngine::run in riff-playback/src/infra/audio_engine.rs)
     receives the command
   -> Engine locks PlaybackSession and resolves the Track through the
        PlaybackLibrary port (the Application Store is the sole authority for
        track metadata; a store miss drops the play request)
        (if the queue is empty, the engine's one start rule fills the queue:
        the Library's Track ids in canonical path order become the queue,
        Continuation makes the requested track current, and shuffle resets)
  -> SymphoniaDecoder (minted by the injected DecoderFactory) is initialized on
       the track path and reports the stream's format (sample_rate, channels)
  -> output.start(format) starts the cpal stream — under the hood the
       initialize/start pair owns the device-default-rate fallback (common on
       Windows WASAPI shared mode at 48 kHz)
  -> Engine sends PlaybackUpdate::StateChanged(Playing) and PlaybackUpdate::TrackChanged(track_id)
  -> Decode loop begins (push model, on the engine thread):
       a. decoder.next_frames decodes a chunk of up to 4096 interleaved samples
       b. ReplayGain factor scaling is applied in place when enabled
       c. output.write(samples) pushes them into the lock-free ring buffer
          (a blocking write when full — this is the backpressure point)
       d. PlaybackUpdate::PositionChanged is sent, computed sample-accurately
       e. Command poll: try_recv for Pause / Stop / Seek / volume changes (10 ms cadence)
  -> cpal callback thread (OS audio thread): pops samples from the lock-free ring
     buffer and writes them to the device; never blocks, never locks
  -> On EOF (decoder's next_frames returns None):
       send PlaybackUpdate::TrackEnded, then drain the buffer through the callback
       before stopping; a Stop command during drain discards the remaining samples
  -> Playback Coordinator thread (riff-playback/src/app/playback_coordinator.rs)
     receives each PlaybackUpdate and mutates PlaybackSession
  -> On TrackEnded, the coordinator commits the play history through the
     LibraryMutationStore port, then decides the continuation: repeat-one replays
     the current track, a successor is played via PlaybackCommand::Play(next_id),
     and otherwise the state is set to Stopped
  -> UI reads the session structs each frame for the progress bar, play state,
     and any notice message
```

The `Resume` path works the same way: the engine remembers the current track id and the paused position, and on resume it re-issues `Play(track_id)` and seeks to the stored position before continuing.

## Flow 2: Scan a Library

Scanning is triggered from the settings view and runs entirely on the serial scan worker thread. The UI stays responsive by polling the outcome stream.

```
User clicks "Scan" (or "Scan All") in the settings view (riff-gui/src/ui/settings.rs)
  -> UI marks the path Scanning in LibrarySession and requests the scan through
     the Scans seam (ScanService::request in riff-library)
  -> Library scan coordinator thread (composition.rs) starts one root job with
     its own child CancelToken (a child of the scan service token in the root
     CancelToken tree); each root job takes background permits from the shared
     WorkBudget
  -> AudioFileScanner (riff-infra/src/filesystem/scanner.rs) walks the directory
     tree with walkdir and returns all audio file paths; each top-level
     directory-walk chunk acquires one background permit and observes the
     root's CancelToken (and the worker stop lever) while waiting
   -> The store freshness filter keeps paths whose metadata is already current
        (one indexed lookup per path through the LibraryQueryStore); if the
        check errors, the path is scanned anyway (fail-open)
        It is gated by the store's metadata version, read ONCE per scan through
        the same port and never per path: while the recorded version is behind
        the binary's `METADATA_VERSION`, every path in the batch is treated as
        fresh, so a tag added since the store was last written reaches a
        library indexed before the column existed
        -> For each chunk of ~10 new/changed paths:
             -> build_tracks(chunk, &LoftyMetadataReader) from riff-library reads
                tags, duration, cover source, and format; per-file failures are
                logged and skipped so a scan never aborts on one bad file
             -> The chunk commits as ONE immediate durable transaction through the
                LibraryMutationStore port (apply_scan_batch): the scanned tags
                upsert track_source_tags as the imported base, any stored
                track_tag_edits overrides re-apply over that fresh base, and the
                effective tracks row plus its search_text, album keys, genres and
                parents are projected in the same transaction; play history is
                preserved for known tracks. A new Track also imports the file's
                four ReplayGain tags, while a known Track never has its stored
                ReplayGain values rewritten by a rescan
             -> On success the store bumps the session generation counters, so
                Session Projections refetch on the next frame
             -> ScanOutcome progress is reported to the UI's outcome stream
  -> When all chunks are processed, the scan records its summary and stamps
     the store's metadata version forward through the mutation port — only on
     this completed branch, so a cancelled or failed scan leaves the store
     behind and the next scan finishes the re-read — then the terminal
     ScanOutcome reports the total
  -> UI sets the path status to Scanned(total), settles a completion toast, and
     renders the refreshed views
```

A cancellation request cancels the root's child `CancelToken` (cancel-all cancels every active root token; shutdown cancels the root token, cascading to the service and every root), which the scanner's chunk permit waits and boundaries observe; the service keeps every already-committed batch (an interrupted scan never rolls back committed work). If a commit fails, the outcome stream reports the failure and the path status is reset. Neither a cancellation nor a failure stamps the metadata version. The scan worker never touches the session structs: it reads the store through the query port and commits through the mutation port.

Root availability gates the same flow. Before dispatching an automatic watcher rescan the service consults `RootAvailability` (a root whose Library Path is unavailable, relocation-pending or conflicting is skipped silently), and a manual scan of an unavailable root reports `Library Path unavailable: <path>` instead of walking an absent mount or succeeding with zero files. The worker rechecks the root before each durable batch, so an unplug during a scan fails at the next check rather than committing a stale partial batch. ReplayGain, Fingerprint and Fidelity passes consult the same `RootAvailability` adapter and skip unavailable roots' Tracks without reporting analysis failures; their catalog rows stay visible.

Watched folders feed the same seam from the other side: the filesystem-event forwarder hands each already-debounced batch to the Library Path module (`library_paths.rs`, riff-backend), which owns the installed live watcher and the deferred-rescan ledger and requests rescans through the shared `ScanService` — a manual scan and a watch-triggered rescan are the same flow.

Settings' **Clear Library** is the manual equivalent of a version-lag re-read: it drops the collection so the next scan indexes every file from scratch again. The version exists so a metadata-shape change does not require that — the user keeps their play history and favorites through the backfill.

## Flow 2a: Edit Tags (Store-only)

Tag editing never touches an audio file. The descriptor edit and any ReplayGain edits commit in one Application Store transaction; audio files are read-only until an explicit Tag Export.

```
The listener edits fields in the Inline Tag Editor (Track or Album scope)
  -> TagDraft::changed_from builds a sparse TagEdit (Set/Clear per field) and
     sparse ReplayGainTags; an Album scope submits one request per Track
  -> TagEditService::submit sends TagEditRequest { track_id, edit, replaygain }
     to the dedicated Tag Edit worker over its unbounded channel
  -> TagEditWorker::process calls LibraryMutationStore::apply_tag_edit(id,
     edit, replaygain); no MetadataWriter and no audio file path are involved
  -> SqliteStore opens ONE immediate durable transaction:
       a. resolve the Track's current effective row; unknown -> TrackUnknown
       b. compare each requested field with the current effective value; a Set
          that matches the displayed value and a Clear of an absent field are
          no-ops. Apply the sparse ReplayGain fields the same way
       c. if nothing changed -> Unchanged (no write, no generation bump)
       d. ensure track_source_tags has the imported base row, then upsert the
          changed field rows in track_tag_edits (value or NULL/NULL tombstone)
       e. merge the base tags with the overrides as the effective Track and
          project tracks + derived search_text/album keys/parents/genre counts
          through the same scan projection path; write the sparse ReplayGain
          fields; re-derive affected albums' year/genre; drop empty parents
       f. return Applied, which bumps the Library generation so Session
          Projections refetch their rows
  -> TagEditOutcome::Saved (or Failed with the keyed Store reason) returns over
     the poll channel; the UI pump settles the inline status and one toast
     naming Tracks, not files
```

A `Clear` writes a tombstone row, so a later rescan that changes the imported base tag still reads as absent; deleting a Track or clearing the Library cascades the edit rows with the Track. `MetadataWriter::write_tags` is reserved for the future explicit Tag Export and is not called by this flow.

## Flow 3: Resolve Cover Art

Cover resolution is asynchronous. The UI requests a cover, the cover service worker resolves and decodes it, and the UI uploads the result to an egui texture the next time it polls.

```
A track becomes current or is selected for display (riff-gui/src/ui/)
  -> the UI sends a cover request through the Covers seam (CoverService in
     riff-library), skipping tracks whose texture is already cached
  -> Cover service worker thread (composition.rs) receives the request
  -> It resolves the art through the CoverResolver (riff-library), which asks
     LoftyMetadataReader::read_cover_source(path) for the cover source
  -> Priority: embedded art first, filesystem fallback second
       -> If CoverSource::Embedded(bytes): ImageCoverLoader decodes the bytes to RGBA
       -> If CoverSource::None: CoverResolver scans the track's directory for a cover image
          (cover.jpg/png, folder.jpg/png, album.jpg/png, front.jpg/png — case-insensitive)
          and, if found, ImageCoverLoader decodes that file
       -> If CoverSource::Filesystem(path): ImageCoverLoader decodes that file directly
  -> The resolved Source's file (the image itself for a folder cover, the track's
     own file for embedded art) names a rung in the Thumbnail cache:
       -> hit: the stored JPEG/PNG is handed to the same decode-and-fit step, and
          the source file is never read or decoded — but an *embedded* cover has
          still cost the lofty tag parse that produced the bytes
       -> miss: decode as above, then encode and store the rung (a failed store is
          logged and ignored; it must never fail the resolve)
     Keyed on the Source rather than the track, so every track of one album shares
     the folder cover's ladder. Nothing is stored for an artless result.
  -> The decoded image is delivered to the UI over the response poll. The service
     keeps no decoded cover between requests; its only in-memory cache is the
     artless-verdict LRU (`negative`), capped at `COVER_CACHE_CAP`
  -> UI drains the response channel:
       -> builds an egui::ColorImage from the RGBA bytes and loads it as a texture
       -> inserts it into cover_textures and touches the LRU, then trims the map
         back inside both bounds: `COVER_CACHE_CAP` entries *or*
         `COVER_TEXTURE_BYTE_BUDGET` bytes, whichever is reached first. The shared
         placeholder tile is exempt from both.
  -> Subsequent frames fetch the texture from that in-memory LRU without asking at
     all; a frame that finds nothing there gets a placeholder plus a request, and
     a request that the disk already answers costs one stat and one open
```

If resolution fails at any point, the worker logs a warning and reports no image, so the UI displays no cover rather than surfacing an error; the service's negative cache keeps artless tracks from being retried over and over.

## Flow 4: Read a Paged Listing

Every paged listing in the app — the flat All Tracks list, the search results, the hit-album and hit-artist roots, the three browse roots, and the two genre drill-downs — is read the same way. All of it happens on the UI thread, inside one frame, and none of it is a worker round trip.

```
A surface needs to draw a listing (e.g. the Artists column)
  -> It asks the Session Views seam (riff-backend/src/app/views.rs) TWO things:
       1. "how many rows does this listing have"  -> artist_count(direction)
       2. "give me row i"                          -> artist_row(direction, i)
  -> Both land on ONE Session Projection, the windowed-list projection
     (riff-library/src/app/projection/windowed_list.rs), keyed by the listing's
     query signature (which list, plus the A-Z / Z-A direction)
     -> The projection retargets: a keystroke, a genre switch or a sort flip
        changes the signature, which drops the cached rows and total even at an
        unchanged generation
     -> Each read declares itself on GenerationCache::level (riff-persistence
        src/levels.rs), which observes the generation ONCE, serves the cached
        answer while it is current, and otherwise loads and commits at that same
        epoch. A failed load leaves the cache untouched, so the next frame retries
     -> A row read aligns i down to the window size, reads one window if the one
        in hand does not already cover i, and returns that single row as a shared
        handle. A count read asks the store's page read for the listing's total
        and ZERO rows
  -> The store read (riff-infra/src/store/sqlite.rs) takes its connection once
    and returns a Page<T>: the total and the window, read as one fact. The seam
    takes the half it asked for; a count read discards no rows because it
    requested none
  -> On a store error the seam logs a tracing::warn! with its context and answers
    the projection's LAST GOOD row or total (or the default, None / 0, if there
    is none). The UI never sees a Result, and a header never blanks over rows
    that are still on screen
  -> The surface draws the row it was handed. It never learns the window size,
     the window a row lives in, or when a refetch is due
```

What this costs, precisely: **one count read plus one window read per listing per generation**, not one per row. The projection holds up to eight windows per query signature, so scrolling within those eight is served entirely from memory, and a row already in a window in hand is a refcount bump rather than a store round trip. The window size itself is private to the projection; the store is asked for a window and never told what a surface is paging by.

The one guarantee this does *not* give: a count and a window are two reads, so a committed write can land between them. What it does give is that both are stamped at the same generation, so a frame's header and its rows are never reading across a committed write — and, on failure, that each keeps its last good answer rather than blanking.

Folder reads use the same path identity rule as every root match: `folder_has_audio`, `folder_has_search_match`, `folder_track_count`, `tracks_in_folder`, `subdirs_with_audio`, `folder_paths_under`, and `track_ids_in_folder_tree` resolve the covering Library Path record's stored policy and select through the indexed `tracks.path_key` column with component-boundary membership, not raw path prefixes. A stored Track spelling that differs from the root only by case or Unicode form on a folding volume is still in the folder, while `m:/music2` is never inside `m:/music`. A policy change recomputes affected keys before reads proceed.

## Flow 5: Answer a Column's Action

Everything below happens on the UI thread after a column has painted, inside the same frame.

```
A list column's widget reports what the listener did (ui/browser.rs's BrowserAction,
or ui/detail.rs's DetailReport for the Tracks column)
  -> The owning render site hands the column's ONE stated identity to a shared
     dispatch binding (RiffApp::drain_root_actions / ::drain_drill_actions in
     riff-gui/src/ui/app/browser_pane.rs)
     -> The identity is ui::column::ColumnIdentity: its Section, the depth its
        rows select at, and its Scroll Memory slot. It was built where the column
        renders and is read here; nothing re-supplies it per action
  -> For each action, in the order it was reported:
       -> THE GUARD: column.note_scroll_for(&action) answers the column's OWN slot
          for an action that moves the selection, and nothing for one that does
          not (a sort flip). The same value the scroll handshake above used, so a
          list and its reset cannot name different slots
            -> ScrollMemory::note_selection_in(slot) — the module decides whether
               that slot's selection is drill bookkeeping
       -> Then the action itself, from one of three arms:
          Select(key)   -> apply_entity_selection(key, column, library)
                           -> the key's MEANING is decided by the column's Section
                              and depth, and library.select_at(depth, …) truncates
                              anything deeper
          ContextMenu   -> apply_collection_menu(key, intents, column, effects)
                           -> selects the row FIRST (opening a menu is what moves
                              the selection), then resolves the row's Track batch
                              through the seam AT DISPATCH TIME and applies each
                              collection-menu intent
          ToggleSort    -> root: flip library.browser_sort_desc
                           drill: flip library.drill_sort_desc AND
                                  scroll_memory.reset_drill_scroll(column.drill_slot())
```

The two arms are the one real difference between the shapes, and it is a rule rather
than a per-Column value: a drill Column's A–Z control lives above its list, so the flip is
content identity the list's egui state cannot see and the slot is forced back to the top; a
root's is not. Two Columns of the same shape therefore differ only in the identity they
state.

The Tracks column is deliberately not one of these six: its rows select Tracks, not
entities, so it asks no guard, and its menu report is answered by the per-app **Track-menu
host** rather than by this dispatch — see Flow 1's sibling note in
[../technical/architecture.md](../technical/architecture.md).

## Flow 6: Run a Fingerprint Pass and Review Duplicate Tracks

The Fingerprint Pass runs on its own worker thread and is started only by an explicit press. The Duplicate Tracks view reads stored results through the Duplicate Projection; pairwise matching never runs on the UI thread.

```
The listener activates the Duplicates left tab (shell/tool_tabs.rs::activate)
  -> shell/tool_tabs.rs::restore_tab calls
     screens/duplicate_tracks.rs::refresh_projection, which reads the active
     scope's projection immediately via SessionViews::duplicate_groups +
     duplicate_coverage and never starts a pass
  -> The left pane renders the scope selector (All folders + one entry per
     registered Library Path, policy-key membership), the pass control
     ("Find duplicates" / "Analyze remaining" / "Cancel" + live progress), the
     coverage line and the Duplicate Group rows; the stage renders the selected
     group's title and standard playable Track rows (with path, format,
     duration) — no page title and no Back button
  -> Pressing the pass control submits FingerprintCommand::RunPass through the
     Fingerprints front end (the Settings -> Library Duplicate detection card
     submits the same command)
  -> The Fingerprint worker thread takes the serial command
     -> Takes a fresh child run token from the root CancelToken tree and runs
        under the shared WorkBudget: one background permit per extracted
        Track, released before the coordinator commits, and one background
        permit for the whole match run, so it runs alongside the ReplayGain
        and Fidelity Passes instead of excluding them
     -> Selection (FingerprintPass::select_library_wide): read all Track ids and
        all BLOB-free fingerprint metadata, then classify each Track against its
        current source stamp (size and mtime):
          - no row, algorithm_version != CURRENT_ALGORITHM_VERSION, or changed
            source stamp -> decode and fingerprint
          - ready + matched = 0 at the current version and stamp -> match only;
            do not decode again
          - ready + matched = 1, or a current too_short / unreadable row -> skip
     -> Decode phase: selected Tracks are extracted in parallel through
        run_ordered_parallel, each Track taking one background WorkBudget
        permit around its AudioFingerprinter call
        (ChromaprintFingerprinter in riff-infra decodes through Symphonia,
        clamps f32 samples to 16-bit PCM, streams them to the chromaprint-next
        engine at the decoder's native rate and channels, and returns the
        compressed raw BLOB, measured duration, and algorithm version) as a
        typed Ready / TooShort / Unreadable outcome
        -> Every 10 Tracks (FINGERPRINT_BATCH_SIZE) commits one
           apply_fingerprint_batch transaction: DELETE any existing row for the
           path, then INSERT the new row with matched = 0; incident
           duplicate_edges cascade away. The commit bumps the fingerprint
           generation (never Library or Playlist, and no StoreChanged notice)
        -> Cancel/stop is checked at each Track boundary; every committed
           batch stays committed
     -> Match phase (match_pending): stream current-version ready rows in
        keyset pages of 256 (ready_fingerprints), decompress one BLOB at a
        time, and for each Track:
          - block against the transient banded index: 3 s duration window (2 s
            tolerance + 1 s safety); content-defined sampled 24-bit bands;
            posting lists over MAX_BAND_POSTING = 128 dropped; a pair becomes a
            candidate only with >= MIN_BAND_VOTES = 2 offset votes (jitter 1)
          - full-verify each proposed candidate at those offsets with the Gate 0
            threshold: Hamming distance <= 3/32, score >= 0.5, aligned >= 30
            sub-fingerprints, overlap ratio >= 0.5
          - verified edges are buffered until the scan over every
            current-version ready row finishes cleanly; then every 10 pending
            Tracks commits one apply_match_batch transaction with verified
            edges and matched = 1 landing together. An interrupted or failed
            match discards the buffers and leaves every pending Track at
            matched = 0 for the next Pass
     -> The worker sends FingerprintPassReport through the outcome poll and
        publishes (done, total) progress; the pump turns the settled report
        into a status line and toast
  -> While the Duplicates tab is active or Settings → Library is showing, the
     pump reads the projection through SessionViews (third port =
     FingerprintQueryStore, with the adapter's CURRENT_ALGORITHM_VERSION):
        DuplicateProjection builds a core snapshot (BLOB-free metadata plus
        maximal cliques over verified ready+matched edges, enumerated with
        Bron-Kerbosch) cached on the fingerprint generation with the Library
        epoch and algorithm version in its key (a Library cascade can delete
        fingerprint rows and edges), and a scoped view (groups whose every
        Track is under the scope root, scope coverage, and resolved Track
        rows) cached on the Library generation with the fingerprint epoch,
        scope, and algorithm version in its key
        -> Either generation bump invalidates the affected cache; a first read
           never reads the fingerprint BLOB column; the selected scope filters
           groups and coverage, while the Pass itself remains library-wide
  -> The UI repaints the groups, coverage line, evidence, and empty states;
     pending fingerprint, pending-match, too-short, failed, and stale-version
     Tracks never appear in a verified group
```

## Flow 7: Clear Analysis Data for a Library Path

Generated analysis data is cleared per Library Path from Settings → Library without removing the path, its Tracks, or any user data.

```
The listener presses "Clear analysis data" on one Library Path row in Settings
  -> Library (screens/settings/library.rs) -> Fingerprints::submit(
     FingerprintCommand::ClearAnalysis { root })
  -> The command travels the Fingerprint worker's serial channel; submitting a
     clear also cancels the pass run's child CancelToken, so a pass in flight
     returns at its next Track or candidate-batch boundary and keeps its
     committed batches
  -> The worker drains queued commands and serves a waiting clear first
     (moving a queued RunPass behind it), then runs the clear after any active
     pass has returned; a clear queued before a pass starts cannot be lost
  -> FingerprintPass::clear_under(root): one transaction deletes
     track_fingerprints rows under root using indexed policy-key membership
     (tracks.path_key component boundaries under the root's stored policy: the
     root or any descendant, never a byte-prefix sibling such as music2);
     duplicate_edges cascade through their foreign keys; the removed row count
     is returned and the fingerprint generation bumps only when rows were removed
  -> If nothing was removed, maintenance is skipped and ClearReport carries
     removed_tracks: 0
  -> Otherwise the worker loops bounded PRAGMA incremental_vacuum(256) calls
     (CLEAR_VACUUM_BATCH_PAGES, at most 4096 batches) until pages_reclaimed == 0
     or remaining_free_pages == 0, stopping early if the worker's stop lever is
     raised. Each call holds the store connection lock briefly, so the pump's
     duplicate projection reads between batches stay responsive
     -> Then PRAGMA wal_checkpoint(TRUNCATE) flushes and truncates the WAL so
        the truncated pages shrink riff.sqlite3 on disk
  -> ClearReport { root, removed_tracks, bytes_reclaimed, vacuum_batches, error }
     is drained by the pump: the Settings status line and settled toast report
     the removed Track count and reclaimed bytes, or that there is nothing to
     clear for the folder, or the failure reason
  -> The fingerprint generation bump drops the cleared root's groups from the
     DuplicateProjection and returns its Tracks to pending fingerprinting;
     sibling roots' fingerprint rows, edges, and groups survive untouched
```

## Flow 8: Return a Removable Volume and Relocate a Library Path

A removable Library Path is registered on a stable volume identity (for example `vol-a` at `M:\music`) or on a network root with a configured or path-only identity. Its availability is recomputed from observed volume snapshots; a different mount path never rewrites stored paths by itself.

```
The volume is unplugged or a different volume takes M:\music
  -> SystemVolumeObserver reports Unmounted { mount_path } / Replaced { mount_path }
     as neutral VolumeChangeEvent values (Windows GUID, macOS UUID, Linux by-uuid;
     a path alone never establishes removable identity)
  -> The volume-observer poll worker drains poll_changes every second; when any
     event arrives it takes a fresh snapshot and locks the Library Session to
     call LibraryPaths::apply_volume_snapshot(snapshot)
  -> Pure availability evaluation (availability_for / evaluate_availability):
       - absent identity -> Availability::Unavailable; readiness becomes
         LibraryStatus::Offline and Settings shows `Vacation Drive · not connected`
       - different volume at the old mount -> Availability::Conflict; readiness
         shows the conflict diagnostic
       - same identity at a different mount -> Availability::RelocationPending
         { candidate_path, identity }; readiness shows `connected at a different
         path (N:\music)`
     Watchers start or stop to follow the decision; Watch State is preserved.
     No Store rows are deleted or rewritten, no scan starts, and the Tracks stay
     browsable. Scans and analysis passes consult RootAvailability and skip the
     root; playing an unavailable Track fails cleanly with a playback error
     notice while history and Favorite state stay intact.

The listener opens Locate / the relocation preview for the relocation-pending row
  -> A relocation-pending row opens the preview directly; otherwise Locate
     opens the system folder picker and the chosen folder resolves through
     locate_candidate against the observed volume covering it (a mismatch
     reports the identity status; a moved volume pins the candidate).
     build_relocation_preview then runs for the active record and the chosen
     folder. The record supplies old root and stored policy; the covering
     observed volume supplies new policy and identity, and the chosen folder
     is the new root. preview_relocation runs read-only over SQLite:
       - selects affected Tracks through the indexed tracks.path_key under the
         record's stored policy (component-boundary membership, no raw prefixes)
       - reports the complete old->new rewrite map and exact counts for Tracks,
         Playlist entries, Fingerprints, Fidelity rows, and duplicate edges
       - probes whether each destination exists on disk (missing_files)
       - reports blocking collisions: DestinationExists outside the relocation
         set, DuplicateDestination, RootOverlap with another active Library Path
         under either policy, or PolicyReinterpretation under the new policy
     The preview band shows old/new roots, observed volume identity, policy in
     words, counts, missing files and collisions. Confirm stays disabled when
     any collision exists or while a scan, any analysis pass, or a playback
     queue holding an affected Track is active. Cancel clears the pinned candidate
     and writes nothing.

The listener presses Confirm relocation
  -> confirm_relocation revalidates the open draft against the live Library
     Session record (root/policy/identity), pinned candidate and fresh volume
     snapshot, then calls RelocationPreviewStore::commit_relocation(plan)
  -> SqliteStore runs one immediate durable transaction with
     PRAGMA defer_foreign_keys = ON and temporary-path staging, re-runs preview
     selection inside the transaction, and refuses the whole plan if the rewrite
     map/counts changed, the record or candidate identity changed, or any
     collision exists. On success it rewrites in one transaction:
       tracks (raw path and recomputed path_key), playlist_entries,
       track_fingerprints, track_fidelity, duplicate_edges (canonical
       track_a < track_b order), track_source_tags, track_tag_edits, the
       Library Path record, its legacy library_paths row, and its Watch State;
       non-path facts (play count, last played, date added, Favorite,
       ReplayGain, imported tags, user tag edits, Fidelity findings, playlist
       positions, duplicate confidence/overlap) are preserved
     Library, Playlist, Fingerprint and Fidelity generations each move once.
     The session then updates the record root/policy, clears the pending
     candidate, and rebinds the watcher at the new mount; a watcher start
     failure becomes a Watch State Warning, not an unavailable Library Path.
     Thumbnails are rebuildable disk cache and may miss; they are not Store facts.

The next scan runs at the new mount
  -> The moved Track rows now carry the new raw paths (and keys computed under
     the new policy); the store-backed freshness filter matches them and creates
     no duplicate Track rows. Playlists, Favorites, history, ReplayGain,
     Fingerprints, Fidelity rows and duplicate groups all resolve at the new
     paths. A canceled or failed relocation left every stored path, readiness
     and watcher unchanged at the old root.
```

## Key Design Decisions

### Push model

The audio engine pushes decoded samples into the output adapter's ring buffer; the cpal callback pulls from it. The engine never responds to callback requests directly. This one-directional flow keeps the real-time audio thread free of any blocking call and isolates it from the decoder's pacing.

### Continuation ownership

**Continuation** — `riff-playback/src/domain/continuation.rs` — decides what plays next. The Playback Coordinator commits play history for the finished track and then asks it, and the Audio Engine asks the same arbiter for a listener's Next or Previous, so repeat-one replay, the shuffle order, the stop-at-end rule and the Queue Fill's ordering live in one pure module rather than in the two callers. The callers keep only their own aftermath: the coordinator marks the session stopped and drops the current index, the engine tears down its decoder and output. The **when** is the Audio Engine's, not this module's: an empty queue triggers a Queue Fill, and idleness (nothing is currently playing) starts playback exactly once — both decided in one operation, `PlaybackStart::enqueue_and_start_if_idle` in `riff-playback/src/infra/ports.rs`, that every queue-mutating Playback Command goes through. Continuation is asked for the content, never for the trigger. Playback failures surface as typed notices instead of state writes.

### Cover priority

Embedded art first, filesystem fallback second — the resolution order and the names the fallback accepts are defined in the **Cover Art** entry of [../reference/glossary.md](../reference/glossary.md).

### One Column identity, two drains

A list column's actions are answered by a shared dispatch, not by the render site that painted
the column. What a Column is — its Section, its depth, its Scroll Memory slot — is stated once
where it renders, and the dispatch reads that one value, so no gesture re-supplies a Section
or a level and a column's list cannot disagree with the code that resets it. The
selecting-action-resets-scroll rule is therefore a property of the Column rather than a
statement six drains each repeat. Two shapes exist, not one: a Section root and a deeper
Column differ in a real rule (a drill's sort flip resets its list, a root's does not), so
there are two bindings and the difference between two Columns of a shape is a value. See Flow
5 above.

### Row-at-*i* at the read seam

The seam answers "give me row *i*" and "how many rows does this listing have" as **two reads**, never one bundled answer. The arithmetic that makes a bounded listing cheap — which window a row belongs to, when a window must be refetched, where inside a window a row sits — lives in the windowed-list projection and nowhere else. A render site names a row index; it holds no window, decides no refetch, and subtracts no offset. The alternative was writing that arithmetic once per paged read in the seam and again in every render site, where an off-by-one produces a wrong-but-plausible row that only the rendered frame catches, weeks later, for no visible reason. With the arithmetic behind the seam it is a seam test failure — see Flow 4 above and the boundary tests named in [../engineering/testing-strategy.md](../engineering/testing-strategy.md).

## See also

- [./threading-model.md](./threading-model.md) — the threads and constraints behind these flows.
- [./data-model.md](./data-model.md) — the types that flow through these sequences.
