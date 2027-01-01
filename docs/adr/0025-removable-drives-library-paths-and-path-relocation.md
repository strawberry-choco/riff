# Removable Drives Are Library Paths with Explicitly Confirmed Path Relocation

**Status**: Accepted
**Date**: 2026-12-26

## Context

A Library Path used to be a raw filesystem path. On Windows that path starts
with a drive letter, on macOS it lives under `/Volumes`, and on Linux it is a
mount point. A removable drive that is unplugged and plugged back in can
return at a different mount path: the Application Store would still treat every
Track path under the old mount point as authoritative, a scan at the new mount
could create duplicate Track rows, and Playlists and analysis rows would keep
pointing at paths that are no longer present.

Path comparison also relied on raw text. On case-insensitive and
Unicode-normalizing filesystems, two spellings of the same directory or file
can compare unequal, so root lookup, duplicate detection, collision checks, and
stored path rewrites could miss an existing row and create an ambiguous
catalog.

An offline volume also needs one honest lifecycle. Its Library Path, Tracks,
Playlists, analysis data, and Watch State must stay understandable and must not
be silently deleted because the volume is absent. Product documentation
previously floated a drive-local database or cache for removable media; that
would be a second collection catalog and conflicts with
[ADR 0024](./0024-application-store-is-the-source-of-truth.md).

Track identity remains its full file path ([decision
003](../product/decisions/003-track-identity-is-path.md)). This decision changes
which stored path a Track has after a user-confirmed relocation; it does not
introduce a content-hash, numeric, or root-relative TrackId.

## Decision

### One Library Path lifecycle for Local, Removable, and Network kinds

Library Path is one fact-set and one implementation for all three volume kinds:
registration, readiness, Watch State, watcher lifecycle, restart hydration, and
retirement are the same operations. The kind is data on the record, not a
separate collection implementation.

Migration 30 adds `library_path_records` beside the legacy `library_paths`
table. A record carries a stable local id, user-facing label, raw
`last_mount_path`, `path_in_volume`, `kind`
(`local` | `removable` | `network`), `identity_source`, optional
`identity_value`, the stored `PathIdentityPolicy`, `last_seen`, and a
`forgotten` flag; migration 31 adds the opt-in `marker_opt_in` flag and the
explicit-confirmation `label_confirmed` flag (both default off and
CHECK-constrained). Existing path-only rows backfill as `Local` / `LocalPath`
records. `SettingsStore::save_library_path_records` persists the records;
`Settings::library_paths` remains the active, non-forgotten raw path list kept
in sync for legacy callers.

Settings offers a **Path Type** choice (Local, Removable, Network) with an
advisory automatic suggestion. The persisted kind remains the listener's
choice; classification never overrides it.

### Identity rules

- **Local:** availability by path. The configured path exists on disk (or an
  observed local volume is at the same mount). Identity source is `local_path`;
  a path is allowed as a local identity and never establishes a removable one.
- **Removable:** availability requires a stable volume identity matching the
  record — Windows volume GUID, macOS filesystem UUID, Linux `/dev/disk/by-uuid`,
  or a collection marker paired with a volume check when present. A removable
  label is a fallback only when no stable identifier exists. A label-only
  identity never auto-matches: a matching volume is offered as a
  `RelocationPending` candidate (and a different volume at the last mount is a
  `Conflict`), requiring explicit preview/confirmation; after confirmation the
  confirmed label is remembered (`label_confirmed`) and only a sole volume with
  that label at the confirmed mount becomes available, so two drives sharing a
  label stay an ambiguous candidate. A drive letter, mount path, or `/Volumes`
  name alone never establishes removable identity.
- **Network:** a configured network identity matches when one is set;
  otherwise the path matches path-only until an identity is configured. The
  identity is set or cleared through the Library Path operation
  (`LibraryPaths::set_network_identity`) from the Diagnostics band, persisted
  in `identity_value`; configuring a different identity at the configured path
  is a conflict and the same identity at another path is relocation-pending. A
  label or basename on another host is never guessed into an identity.
- **Collection markers:** opt-in only (`LibraryPaths::set_marker_opt_in`, the
  Settings Diagnostics toggle). Nothing is written to a volume while merely
  observing it. Enabling requires a mounted removable/optical volume with a
  stable volume id; the marker file `<mount>/.riff-library` records the Library
  Path record id, the record's `identity_value` keeps that stable id as the
  volume check, and `identity_source` becomes `CollectionMarker`. Availability
  accepts a marker only on a removable/optical volume carrying a real
  `StableVolumeId`: same mount + same stored stable id is available; a marker
  match after a UUID change or on a copied drive with another stable id is a
  user-reviewable `RelocationPending` candidate, never silently available; a
  marker on a non-removable, path-only, or network volume is ignored. Disabling
  restores the stable-id identity source and leaves any existing file alone.

Volume identity is a value with a required source
(`marker` | `volume_id` | `label` | `network` | `local_path`), compared as
`(source, value)`. A path identity (`LocalPath`) is never a removable identity.

### Path identity policy and derived path key

Each record stores a `PathIdentityPolicy` with two independent bits: case
folding for case-insensitive volumes, and Unicode canonical equivalence (NFC)
for normalizing volumes. Separator normalization (`\` to `/`, repeated
separators collapsed, trailing separator stripped except a lone root `/` or a
drive root such as `c:/`) always applies before those optional transformations.
The raw stored spelling is never rewritten by comparison: it remains the
authority for display and Store reads.

Every stored Track carries a derived, indexed `tracks.path_key` column owned by
the Application Store. It is computed in Rust by the shared
`riff_library::domain::path_identity::path_key` function when a scan batch
writes a Track and is not part of the Track read columns or a second Track
identity. Folder reads, subtree reads, fingerprint clears,
`remove_library_path`, collision checks, and relocation selection test membership
on the indexed key at component boundaries — `m:/music` never contains
`m:/music2` — rather than by raw equality or byte prefix. The scan batch
computes keys under the policy of the record covering the Track (or the
platform default outside registered roots).

Policy changes recompute affected keys. `save_library_path_records` selects
rows under the previous policy for every record whose path, policy, or
forgotten state changed and recomputes their keys under the new policy in the
same transaction. Migration SQL leaves pre-existing `path_key` values empty;
store open detects empty keys and rebuilds them. The observed volume policy
updates the record before an availability decision or relocation preview uses
it, so a root first registered on one OS is not permanently locked to that
OS's rules.

### Volume observation

`VolumeObserver` is a port owned by `riff-library` (`snapshot`, plus
`poll_changes` returning neutral `Mount` / `Unmount` / `Replace` events).
`SystemVolumeObserver` in `riff-infra` implements it per platform: Windows
volume GUID paths, macOS filesystem UUIDs, and Linux by-uuid identifiers,
reported for every volume the OS gives one for (not only removable and optical
ones), with label fallback only without a stable id on removable/optical
volumes, and network mounts as `NetworkIdentity` that are never removable. A
fixed drive can be removable media (many USB drives report `DRIVE_FIXED` on
Windows), so the stable id it observes is what lets the user reclassify a
Library Path as Removable. Adapters report observed facts only; they never
decide which Library Path is available, write the Store, or render UI.

The Composition Root polls the observer once per second (and on launch) and
applies a snapshot to the Library Path module under the library-session lock.
Availability, readiness, watcher start/stop, and Settings update without a
manual rescan. A transient enumeration failure keeps the last snapshot rather
than falsely unmounting volumes.

### Pure availability and readiness

Availability is a pure decision over the records and one volume snapshot:
**Available**, **Unavailable**, **RelocationPending**, or **Conflict**. The
same identity is mounted at the same path is available; the same removable
identity at a different mount is relocation-pending; a different volume at the
last mount path is a conflict; absent is unavailable. A path match alone never
makes a removable root available. Forgotten records are excluded from
matching and availability.

Readiness in Settings shows the label and a readable sentence — `Vacation Drive
· not connected`, `Vacation Drive · connected at a different path (N:\music)`,
or a conflict diagnostic — never a raw internal state name. The row offers Path
Type, Locate, Diagnostics, Forget, and Remove. Diagnostics shows the
configured identity source/value, the observed volume identity, the policy in
words, the normalized path key, the Network identity editor for Network rows,
and the Collection marker opt-in for Removable rows (explained as unavailable
on other kinds). The relocation preview and confirmation run on a background
worker thread, never on the UI thread; Locate opens the native system folder
picker and resolves the chosen folder against the cached snapshot the Volume
Poll Worker applied rather than enumerating mounted volumes on the UI thread.
Watch State is kept while a volume is absent, but the
watcher is stopped; an unavailable root never looks like an empty folder.
Tracks under an unavailable Library Path show an Offline state in listings
before any playback attempt, so the reason is clear without playing the file.

### Explicit preview and single-transaction relocation

Relocation never happens automatically and is never triggered by a scan.

1. **Preview** (`preview_relocation`) is read-only. It selects affected Tracks
   through the stored policy key, validates the candidate volume and record,
   and reports the old and new roots, observed volume identity, policy, the full
   rewrite map, exact counts for Tracks, Playlist entries, Fingerprints,
   Fidelity rows, and duplicate edges, missing destination files, and every
   blocking collision: destination already exists outside the relocation set,
   duplicate destination, root overlap with another active Library Path
   (compared through policy keys), or policy reinterpretation under the new
   policy.
2. **Confirmation** (`commit_relocation`) runs one immediate durable Store
   transaction with deferred foreign keys and a staging pass. It re-runs
   selection inside the transaction and refuses the whole plan — writing
   nothing and moving no generation — when the live rewrite map or counts
   differ from the preview, the record root/policy/identity changed, the
   candidate volume changed, or any collision exists. It also refuses while a
   scan, analysis pass, or playback queue holds an affected Track.
3. **Atomic rewrite** updates the stored path and derived key on every affected
   Track and playlist entry, the `track_fingerprints` and `track_fidelity`
   rows, duplicate-edge endpoints (recomputed in canonical `track_a < track_b`
   order, collapsing or refusing invalid pairs), the Library Path record, its
   legacy path row, and its Watch State. Play count, last played, date added,
   Favorites, ReplayGain, Fidelity findings, duplicate confidence and overlap,
   and Playlist positions are preserved. The Library, Playlist, Fingerprint,
   and Fidelity generations each move once on success.
4. **After commit**, the session updates the record root and policy, clears the
   pinned candidate, rebinds the watcher at the new mount, and the next scan
   finds the relocated Tracks through freshness without creating duplicates. A
   watcher start failure after a confirmed relocation is a Watch State
   `Warning`, not an unavailable Library Path. Cancel or failure leaves every
   stored path and the previous availability unchanged.

Thumbnails are a rebuildable disk cache; a relocation may miss them and they
rebuild. No thumbnail is a collection fact.

### Forget, Remove, Locate, and gating

- **Forget** marks the record forgotten, stops its watcher, and removes it from
  active registration, automatic matching, and availability. The record and its
  catalog rows stay, and **Locate** can re-enable it at a chosen root.
- **Remove** deletes the Library Path record and its catalog rows as the
  existing retirement operation does, never the audio files on disk. Playlist
  entries referencing removed Tracks remain dangling under the existing
  contract.
- **Locate** opens the system folder picker for an unavailable, conflicting, or
  forgotten Library Path and resolves the chosen folder through the observed
  volume covering it; a relocation-pending row opens the preview directly. A
  folder on the matched volume away from the stored root pins the candidate as
  relocation-pending and opens the preview; it never rewrites paths itself.
- **RootAvailability** is the port scan and analysis workers consult. Scan All
  skips an unavailable root; an unavailable scan reports failure rather than
  success with zero files; each durable scan batch rechecks root availability;
  ReplayGain, Fingerprint, and Fidelity passes skip unavailable Tracks instead
  of reporting analysis failures. The Tracks remain cataloged and browsable.
  Playing an unavailable Track fails cleanly with a playback error notice and
  leaves play history, Favorite state, and Playlist references intact.

### No drive-local database or cache

The Application Store remains the single authoritative collection catalog.
Removable drives are Library Paths in that Store. riff creates no drive-local
database, cache database, sidecar catalog, or second authority, and writes no
marker file onto a removable volume unless the user explicitly opts into a
collection marker. Collection markers, when used, are paired with a volume
identity check so copying one to another drive cannot silently steal a Library
Path.

## Considered Options

- **One drive-local database (caches only) — rejected.** It would introduce a
  second store with its own lifecycle, conflicts, and disappearance cases while
  the main Store still needed all authoritative facts. Removable volumes are
  Library Paths in the one Application Store (ADR 0024).
- **Automatic path rewrite on a new mount — rejected.** A reused drive letter,
  mount-folder name, or shared label can point at the wrong volume. Relocation
  requires a preview and explicit confirmation.
- **Raw `PathBuf` equality or byte-prefix membership — rejected.** It misses
  case and Unicode spelling variants on folding volumes and conflates
  `m:/music` with `m:/music2`. Path policy keys own comparison; raw text is only
  for reading an already-identified row.
- **A separate implementation for each volume kind — rejected.** One Library
  Path lifecycle with different identity rules keeps registration, availability,
  Watch State, watcher lifecycle, and retirement in one module.
- **Path-only or label-only removable identity — rejected.** Reused drive
  letters and duplicate labels would relink the wrong drive. Label is a fallback
  only when no stable identifier exists.
- **Rewriting Track identity to a content hash or numeric id — rejected.** Full
  path identity is the accepted decision; relocation rewrites the stored path
  explicitly instead.

## Consequences

- A removable drive that returns at a new mount path shows relocation-pending
  until the listener confirms the preview; after confirmation every path-keyed
  row moves together and analysis and history stay attached.
- Unplugging a volume removes no catalog rows and never turns a missing root
  into a successful empty scan.
- `tracks.path_key` is an indexed Store-managed derived column; policy changes
  require recomputing affected keys before reads or relocation proceed.
- Folder reads, removal, fingerprint clear, and relocation selection share one
  component-boundary policy-key rule and stay indexed at the 100k–1M-Track
  envelope.
- Settings shows readable availability states and Path Type, Locate,
  Diagnostics, Forget, and Remove actions; no UI reads a raw internal state name.
- The platform adapter boundary is verified in CI (including a macOS job), with
  one manual smoke path per OS for a real removable volume.
- Product and technical docs describe one Store, one Library Path lifecycle, and
  explicit confirmed relocation; no document promises a drive-local cache.

## Related Documents

- [ADR 0024: The Application Store is the source of truth](./0024-application-store-is-the-source-of-truth.md)
- [ADR 0001: SQLite is the authoritative Application Store](./0001-sqlite-is-the-authoritative-application-store.md)
- [Product decision 003: Track identity is the full file path](../product/decisions/003-track-identity-is-path.md)
- [Data model](../technical/data-model.md)
- [Data flow](../technical/data-flow.md)
- [Volume adapter smoke path](../technical/volume-adapter-smoke.md)
