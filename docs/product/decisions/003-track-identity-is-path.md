# 003: Track Identity Is the Full File Path

**Status**: Accepted
**Date**: 2026-07-31

## Context

Every Track in the Library needs an identity for deduplication, queue management and persistence. The options considered were:

- **Content hash** — cryptographically stable, but requires reading the file and changes when tags change.
- **Database auto-ID** — stable across moves, but needs an ID assignment and a migration path.
- **User-assigned ID** — fragile, requires user intervention.
- **Full file path** — simple, derived from `PathBuf::to_string_lossy()`, and matches how the user's collection is laid out on disk.

## Decision

A Track's identity (`TrackId`) is its full file path as a string. The Application Store keys Track rows by that path; the same file always has the same identity no matter which Library Path discovered it. Paths on a volume that is currently offline stay in the catalog.

## Consequences

**Positive**:
- Automatic deduplication: the same file path cannot appear twice in the Library.
- Cross-root deduplication: the same file scanned through overlapping Library Paths is one Track.
- No extra identity infrastructure; paths map directly to the user's files.

**Negative**:
- Moving or renaming a file makes the old Track row stale; a rescan catalogs it as a new Track.
- A drive-letter or mount-point change (for example after reconnecting an external drive) changes every path under it; offline volumes are cataloged by path, and future removable-drive support (a drive-local cache DB, main Store authoritative) must account for this.
- The identity is fragile to path changes — accepted for simplicity.

## Related Documents

- [Features](../features.md) — Library Paths, Library Scanning.
- [Data Model](../../technical/data-model.md).
- [Data Flow](../../technical/data-flow.md).
- [ADR 0024: The Application Store Is the Source of Truth](../../adr/0024-application-store-is-the-source-of-truth.md).
