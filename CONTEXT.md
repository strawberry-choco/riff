# riff

riff is an offline-first desktop collection manager and player for large local music libraries. This context covers the language used for its indexed music collection, its verification and cleanup tools, user-created lists, preferences, and authoritative persistent state.

## Language

**View**:
The top-level stage mode: Library, Settings, or the Now Playing override; exactly one is active at a time. Library hosts the Library Sections, the Folders browse mode, opened Playlists and opened Smart Lists; Settings shows one Settings page. The active **Tool tab** chooses which View the stage shows, except that Now Playing overrides it temporarily. Folders is a Library browse mode, not a View.
_Avoid_: page, screen, tab

**Stage**:
The region between the left pane (or left rail, when folded) and the right pane (or right rail, when folded), between the titlebar and the player bar. It hosts exactly one occupant at a time: the active Tool tab's stage content (a Library browse or folder listing, an opened Playlist or Smart List, the Duplicates detail, a Settings page), or a surface opened in its place such as the Smart Playlist editor or Now Playing. A View is what shows; the Stage is where it shows.
_Avoid_: content area, main pane, canvas, page

**Section**:
One of the Library browse sections selectable from the Library tool tab's pane — All Tracks, Artists, Albums, Genres or Folders; exactly one is active at a time, and each keeps its own Scroll Memory while the app runs.
_Avoid_: view, tab, page

**Tool rail**:
One of the two always-visible 40px vertical strips at the outer edges of the window that hold Tool tabs. The left rail holds the six collection tools — Library, Smart Lists, Playlists, Duplicates, Flagged Tracks and Settings; the right rail holds the two right tabs — Properties and Fidelity — in that fixed order. Every tab shows its rotated title at all times with a height sized to that title; the active tab keeps its raised band whether its pane is open or folded. The left rail scrolls itself when its six titled tabs outgrow the window's height. Left-rail tabs reorder by pointer drag or Alt+Up/Down and persist their order; the right rail has no reordering.
_Avoid_: sidebar, dock, toolbar

**Tool tab**:
One entry in a Tool rail that owns a Tool pane and, on the left rail, a stage content family. Activating an inactive left tab selects it, opens its pane if folded, and lands its remembered or default stage view in one action; activating the active tab folds or unfolds only its pane. The eight tabs are Library, Smart Lists, Playlists, Duplicates, Flagged Tracks, Settings, Properties and Fidelity. The two right tabs share the one right Tool pane in fixed order: activating an inactive right tab makes it active, switches the pane's content and opens the pane if folded; activating the active right tab folds or unfolds only that shared pane. Switching right tabs never changes the left tab, stage or selection. A Tool tab is UI chrome — not a Section and not a View.
_Avoid_: section, view, page

**Tool pane**:
The foldable in-flow column opened beside the stage by a Tool tab: 280px on the left for the active left tool, 300px on the right for the active right tab (Properties or Fidelity). A pane narrows the stage in flow rather than covering it; it has a fixed width and no resize handle. The left pane starts open and the right pane starts folded with Properties as its default active tab. Both are user-controlled: selection never auto-opens a pane, and resizing the window never changes either pane's fold state. The right pane has one shared open or folded state for both right tabs; the active right tab and that shared open state persist with the tool layout.
_Avoid_: sidebar, drawer, panel

**Artists Column**:
A list column of Artists — the Artists Section's root list, or a Genre's Artists.
_Avoid_: Drill Column, artist list, subview

**Albums Column**:
A list column of Albums — the Albums Section's root list, an artist's Albums, or a Genre artist's Albums.
_Avoid_: Drill Column, album list, subview

**Genres Column**:
The Genres Section's root list of Genres. Selecting one reveals an Artists Column.
_Avoid_: Drill Column, genre list, subview

**Tracks Column**:
The list column of an Album's Tracks, revealed by selecting that Album. The All Tracks Section shows its Tracks as a flat full-width list, not a Tracks Column.
_Avoid_: Drill Column, track list, All Tracks

**Scroll Memory**:
The in-memory record of each Section's list scroll position, kept only while the app runs; restarting clears it. A Section's root list restores its position when the Section is reselected; any deeper column resets on any selection or content change (search, sort, rescan). Which list a record belongs to is the owning Column's own fact, never something a gesture supplies: an action that moves the selection resets **the Column it happened in**, so a Column cannot leave its own scroll stale and no Column can reset a neighbour's.
_Avoid_: scroll persistence, saved position

**Column Identity**:
What one entity-Column is, declared once where it renders: its **Section**, the **depth** its rows select at, and the **Scroll Memory slot** it owns. It is stated as data and is then never supplied again — a click, a right-click and a sort flip all read the one value, and the scroll bookkeeping reads the same one, so a Column's list and its reset behaviour cannot come to disagree. There are exactly two shapes, a Section root and a deeper Column, and what differs between two Columns of one shape is a value rather than a block of code.
_Avoid_: column config, per-action section, drill level argument

**Now Playing**:
A stage override that temporarily replaces the active Tool tab's view with the current Track's details while keeping the active tab and both panes' open states untouched. Closing it returns to the active left tab's view (Library, Smart Lists, Playlists, Duplicates, Flagged Tracks or Settings); activating a different left tab while it is open exits it to that tab's view.
_Avoid_: now-playing page, player view

**Application Store**:
The single source of truth for everything riff knows about a collection — the Library, descriptive metadata, derived data (ReplayGain values, Fidelity Passports, fingerprints, duplicate edges), play history, playlists, and settings — in one SQLite file (`riff.sqlite3`). File tags are an import source and an explicit export target (ADR 0024). Removable drives, local folders and mounted network shares are all Library Paths in this one Store; there is no drive-local database or cache (ADR 0025).
_Avoid_: database file, cache store

**Drift**:
A difference between a Track's file tags and the Application Store caused by the file being re-tagged outside riff after its first catalog; the Library Scan surfaces it for review and never silently re-imports it (ADR 0024).
_Avoid_: conflict, mismatch, resync

**Tag Export**:
The explicit user action that writes Store-held metadata or ReplayGain values back into audio files; it is the only path by which riff writes to audio files (ADR 0024).
_Avoid_: write-back, save to file, sync tags

**Clear Library**:
The user action that deletes Library collection data from the Application Store while preserving Playlists and Settings; because metadata can exist only in the Store, it removes unexported edits — Store backup/export is the safeguard (ADR 0024).
_Avoid_: Clear Library Cache

**Library**:
The authoritative indexed collection of known Tracks, Artists, and Albums discovered from Library Paths.
_Avoid_: Library Cache

**Track**:
One audio file known to the Library, including its Metadata and play-history facts.
_Avoid_: song, file

**Favourite**:
A Track's user-set starred flag, independent of its Metadata and of whether its file still exists.
_Avoid_: like, star, rating, love

**TrackId**:
A Track's stable identity string, derived from its full file path; renaming or moving a file yields a new TrackId.
_Avoid_: track number, row ID

**Cover**:
The artwork a Track or a directory displays — embedded in a Track's own file, or a cover file in a Track's parent folder; a directory's is a cover file inside it. Every Track has exactly one Cover, and one that cannot be found is artless.
_Avoid_: thumbnail, artwork, art, image, album art

**Thumbnail**:
A Cover reduced to a fixed pixel box for display in the UI. Derived, display-only, and never a source for a larger size.
_Avoid_: cover, artwork, icon, texture

**Cover Cache**:
What the application knows about a Cover — which are wanted, at which size, which are in flight, and which have arrived. It holds no picture: a Cover becomes a Thumbnail in the View, and the View owns that. The two are separate facts and neither answers for the other.
_Avoid_: texture cache, cover LRU, image cache, Thumbnail cache

**Artist**:
A grouping of Albums credited to one Album Artist name.
_Avoid_: performer, contributor

**Album**:
A grouping of Tracks identified by Album Artist and album title.
_Avoid_: record, folder

**Album Artist**:
The primary artist credited for an Album, distinct from track-specific artists such as those on compilations.
_Avoid_: artist

**Playlist**:
A named, ordered list of Track references created and edited by the user.
_Avoid_: queue

**Smart Playlist**:
A read-only list of Tracks whose membership is derived on demand from current Library and play-history facts; its Tracks are never stored. It is not a Playlist — a Playlist stores the user's Track references, a Smart Playlist does not.
_Avoid_: saved search, smart list

**Built-in Smart Playlist**:
One of the fixed Smart Playlists riff ships and defines itself.
_Avoid_: system playlist, preset

**Custom Smart Playlist**:
A Smart Playlist whose membership comes from Rules the user wrote. The Rules are the user's data; the Tracks it lists remain derived.
_Avoid_: dynamic playlist, filter

**Rule**:
A user-authored condition on Track facts, combined with other Rules by AND or OR, that decides a Custom Smart Playlist's membership.
_Avoid_: condition, clause, filter

**Rule Box**:
A container in a Custom Smart Playlist that says whether everything inside it must match or whether any one thing may. A box holds Rules and other boxes. The editor calls one a **group** — "Add group", "Remove group", a card with its own all/any line — because "box" names the data structure and says nothing about what it does; the model, this glossary and every code name keep Rule Box.
_Avoid_: match set, folder

**Root Box**:
The one Rule Box in a Custom Smart Playlist that has no parent; every other box and Rule hangs inside it, and the limit on how deep a list may nest is counted from it. A saved list holds at least one Rule somewhere inside it — an empty tree is not storable.
_Avoid_: top box, outer box, root group

**Unreadable Rule**:
A Rule that names a Matchable Field or a comparison this build does not know, because a newer riff wrote it. It is shown as unreadable rather than hidden, makes its Custom Smart Playlist match nothing, and blocks saving that list until the listener removes it: riff neither repairs it nor discards it.
_Avoid_: invalid rule, broken rule, unknown field

**Duplicate**:
The action that copies a Custom Smart Playlist's whole set of Rules into a new list under a derived name, so a variation can be written without losing the original. The copy is durable the moment it is made; it is not a draft.
_Avoid_: copy, clone, fork, save as

**Matchable Field**:
One piece of Track information a Rule can test — genre, play count, duration, and the like. Each carries a stable identity that Rules refer to, separate from the display name the editor shows, so a name can change without the user's saved Rules changing.
_Avoid_: attribute, column, tag

**Playback Queue**:
The transient ordered set of Tracks scheduled for playback; it is not part of persisted state.
_Avoid_: Playlist

**Add to Queue**:
The user action that puts a Track — or every Track of an Album, Artist, or Genre — into the Playback Queue. One action, one name, whether it is one Track or many.
_Avoid_: Append to Queue, append, enqueue

**Queue Fill**:
When playback starts on a Track while the Playback Queue is empty, the whole Library becomes the queue with that Track current.
_Avoid_: auto-fill, auto-populate

**Settings**:
Persisted user preferences that are not music-collection data, such as Library Paths, volume, Watch States, tool layout, and display toggles. Settings is also the last left Tool tab: its pane lists the five Settings pages (Library, Playback, Appearance, Advanced, About) and its stage shows the selected page, with no inner rail and no Back control.
_Avoid_: config, options

**Preferences**:
The module that owns the Settings round-trip — hydrating Settings into the sessions on launch, committing session changes back to the Application Store; a preference change is durable by construction, never by call-site discipline. `Preferences` only hydrates and diff-commits the scalars; every structural write happens inside a `Library Path` module operation.
_Avoid_: settings sync, persist helper

**Library Path**:
A root folder the Library is discovered from, registered by the user and persisted as a record: stable local id, display label, last mount path, path inside the volume, Path Type (Local, Removable or Network), volume identity source and value, Path Identity Policy, last-seen time, and forgotten flag, with its Readiness, Watch State, live filesystem watcher, and rows in the Application Store. It is one lifecycle for all three kinds, not three implementations: registration, availability, Watch State, watcher start/stop, restart hydration and retirement are owned by the same operations. Removing a Library Path deletes its record and catalog rows; forgetting one keeps its rows for Locate. Restored Watch Settings are acted on rather than copied in, so Enabled starts its watcher, Disabled starts nothing, and a Warning is retried — a Library Path the user enabled watching on is watched before any frame is drawn.
_Avoid_: root, directory, watched folder

**Path Type**:
The persisted Library Path kind — Local, Removable or Network — with an advisory automatic suggestion shown in Settings. The listener's choice decides identity and availability matching: Local by path, Removable by stable volume identity, Network by configured identity or path-only until one is configured. Changing Path Type never rewrites stored Track paths.
_Avoid_: volume type, drive type, mount type

**Volume Identity / Volume Identity Source**:
The `(source, value)` fact that recognizes a volume again at a different mount path. The source is required: stable volume id (Windows volume GUID, macOS filesystem UUID, Linux by-uuid), optional collection marker paired with a volume check, removable label only as a fallback when no stable identifier exists, configured network identity, or local path for a Local Library Path. Equality is on `(source, value)`; a drive letter, `/Volumes` name or mount path alone never establishes removable identity.
_Avoid_: drive-letter identity, volume label, mount name

**Path Identity Policy**:
The stored comparison rules for a Library Path's volume: separator normalization (`\` to `/`, repeated separators collapsed, trailing separator stripped except a lone `/` or drive root like `c:/`), then optional case folding on case-insensitive volumes and optional Unicode canonical (NFC) equivalence on normalizing volumes. The raw stored spelling stays the authority for display and Store reads and is never rewritten by comparison.
_Avoid_: case-insensitive path, normalized path, canonical path

**Path Key**:
The derived, indexed comparison key stored beside every Track's raw path (`tracks.path_key`) and owned by the Application Store. Root lookup, folder and subtree reads, fingerprint clear, Library Path removal, collision checks and relocation selection test membership on it at component boundaries (so `m:/music2` is never inside `m:/music`), never by byte prefix or raw `PathBuf` equality. A policy change recomputes the affected keys; the key is never a second Track identity or display text.
_Avoid_: normalized path, canonical path, path id

**Volume Observer**:
The `VolumeObserver` port in `riff-library`, implemented per platform by `SystemVolumeObserver` in `riff-infra`: it reports mounted volumes — mount path, volume kind, Volume Identity, label, read-only state and Path Identity Policy — and neutral Mounted / Unmounted / Replaced change events. It reports facts only and never decides availability, writes the Store, starts a scan or renders UI. The Composition Root polls it; tests use a fake snapshot.
_Avoid_: volume scanner, drive detector, mount watcher

**Watch State**:
The persisted watcher choice for a Library Path: Disabled, Enabled, or Warning carrying a diagnostic message. A Warning is a recorded failed attempt, retried at every launch, so it never outlives the condition that caused it.
_Avoid_: watcher status

**Readiness**:
The per-Library-Path health shown in Settings as a status dot and a sentence, independent of its Watch State. The availability decision is Available, Unavailable, RelocationPending or Conflict, and the Settings row joins the label to readable wording — e.g. `Vacation Drive · not connected`, `… · connected at a different path (N:\music)`, `… · conflict: …`, or a scan failure reason — never a raw internal state name; a forgotten row reads `Forgotten`. Diagnostics can show the observed Volume Identity, Path Identity Policy and Path Key.
_Avoid_: watch status, Ready state

**Relocation**:
The explicit, previewed rewrite of a Library Path's stored paths when its volume returns at a different mount path. The preview is read-only and names the old and new roots, observed Volume Identity, policy, affected Track/Playlist/Fingerprint/Fidelity/duplicate-edge counts, missing destination files and every blocking collision (destination exists, duplicate destination, root overlap, policy reinterpretation). Confirmation revalidates the preview and runs one atomic Application Store transaction that rewrites every path-keyed row, the Library Path record and its Watch State, preserving play history, Favorites, ReplayGain, playlist positions, Fingerprints, Fidelity facts and duplicate relationships; the watcher is rebound only after commit. Confirmation is refused while a scan, analysis pass or playback queue holds an affected Track. Cancel or failure writes nothing; relocation never runs automatically. Missing Thumbnails are rebuildable display cache, not collection facts.
_Avoid_: automatic remap, path migration, move library, drive sync

**Forget**:
The Library Path action that marks a record forgotten: it leaves the active registration list, automatic matching, availability and watcher lifecycle while keeping the record and its catalog rows so a later Locate can re-enable it. It is not Remove.
_Avoid_: remove, delete path, hide library

**Remove Library Path**:
The Library Path retirement action: it deletes the record and its catalog rows from the Application Store (Tracks, albums, artists, play history, analysis), never the files on disk; Playlist entries referencing removed Tracks stay dangling under the existing contract and resolve again if the path is re-added.
_Avoid_: forget, unregister, clear

**Locate**:
The explicit Settings action on an unavailable, conflicting, forgotten or relocation-pending Library Path. It opens the system folder picker, except for a row already pending on another mount, which opens the relocation preview directly. The chosen folder resolves through the observed volume covering it: a folder on the matching volume at the stored location re-applies availability, a folder on the matching volume elsewhere pins the candidate as relocation-pending and opens the preview rather than rewriting paths, and a folder for a forgotten record re-enables it there.
_Avoid_: auto-relocate, find path, fix path

**Diagnostics**:
The read-only inline Settings readout on a Library Path row: the record's configured identity source and value, the observed Volume Identity at the mount, the Path Identity Policy in words, and the normalized Path Key, so a mismatch can be investigated without reading the database.
_Avoid_: debug panel, logs, inspector

**RootAvailability**:
The port the scan and analysis workers consult before touching a Library Path (`is_path_available`). Unavailable, relocation-pending and conflicting roots are skipped — an automatic rescan is skipped silently, a manual scan reports the root unavailable rather than succeeding with zero files, and ReplayGain, Fingerprint and Fidelity passes skip its Tracks instead of reporting analysis failures — while the cataloged Tracks stay visible. Playing a Track under an unavailable root fails cleanly with a playback error notice and leaves play history and Favorite state intact. The adapter reads the live Library Session only for the lookup; callers never hold that lock while acquiring it.
_Avoid_: scan gate, availability cache, root lock

**Session Projection**:
A bounded in-memory view of Application Store query results used while rendering the UI; it is never authoritative. A listing is read as two of its own — a row by its index, and the listing's total — and the projection owns what makes those two cheap: the window a row is fetched in, the refetch, and the reuse of rows it already holds.
_Avoid_: cache, AppState snapshot

**SessionViews**:
The single read interface over all Session Projections; UI code asks it for ready-to-render data and never touches the generation counter, loader wiring, staleness handling, or store-error fallbacks itself. For a paged listing it answers two questions in two reads — row *i* of the listing, and how many rows it has — so no caller holds a window's rows or derives a position inside one.
_Avoid_: projection manager, view cache

**Audio Engine**:
The module that turns Playback Commands into decoded audio and Playback Updates, owning decode scheduling, output startup, and gapless handoff. It decides nothing about queue order: **Continuation** answers the Queue Fill's content and both skips, and the engine only performs the load. What the engine does own is the *when* — that an empty Playback Queue triggers a Queue Fill, and that idleness (nothing is currently playing) starts playback exactly once — and it is one operation every Playback Command that can start or grow the Playback Queue goes through.
_Avoid_: playback thread, sound server

**Transport**:
The module the UI uses to command playback: user intents (play, seek, volume, queue changes) enter here and map onto Playback Commands; it owns seek clamping and effective-volume math so call sites never re-derive them.
_Avoid_: command sender, playback API

**PlaybackCoordinator**:
The module that applies Playback Updates to session state: it commits play history for the track that just ended before asking **Continuation** what follows, and stops playback — clearing the current index with it — when nothing does. The answer itself is not its own; the Audio Engine asks the same answer for a listener's skip.
_Avoid_: update processor, track-end handler

**Continuation**:
The answer to what plays next, given a playback event or a manual skip — which Track, or that nothing follows. It is the same question whether the trigger was a Track ending or a listener pressing Next, and one module in the Playback capability answers it, moving the Playback Queue to that answer. Which Tracks a **Queue Fill** puts in the queue and which is current, and what is current when a caller has already chosen the Track, are the same question asked of that module too. It answers from what it is handed: no store, no thread, no channel and no IO reach it, and *when* a fill or an idle auto-play happens is the **Audio Engine**'s decision, not this module's.
_Avoid_: auto-advance, next-track logic, skip handling

**Library Scan**:
The operation that discovers audio files under a Library Path and commits them into the Library in durable batches; progress and completion are reported to the session, and an interrupted scan keeps committed batches.
_Avoid_: scanner thread, directory walker

**Properties**:
The default right-rail Tool tab and the readout in the shared 300px right Tool pane, showing the currently selected entity or Track — its art, title, secondary line, tag rows, and detail rows. The right pane is shared with Fidelity and has one open or folded state; Properties is available on every screen, starts as the active right tab with the pane folded, and the Properties rail tab, Ctrl+I or the header close control opens and folds the pane. Ctrl+I names Properties: with Properties active it toggles the pane, and with Fidelity active it activates Properties and opens the pane. Selection updates an open pane in place without ever opening a folded one, and switching right tabs never changes the left tab, stage or selection. On supported views (Library listings including Folders, Playlists, Smart Lists and the Duplicates stage) it shows the readout; on unsupported views (Settings, Now Playing and the Smart Playlist editor) and with no selection it shows the centered `Select track` placeholder. A readout displays rather than acts: it carries no action buttons and no menu of its own, because an entity's actions belong to the entity. Its two inward paths are the tag rows, which open the Inline Tag Editor, and the pressable `FIDELITY` section on a Track readout, which selects that Track, activates the Fidelity tab, unfolds the right pane and starts analysis only when no current Fidelity Passport exists. Pressing a readout's loaded cover opens an enlarged popup of the art on the shell's modal sheet seam (one sheet at a time, closed by Escape, Close, the platform's modal dismissal or a vanished cover, without folding the pane); an artless tile is not pressable. Its fixed-height header names the selection kind (or `PROPERTIES`) beside the close control. Escape folds the active right pane only when it shows a readout or report, never a placeholder-only pane.
_Avoid_: Detail Panel, inspector, selection panel, readout column

**Fidelity**:
The second right-rail Tool tab and the report it shows in the shared 300px right Tool pane for the selected Track: Track identity, a verdict-free summary band, a still monochrome ink spectrogram with frequency and time axes and a level legend, and a collapsed `Measurements` disclosure. The stored analysis it reads is the Track's Fidelity Passport; a row at an older analysis version counts as unanalyzed. The report is a single column of full-width bands separated by hairlines. The summary band carries the finding count with a leading 12px marker in `Finding Ink` over the first Finding's (see **Finding**) plain sentence in the shared formatter's words, or `No flags found` with the note `A clean spectrum is not a certificate of lossless provenance.` when nothing is flagged; `Why these flags?` is the disclosure that opens the findings' own evidence beneath the summary — sentence first, then the detail, the rule thresholds and the band-limited alternative-cause note — and no rule or note text is visible while it is collapsed. `Measurements` is the second disclosure: one full-width row, `Measurements` at left and the count of measured values with a chevron at right, its calibration line (`Finding thresholds were calibrated against a small corpus of synthetic reference files, which contains no real-world transcodes.`) in a tooltip. Open, it groups the `File` rows (format, integrity, file) over the `Audio` rows in the single-column label-over-value anatomy with their definition tooltips, then the 120-bar short-term loudness distribution with its caption in a tooltip; the rows render clean there, so the summary band owns the emphasis and no alert is painted twice. Both disclosures start collapsed and close again when the shown Track changes, the tab leaves Fidelity, or the pane folds. The pane follows the selected Track in place and never opens on selection; it shows the centered `Select track` placeholder with no Track or on an unsupported view, and a removed-Track empty state with a close action when the selected Track is removed. Its explicit opens — `Analyze Fidelity` and `Inspect Fidelity` in the Track menu, or the Properties `FIDELITY` section — select that Track, activate the Fidelity tab and unfold the right pane: `Inspect Fidelity` shows a current Fidelity Passport or starts a targeted analysis when none exists, and `Analyze Fidelity` re-analyzes unconditionally. Its states are analyzing, unanalyzed (`Not analyzed`), failed (`Could not analyze` with the stored reason, never retried automatically) and ready (a silent Track shows format, integrity and file rows only). The pane's header carries a dense `Analyze` action beside `FIDELITY` only while a resolved Track is selected on a supported view; pressing it submits a targeted analysis for that selected Track unconditionally (the same command as the Track menu's `Analyze Fidelity`). The pane never changes the file — `riff` never changes your files — and carries no library-wide controls; it takes over no stage and adds no stage branch. Pressing the spectrogram chart opens an enlarged popup of the same chart on the shell's modal sheet seam (one sheet at a time, closed by Escape, Close, the platform's modal dismissal or a vanished held scene, without folding the pane); Escape's layer order closes it before the pane. Every fact is text, the spectrogram and histogram are display-only, and no chart library is used for them.
_Avoid_: Fidelity page, Fidelity stage, spectrum analyzer, waveform

**Finding**:
An evidence-backed statement derived from a Track's Fidelity Passport — a direct measurement (`Clipped`, `Truncated`, a FLAC checksum mismatch) or a provenance reading (`Possible transcode`, `Possible upscale`, `Possible inflated bit depth`), plus the one `Could not analyze` statement a Failed Track carries. Every provenance Finding says `Possible`: there is no score, no probability number, no confidence colour, and no `fake` label. The clean result is `No flags found` with the note `A clean spectrum is not a certificate of lossless provenance.` — a clean spectrum is never a certificate of lossless provenance, and no finding praises a file as verified lossless. A Failed Track counts in both the failed and the flagged coverage. Findings render in Properties' `Flags` row and the Fidelity pane's findings block from one shared formatter, so the two surfaces cannot drift.
_Avoid_: verdict, quality score, confidence rating, fake flag

**Flagged Tracks**:
The sixth left Tool tab and its read-only review list of every analyzed Track with a Finding or a Failed analysis. The tab's left pane carries the library-wide Fidelity Pass controls (coverage, after-scan preference, force toggle, start/cancel, progress and settled status) moved from Settings → Advanced; the stage's header shows the four coverage counts (`3 flagged · 1,204 analyzed · 3 failed · 43 not analyzed`), flagged as its own total, never `flagged of analyzed`: a failed Track counts in both flagged and failed, and analyzed is ready + silent. The list never deletes, renames, moves, or edits a file; its rows carry the shared Track row, the Properties readout and the Track menu, and no score, badge, or severity colour — findings are facts, not app failures, so the view is ink and muted ink only. It is never gated on Advanced mode.
_Avoid_: cleanup tool, bulk fixer, flagged view (as a Section or ViewMode), amber list, advanced-only row

**Inline Tag Editor**:
The tag editing surface that lives inside the Properties pane. It renders one row per editable field — Metadata or ReplayGain; editing happens in place and saving commits through the Tag Edit service. It has exactly **one entry point**: the **Track-menu host** opens it, from whichever surface the gesture came from, and the Properties pane's tag rows open the same draft through the same controller. A Track row's "Edit Tags" item is therefore not a second way in — it is that one opening, reached from a row.
_Avoid_: edit dialog, tag modal, second tag editor

**Track-menu host**:
The one place a right-click on a Track becomes an effect, and the answer to only two questions: *a right-click happened on this Track*, and *this item was chosen*. It owns the handles a Track's actions need — the Playback Queue's Transport, the Application Store's Playlist and Library sections, the Inline Tag Editor, and the selection slot — so every Track-row surface answers a right-click identically by naming a Track and its row's context, and nothing else. There is one per app: the handle set is declared once, so a fifth Track-row surface cannot wire a different one. A Track menu is not a second way to dispatch: a surface paints the menu and hands the host what it reported.
_Avoid_: effects bag, track menu effects, per-row menu context

**Tag Aggregation**:
In an Album readout, the way one tag row summarizes that field across every Track of the Album: all Tracks share the value → the value itself; the values differ → the orange `(different)` state; no Track carries the value → the grey `(none)` state. Tag rows on a single-Track readout show that Track's value directly.
_Avoid_: merged value, average value

**Batch Tag Edit**:
Saving an edited tag row on an Album readout applies the edit to every Track of the Album. Each Track is its own durable change through the Tag Edit service, so a batch may partially fail; the failure is reported, never silent.
_Avoid_: multi-edit, bulk write

**Tag Edit**:
The user action of editing a Track's Metadata through the Inline Tag Editor; saving commits the Store facts as one durable change (ADR 0024). Writing those tags into audio files is a separate, explicit Tag Export, not part of Tag Edit. A failure is reported inline with the reason.
_Avoid_: metadata editor, tag writer

**ReplayGain**:
The loudness facts of a Track and its Album: track gain and track peak measured from the Track's own audio, and album gain and album peak measured across every Track of its Album — the album values are one fact shared by all Tracks of the Album. Stored in the Application Store; writing them into file tags is an explicit Tag Export. Which pair is applied to playback is the ReplayGain Mode's decision.
_Avoid_: volume normalization, loudness info, gain tags

**ReplayGain Mode**:
The playback choice of which ReplayGain pair a Track plays under: Track mode applies the track pair, Album mode the album pair — the peak follows the pair, so clipping prevention stays exact. The ReplayGain toggle turns application off entirely; the Mode has no off of its own.
_Avoid_: smart mode, normalization mode

**ReplayGain Pass**:
One run of ReplayGain measurement. A pass is targeted — a Track-menu or Album-menu command naming its Track or Album — or library-wide: after every Library Scan finishes, or on demand from Settings, where the checkboxes choose which values the pass commits and Force makes it re-measure measured Tracks too. A library-wide pass measures unmeasured Tracks; a targeted pass measures only its target and commits only that target's values — a Track command measures track ReplayGain and never touches the Album's aggregate. Measurement commits to the Application Store only; writing ReplayGain values to file tags is an explicit Tag Export (ADR 0024).
_Avoid_: ReplayGain scan, analysis run

**Unmeasured**:
A Track or Album for which a ReplayGain value has never been measured. It is displayed as unmeasured — never as zero — and analysis treats it as work to do, not as a value to respect.
_Avoid_: not analyzed, no gain, empty

**Fingerprint**:
A Track's audio reduced to a compact sequence of acoustic sub-fingerprints by the Fingerprint Pass, together with the facts that make it usable work: algorithm version, measured duration, the source stamp (file size and modification time), typed status — ready, too short, or unreadable — and whether matching has completed. It is stored in the Application Store beside the Track, never on the Track, and is generated analysis data rather than user data: a Fingerprint is never written into file tags, and a later Pass or Clear analysis data can replace or remove it.
_Avoid_: acoustic hash, audio signature, sound fingerprint, tag fingerprint

**Fingerprint Pass**:
One library-wide run that turns Tracks into Fingerprints in durable batches and then matches pending Tracks into verified Duplicate Groups. It is started manually from the Duplicates pane or Settings → Library — opening either never starts it — and resumes by selecting missing rows, algorithm-version mismatches, changed source stamps, and rows awaiting matching; an interrupted or cancelled pass keeps every batch it already committed. It draws permits from the same shared `WorkBudget` as the ReplayGain and Fidelity Passes and cancels through the same `CancelToken` tree, so it runs alongside them without excluding them.
_Avoid_: duplicate scan, fingerprint scan, duplicate analysis, scanning for duplicates

**Duplicate Group**:
Two or more Tracks with different paths whose recorded audio is the same recording, verified pairwise: every pair in the group is a verified match, so a chain of matches does not join Tracks that do not match each other. A Track pending fingerprinting or matching, or one whose fingerprint was too short or unreadable, never belongs to a Duplicate Group.
_Avoid_: duplicate set, duplicate cluster, duplicate album, duplicate chain

**Duplicate Tracks**:
The Duplicates left Tool tab's split tool: the left pane holds the scope selector (All folders or one Library Path), the search, sort and manual Fingerprint Pass controls, the coverage and settled-status lines, and the Duplicate Group rows; the stage shows the selected group's title, a per-copy selection model (checkbox, plain click, Ctrl/Cmd-click to toggle, Shift-click for a range) with an always-visible Trash action (disabled while nothing is selected) and an armed move-to-Trash confirmation, per-copy Reveal in folder, a Not a duplicate verb with undo/restore, and the failed-fingerprint review. Reached from the Duplicates tab; Escape or the stage's Back control returns to the previously active navigation tab without changing the pane's fold state. It shows verified groups only; resolution is always explicit and never automatic. Not the **Duplicate** action, which copies a Custom Smart Playlist.
_Avoid_: Duplicates view, Show Duplicates, duplicate page, duplicate checker, Tools menu

**Clear analysis data**:
The per-Library-Path action in Settings → Library that deletes that root's generated analysis data — its Fingerprints and the duplicate edges between them — and reclaims the freed store space, leaving the Library Path, its Tracks, albums, playlists, watch state, and thumbnails intact. Generated analysis data can be rebuilt by a later Fingerprint Pass; there is no global clear in v1, and clearing one root never touches a sibling root.
_Avoid_: clear fingerprints, reset analysis, clear duplicates, clear cache

**Frame**:
One pass of the read-decide-draw cycle: the backend's events are drained, the services are polled, what the user did is applied, and the View is handed what to draw. Its order is part of what it is — a fact filled in after the compose is a frame late — so the Frame is one module with one interface, not a sequence of steps threaded through the render path.
_Avoid_: tick, update loop, render pass, frame callback

**App Runtime**:
The composed application the Composition Root spawns: shared sessions, Application Store ports, service front ends, and worker threads wired in one place. It owns the worker threads' whole lifecycle — they start with it and shut down through it, never outliving it.
_Avoid_: global state, handle bag

