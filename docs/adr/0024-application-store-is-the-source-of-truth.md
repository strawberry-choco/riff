# The Application Store Is the Source of Truth; File Tags Are Import and Export

**Status**: Accepted
**Date**: 2026-12-26

riff is a collection manager for people with large local libraries. The durable record of such a collection is the
Application Store (ADR 0001), not the tags any one file happens to carry: files are removed, edited by other tools,
live on drives that are offline, and cannot hold the derived data — fingerprints, fidelity reports, play history —
that the manager exists to keep. The product rule is therefore: **the Store is authoritative for all collection
data, and audio files are read-only unless the user explicitly asks for a write.**

## Decision

### Authority

The Application Store is the single source of truth for every collection fact:

- **Descriptive metadata** — title, artist, album, dates, genres, track/disc numbers, artwork references, and any
  other tag-backed field riff shows or searches.
- **Derived data** — ReplayGain values, Fidelity Passport / Flagged Tracks results, fingerprints, duplicate
  edges, play history, and future analysis outputs.

Audio files are inputs and explicit outputs. No scan, measurement, analysis pass, or in-app edit writes to an
audio file as a side effect.

### Import and drift

A file's tags are imported into the Store when the file is first cataloged. After a Track exists in the Store, the
file's tags are no longer authoritative: when a file's tags change outside riff (its source stamp changes), the
Library Scan does not refresh the Store row. It records the change as **drift** for the user to review — accept
the file's tags into the Store, or keep the Store's values. Drift is never auto-imported and never silently
overwritten.

### Edits and export

Editing tags in riff (the Inline Tag Editor and any future metadata edit) writes the Store only. Writing metadata
back into audio files is a separate, explicit export action invoked by the user on a chosen track, album, or
selection, with a preview of the fields it will write. Writing ReplayGain values to file tags is the same kind of
explicit export; ReplayGain measurement itself is Store-only.

### Derived passes

ReplayGain, Fidelity, Fingerprint, and later analysis passes commit Store facts only and never call the metadata
writer's file-writing path. ReplayGain and fingerprints both live in the Application Store.

### Destructive operations

Clear Library and removing a Library Path remove Store facts. User metadata that was never exported exists only
in the Store, so backing up, exporting, and restoring the Store is part of the safety contract. UI and
documentation must say so where those operations are offered.

## Considered Options

- **File tags authoritative, Store mirrors — rejected.** It writes files during normal editing and measurement and
  makes what riff knows depend on the filesystem. External tools would remain the effective authority, and files
  would be modified without an explicit user request.
- **Per-fact split (files own descriptive metadata, Store owns derived data) — rejected.** Two authorities for one
  collection record; in-app metadata edits would still write files, and external re-tags would silently change what
  the manager displays. The chosen design is full Store-first with drift review.
- **Auto-reimport external tag changes — rejected.** It would silently overwrite in-app edits; drift is surfaced
  for review instead.
- **Store-only, no export — rejected.** Files leave the application (other players, DAPs, backups). Explicit
  export preserves portability without making the file the authority.
- **Drive-local DB on removable media — rejected (ADR 0025).** A removable drive is registered as a Library Path
  in the one Application Store; riff keeps no drive-local database or cache, so the Store stays the single
  authoritative catalog.

## Consequences

- The file-first write ordering, its "a file-write failure leaves the Store untouched" rule, and scan self-healing
  of drift no longer apply.
- `ReplayGainPass` (`crates/riff-library/src/app/replaygain_pass.rs`) no longer composes the file-write port on
  its normal path: measurement commits Store facts only. The `ReplayGainWriter` adapter
  (`LoftyMetadataWriter::write_replaygain` in `crates/riff-infra/src/media/metadata_writer.rs`) is used only by
  the explicit export action.
- Tag Edit writes the Store; writing tags to files becomes an explicit export use case. The Library Scan's
  freshness filter still detects changed files, but reports drift instead of refreshing Store rows.
- Clear Library removes Store facts that may not exist anywhere else; Store backup, export, and restore are
  required safety features. Removing a Library Path and clearing a Path's analysis data follow the same
  principle.
- Product and technical documentation that states the file is the source of truth must be updated when the
  behavior changes.
- The future online tagging tool may write accepted lookup values into the Store; it does not change file
  authority.
