# Overview

riff is a quiet, offline-first desktop collection manager for large local audio collections. It is built for hoarders and archivers — people who keep tens of thousands to a million tracks across internal drives, external disks and a NAS, and who need to know what they actually have, trust it, and keep it in order. It is written in Rust, runs on Linux, Windows and macOS, and renders through the nsh UI stack.

## What riff does

riff points at one or more Library Paths, imports the collection into a local SQLite database — the Application Store — and works from that record. The collection-manager direction is built in three stages, in this order:

1. **Catalog + audit (v1).** Index the collection into the Store, verify what is there, and surface what is wrong or uncertain: Fidelity Passports and Flagged Tracks for transcodes, upscales, inflated bit depth and measured faults; acoustic Duplicate Groups for recordings that exist more than once; gaps and suspicious tags. Search and browse the whole library at scale.
2. **Cleanup.** Resolve duplicates, repair tags, rename and move files — each action explicit, previewed and reversible.
3. **Daily cockpit.** Make riff the place the collection is browsed, organised and played day to day.

The full local player stays inside riff: playback, the queue, playlists and ReplayGain remain, but manager surfaces lead and player features are not a priority.

## The Store is the source of truth

Everything riff knows about a collection lives in the Application Store (`riff.sqlite3`): descriptive metadata and derived data alike — ReplayGain values, Fidelity Passport findings, fingerprints, duplicate edges, play history, playlists and settings. File tags are an import source when a file is first cataloged and an explicit export target when the user asks for a write. After import, tag changes made to a file outside riff surface as **drift** for review; they are never silently re-imported. Audio files are read-only unless the user explicitly asks for a write (ADR 0024).

Because user metadata can exist only in the Store, backing up, exporting and restoring the Store is part of the safety contract: Clear Library removes data that may exist nowhere else.

## Scale and topology

- ~100k–1M tracks and 5–20 TB, across internal drives, external/removable drives and a NAS.
- Some volumes are offline when riff runs; their cataloged Tracks stay visible as offline / last-seen rather than disappearing, and a play attempt on an unavailable Track fails cleanly without removing its history or Favorite state.
- One machine, one user. Windows, macOS and Linux are all first-class from day one.
- Local, removable-drive and mounted network Library Paths share one lifecycle with different identity rules: local by path, removable by stable volume identity, network by configured identity or path-only. A removable drive that returns at a different mount path stays relocation-pending until the listener confirms an explicit, previewed relocation, which rewrites stored paths in one Application Store transaction. There is no drive-local database or cache.

## Design philosophy

**The Store is the record; files are inputs and explicit outputs.** Anything riff knows can be backed up, exported and audited without touching an audio file.

**Nothing writes audio files unless asked.** Scans, measurements, analysis passes and in-app edits never touch the files as a side effect; writing tags back is an explicit export.

**Evidence, not verdicts.** Fidelity findings are facts and `Possible` provenance readings — no score, no confidence colour, no `fake` label. A clean spectrum is not a certificate of lossless provenance.

**The collection can be broken and the interface must not flinch.** Missing files, absent art, half-populated tags, bad encodes and offline disks are normal input; degrading gracefully is part of the feature.

**Offline-first, by default.** No network calls in v1: no streaming, no online lookups, no telemetry. The online tagging tool (MusicBrainz/Discogs lookups) is on the future list; streaming is not in the plan for now.

**Quiet, fast, restrained.** Launch lands on a browsable library, not a spinner, and the interface stays out of the way.

## Who riff is for

riff is for hoarders and archivers with large local collections; the [personas document](./personas.md) describes them. The collector/audiophile and the archivist sharpen the boundary. riff is a personal project with no business model.

## What riff is not (v1)

The complete list of what is deliberately deferred is in [./features.md](./features.md#deferred--future) and the work order in [./roadmap.md](./roadmap.md): no streaming, no online tagging tool yet, no multi-user/server/mobile, no institutional preservation suite, no new player-feature investment, no monetisation.
