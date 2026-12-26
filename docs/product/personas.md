# Target Users

riff is built for people with large local audio collections who manage their own files, and who need to know what they have, trust it, and keep it in order. The primary persona is the hoarder — the user the collection-manager direction serves first. The collector/audiophile and the archivist sharpen the boundary: their needs constrain what the hoarder's screens may do, but when they conflict, scale, audit and safety win.

The feature set that meets them is catalogued in [./features.md](./features.md); the product framing is in [./overview.md](./overview.md); the work order is in [./roadmap.md](./roadmap.md).

## The Hoarder (primary)

Alex keeps a large, long-lived collection: roughly 300,000 tracks, about 8 TB, spread across an internal drive, two external USB drives that are often unplugged, and a NAS share. Formats are mixed — FLAC rips, MP3 purchases, AAC downloads, a growing pile of Opus. Nothing is consistently named; duplicates exist across formats; some "lossless" files are transcodes. Alex has already lost data once and does not trust tools that touch files without asking.

**Goals**

- One trustworthy catalog of everything, including the contents of drives that are offline right now.
- Know what is actually there: which files are genuine lossless, what is duplicated, where tags are missing or inconsistent.
- Verify and audit without an app writing to a single audio file.
- Fix problems — duplicates, tags, names, folders — only through explicit, previewed, reversible actions.
- Keep the record safe: back up, export and restore the library database.
- Still play the collection, with the full player riff already has.

**Frustrations**

- Players and library managers that choke on 100k+ tracks, re-walk every disk at launch, or drop a drive's contents the moment it is unplugged.
- Verification tools that are stale, eyeballed, or give a single "fake" verdict with no evidence.
- Duplicate tools that compare only file bytes or metadata and miss cross-format duplicates.
- Tag editors that silently alter files and destroy checksums or provenance.
- Libraries that disagree with the files and cannot say which is right.
- Subscriptions, accounts and network dependencies.

**How riff helps**

The Application Store is the record: descriptive metadata and all derived data live in the local SQLite database, and audio files stay read-only unless Alex explicitly asks for a write. Library Paths on offline volumes stay in the catalog, and a removable drive that returns at a different mount path is relinked only through an explicit, previewed relocation. Fidelity Passports and Flagged Tracks report evidence instead of verdicts; Duplicate Groups find recordings by their audio; the full player stays for listening. Store-first guardrails, backup/export, collection-wide audit and explicit cleanup are the work of v1 and the phases after it.

## The Collector / Audiophile

Maya keeps lossless rips and rare editions, cares about provenance — rip logs, cue sheets, checksums, pressings, bit depth — and wants bit-perfect playback. Tags must be honored exactly as written: album artist on compilations, correct track numbers, embedded art.

**Goals**

- Trust what a file is: lossless, the right edition, no hidden transcode or upscale.
- Tags honored exactly as written; album grouping by album artist; embedded art authoritative.
- Accurate playback with ReplayGain and no unnecessary processing in the signal path.
- A record that reflects her collection faithfully and can be rebuilt or exported.

**Frustrations**

- Players that group albums by track artist, pick stray folder art over embedded art, or silently "correct" tags.
- "Lossless" files that are upscaled MP3s, and tools that call them clean or fake without showing their work.
- Apps that rewrite files behind her back.
- Library databases that drift out of sync with the files and cannot be trusted or inspected.

**How riff helps**

Fidelity Passports record spectral and loudness evidence — measured faults and `Possible` provenance readings — and Flagged Tracks gives a review list without verdicts. Acoustic Duplicate Groups find different masters and transcodes of one recording; ReplayGain follows the Album/Track mode; cover art resolution prefers embedded art deterministically; the Store keeps tags and analysis together, with file writes only through explicit export.

## The Archivist

Priya treats her collection as a preservation project: lossless files, metadata fidelity, explicit operations and a record she can rely on for years. She plans for drives dying and formats going out of fashion, and she does not accept an opaque library that silently drifts.

**Goals**

- A durable, inspectable record of the collection — metadata, analysis and history — that can be backed up and exported.
- Actions explicit, previewed and reversible; nothing changes files without a request.
- Offline volumes and removable media handled honestly: absent volumes stay cataloged, and a removable drive that returns at a different mount path is relinked only through an explicit, previewed relocation.
- Long-lived formats and deterministic behavior.

**Frustrations**

- Apps that silently edit files, lose tag edits when a cache is cleared, or treat the database as disposable.
- Preservation advice that stops at "keep backups" without giving her a trustworthy inventory.
- Tools that assume one always-on disk.

**How riff helps**

The Store is the source of truth (ADR 0024) and can be backed up, exported and restored; tag edits go to the Store and reach files only through an explicit export; scans report external tag changes as drift for review instead of overwriting; the audit and cleanup phases are explicit and reversible. A removable drive is a Library Path in the same Store: an absent volume keeps its cataloged Tracks and history, and relinking to a different mount path is explicit and previewed. No second database or cache lives on the drive.

## Priority when personas conflict

The hoarder's needs come first: scale, a trustworthy audit, and never writing files unless asked. The collector and archivist constrain the details; they do not slow the hoarder's path.
