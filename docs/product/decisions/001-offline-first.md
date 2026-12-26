# 001: Offline-First Design

**Status**: Accepted
**Date**: 2026-12-26

## Context

Many music tools are service clients: they require an account, download metadata from the internet, scrobble listening history, or bundle advertising and subscription upsells. riff is built for people who keep their music as local files and prefer local control to cloud convenience — hoarders and archivers first, with the collector and archivist sharpening the boundary (`docs/product/personas.md`).

The collection-manager direction keeps the local database as the source of truth (ADR 0024) and puts an online tagging tool on the future list. Offline-first stays the default; the exception must be bounded and explicit.

## Decision

riff makes no network calls in v1. The application shall not:

- Stream music from the internet.
- Fetch metadata (tags, artwork) from online sources in v1.
- Scrobble or share listening history.
- Create accounts, send telemetry, or phone home.

An explicit, user-triggered **online tagging tool** (MusicBrainz/Discogs lookups, accepted values stored locally) is on the future list, not part of v1. Streaming is not part of the plan for now; it may be considered later. Any future network feature must be explicit and user-triggered — never a background service or a requirement for local use.

## Consequences

**Positive**:
- Zero network activity in v1 — a complete privacy guarantee.
- Simpler architecture: no HTTP client, no authentication, no API integrations, no rate limits.
- No external dependencies that can break, be deprecated, or change terms of service.
- Smaller attack surface: nothing to exploit remotely.
- Serves the hoarder, collector and archivist directly.

**Negative**:
- No online discovery, lyrics fetching or artwork lookup in v1; metadata and covers come from the files.
- An online tagging tool must carry its own consent, rate-limit and error-handling design when built.
- No cloud sync or streaming; the collection lives on one machine.

## Related Documents

- [Overview](../overview.md)
- [Personas](../personas.md)
- [Features](../features.md) — Deferred / Future.
- [Roadmap](../roadmap.md)
