# 006: Local-Only Discovery and Metadata Strategy

**Status**: Accepted
**Date**: 2026-12-26

## Context

riff is a collection manager for large local collections. Two questions frame its metadata and discovery choices:

- Where does descriptive metadata live, and who is authoritative when the files and the app disagree?
- How does a local collection provide discovery without depending on the network?

The Store-first decision (ADR 0024) settles the first: the Application Store is the source of truth for descriptive metadata and all derived data; file tags are imported on first catalog and exported only when the user asks; external tag changes surface as drift for review. The second has a local answer: smart playlists built from the Library and play history.

## Decision

1. **Store-first metadata.** Descriptive metadata is imported from file tags into the Application Store on first catalog and lives there from then on. Tag Edit writes the Store; writing tags back into files is an explicit export. External tag changes surface as drift for review, never silently re-imported (ADR 0024).

2. **Local-only discovery.** Discovery and smart playlists are computed locally from Library facts and play history — built-in lists such as Recently Added, Most Played, Never Played and Lost Gems, plus user-authored Custom Smart Playlists (ADR 0021). No recommendation service and no listening data leave the machine.

3. **Progressive disclosure.** The daily surface stays quiet; audit, cleanup and advanced controls remain one step away rather than cluttering browsing and playback.

4. **All desktops first-class.** Windows, macOS and Linux are first-class from day one, including the platform-shaped folder picker and window chrome.

5. **Accessibility from day one.** Keyboard operability, high contrast and reduce-motion support are shipping commitments.

6. **No network in v1.** Metadata and cover art come from the files. An online tagging tool (MusicBrainz/Discogs lookups) is on the future list, not v1; streaming is not in the plan for now.

## Consequences

- Metadata edits persist in the Store and survive rescans; they survive a lost file only if the Store is backed up or the tags were exported to the files.
- Discovery stays offline and private, limited to the facts riff already keeps.
- The folder picker differs by platform (decision 005), while behaviour is otherwise shared.
- Every new surface must keep the keyboard path, high contrast and reduced motion intact.

## Related Documents

- [ADR 0024: The Application Store Is the Source of Truth](../../adr/0024-application-store-is-the-source-of-truth.md)
- [ADR 0021: Smart playlist rules are collection data](../../adr/0021-smart-playlist-rules-are-collection-data.md)
- [001: Offline-First Design](./001-offline-first.md)
- [005: Native Folder Picker on macOS/Windows, Text Input on Linux](./005-native-picker-platform-split.md)
- [Features](../features.md), [Roadmap](../roadmap.md)
