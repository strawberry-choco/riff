# Roadmap

> **Status:** product direction, 2026-12-26. [`features.md`](./features.md) is authoritative for what exists today; [ADR 0024](../adr/0024-application-store-is-the-source-of-truth.md) records the Store-first decision. This is the work order for the collection-manager direction.

riff is becoming a personal, offline-first desktop collection manager for large local audio collections — hoarders and archivers first. The local SQLite Application Store is the single source of truth for descriptive metadata and derived data; audio files are read-only unless the user explicitly asks for a write. Windows, macOS and Linux are all first-class from day one. Personal project, no business model.

## Success criteria (6–12 months)

- **Scale** — ~100k–1M tracks and 5–20 TB across internal drives, external drives and a NAS; some volumes offline. Cataloging and analyzing the collection does not crash or take days, and offline volumes keep their Tracks visible as offline / last-seen; a removable drive that returns at a new mount path waits for an explicit, previewed relocation.
- **Trust** — the problem lists (fake lossless, duplicates, gaps and suspicious tags) are good enough to act on without hand re-checking.
- **Safety** — zero audio-file writes unless explicitly asked; the Store can be backed up, restored and exported.
- **Cleanup** — resolving duplicates, tag repairs and renames/moves are explicit, previewed and reversible.
- **Daily use** — it is the collection manager actually run on the hoard; the full player stays inside riff for playback.

## Phase A — Catalog + audit (v1, now)

1. **Store-first foundation (ADR 0024).**
   - Tag Edit writes the Store; writing tags to files becomes an explicit export.
   - ReplayGain measurement commits Store facts only; writing ReplayGain tags to files is an explicit export.
   - The Library Scan surfaces external tag changes as drift for review; it never silently re-imports them.
   - Store backup / export / restore; Clear Library warns that unexported metadata lives only in the Store.
2. **Scale and offline volumes.**
   - Harden catalog, scan, Fidelity Pass and Fingerprint Pass to the 100k–1M-track envelope across internal, external and NAS locations.
   - Local, removable and network Library Paths share one lifecycle: local roots match by path, removable drives by stable volume identity, and network roots by configured identity or path. Tracks on an unavailable volume stay cataloged and visible as offline / last-seen, are skipped by scans and analysis passes, and fail playback cleanly without losing history or Favorites.
   - A removable drive that returns at a different mount path is relocation-pending until the listener confirms an explicit preview; confirmation rewrites stored paths atomically in the Application Store. Nothing rewrites automatically, and no drive-local database or cache exists.
3. **Collection-wide audit.**
   - Turn Fidelity Passports / Flagged Tracks and acoustic Duplicate Groups into problem lists you can trust: fake lossless, duplicates, gaps and suspicious tags.
4. **Manager surfaces lead, full player stays.**
   - The full local player remains (queue, gapless, ReplayGain, playlists, Now Playing); manager surfaces lead and player features are not a priority.
5. **All three desktops first-class.**
   - Windows, macOS and Linux stay first-class from day one: build, test and release all three.

## Phase B — Cleanup

Explicit, previewed and reversible actions, carried out from inside riff:

- Resolve duplicates (choose which copy survives, act on the rest).
- Tag repairs, including writing edited tags back to files only when asked.
- Rename and move files into a chosen structure.
- Every action shows what will change before it runs and can be undone.

## Phase C — Daily collection cockpit

Make riff the place the collection is browsed, organised and played day to day: manager-first views over the Store, with the full player alongside.

## Later (on the list, not v1)

- **Online tagging tool** — explicit, user-triggered MusicBrainz/Discogs lookups; accepted values are written into the Store. Not built now; listed.
- **Streaming** — not part of the plan for now; may be considered later.

## Out of scope (v1)

- Streaming, the online tagging tool, multi-user/server/mobile deployments, institutional preservation compliance workflows, new player-feature investment, monetisation/GTM.
- Drive-local databases or caches on removable media; removable drives are Library Paths in the single Application Store.
- Equalizer, lyrics display, and the other items catalogued under [Deferred / Future](./features.md#deferred--future).
