//! Album-consistency ranking for the Flagged Tracks review list.
//!
//! This is a **pure** rule over the flagged row summaries the Fidelity Store
//! serves: it reads each row's Track metadata and stored cutoff evidence and
//! returns a deterministic rank, performing no file, store, or analyzer work.
//! The listing projection runs it over the whole flagged list once per
//! generation, before slicing, so album-consistent Tracks precede isolated
//! flags across every page.
//!
//! ## What counts as an Album
//!
//! Tracks are grouped by Album identity: the normalized `(album_artist
//! fallback to artist, album)` pair. Normalization trims and lowercases both
//! members, so casing and stray whitespace never split one Album. A Track
//! with no album title, or with neither an album artist nor an artist, has
//! no Album identity and forms its own isolated group — it can never make an
//! Album consistent, nor be made consistent by another.
//!
//! ## What counts as consistent evidence
//!
//! Only the two spectrum findings that carry a measured cutoff participate:
//! `PossibleTranscode` (mask bit 3) and `PossibleNarrowBand` (mask bit 7).
//! A Track's cutoff evidence is that finding kind plus the cutoff bucket
//! `floor(cutoff_hz / CUTOFF_BUCKET_HZ)` — the analyzer's own 0.5 kHz
//! stability buckets. An Album is **consistent** when at least two of its
//! Tracks share the same `(kind, bucket)`. Tracks without a cutoff (other
//! findings, failed or direct-measurement rows) contribute no evidence and
//! stay isolated.
//!
//! ## Determinism and ties
//!
//! The rank is a stable partition: consistent rows first, isolated rows
//! behind, with the input order preserved inside each group. The store
//! serves flagged rows in `path ASC` order, so a stable partition by rank
//! yields path order within each group — no sort, no hash iteration order,
//! no tie-breaking by anything but the input position.

use std::collections::HashMap;

use riff_persistence::fidelity::FlaggedTrack;

/// The bucket width, in hertz, a measured cutoff is floored into before two
/// Tracks are compared for shared evidence. 0.5 kHz — the analyzer's own
/// per-frame stability bucket, so the album rule compares cutoffs at the
/// same resolution the stability fact is derived at.
pub const CUTOFF_BUCKET_HZ: f64 = 500.0;

/// The mask bit of `PossibleTranscode` — a cutoff cliff finding that carries a
/// measured cutoff. The one spectrum finding kind the album rule reads as
/// transcode evidence.
pub const POSSIBLE_TRANSCODE_BIT: u64 = 1 << 3;

/// The mask bit of `PossibleNarrowBand` — a narrowed-spectrum finding that
/// carries a measured cutoff. The other spectrum finding kind the album rule
/// reads as evidence.
pub const POSSIBLE_NARROW_BAND_BIT: u64 = 1 << 7;

/// The provenance Finding kind a Track's cutoff evidence comes from. Only
/// these two kinds carry a cutoff; every other finding bit and every status
/// is ignored by the album rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CutoffEvidenceKind {
    /// `PossibleTranscode` (mask bit 3): a steep, stable cutoff cliff.
    PossibleTranscode,
    /// `PossibleNarrowBand` (mask bit 7): a spectrum narrowed into the
    /// ambiguity band or narrowed without a stable steep wall.
    PossibleNarrowBand,
}

/// Where a Track sits in the ranked flagged listing: album-consistent rows
/// first, isolated rows behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FlaggedRank {
    /// The Track shares cutoff evidence with at least one other Track of its
    /// Album. Sorts ahead of isolated rows.
    AlbumConsistent,
    /// An isolated flag: a single-Track Album, a Track with no Album identity,
    /// or an Album whose Tracks share no cutoff evidence.
    Isolated,
}

/// One Track's cutoff provenance evidence: the finding kind and the cutoff
/// bucket it lands in. `None` when the row carries neither a participating
/// finding bit nor a measured cutoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CutoffEvidence {
    /// The finding kind the evidence comes from.
    pub kind: CutoffEvidenceKind,
    /// `floor(cutoff_hz / CUTOFF_BUCKET_HZ)` — the calibrated bucket index.
    pub bucket: i64,
}

/// The Album identity a Track is grouped by: the normalized album artist
/// (falling back to the artist) and the normalized album title.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AlbumIdentity {
    artist: String,
    album: String,
}

/// Trim and lowercase a metadata member; `None` when it is absent or only
/// whitespace, so an empty tag never becomes an identity member.
fn normalize(value: Option<&str>) -> Option<String> {
    value
        .map(|raw| raw.trim().to_lowercase())
        .filter(|normalized| !normalized.is_empty())
}

/// The Album identity of one flagged row, or `None` when the row has no
/// album title or neither an album artist nor an artist — such a row is its
/// own isolated group.
fn album_identity(row: &FlaggedTrack) -> Option<AlbumIdentity> {
    let metadata = &row.track.metadata;
    let album = normalize(metadata.album.as_deref())?;
    let artist = normalize(metadata.album_artist.as_deref())
        .or_else(|| normalize(metadata.artist.as_deref()))?;
    Some(AlbumIdentity { artist, album })
}

/// The cutoff provenance evidence one flagged row contributes, or `None` when
/// it carries none: no participating finding bit, no measured cutoff, or a
/// cutoff that is not a finite number (which cannot be bucketed and so never
/// counts as shared evidence).
///
/// `PossibleTranscode` (bit 3) takes precedence over `PossibleNarrowBand`
/// (bit 7) when both bits are set, matching the three-level rule's mutual
/// exclusivity; a row never contributes evidence of both kinds at once.
fn cutoff_evidence(row: &FlaggedTrack) -> Option<CutoffEvidence> {
    let kind = if row.finding_mask & POSSIBLE_TRANSCODE_BIT != 0 {
        CutoffEvidenceKind::PossibleTranscode
    } else if row.finding_mask & POSSIBLE_NARROW_BAND_BIT != 0 {
        CutoffEvidenceKind::PossibleNarrowBand
    } else {
        return None;
    };
    let cutoff = row.cutoff_hz?;
    if !cutoff.is_finite() {
        return None;
    }
    // A finite cutoff in a plausible range buckets exactly; an out-of-range
    // cutoff saturates rather than wrapping, so a bogus value can never
    // collide with a real bucket. The clamp bounds the value to the i32
    // range, so a cutoff far beyond any real sample rate saturates instead of
    // wrapping.
    let bucket = (cutoff / CUTOFF_BUCKET_HZ)
        .floor()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the value is finite and clamped to the i32 range above"
    )]
    let bucket = bucket as i64;
    Some(CutoffEvidence { kind, bucket })
}

/// The rank of every row in `rows`, in input order.
///
/// Two passes over the rows, no sorting and no allocation beyond the identity
/// and evidence maps: first count how many Tracks of each Album share each
/// `(kind, bucket)`; then a Track is album-consistent exactly when its own
/// evidence's count in its own Album reaches two. A Track whose evidence is
/// unique, whose Album is unknown, or that carries no evidence is isolated.
///
/// The input order is the row order the store serves (`path ASC`), and the
/// caller applies this rank with a stable partition, so ties keep input
/// order within each group.
#[must_use]
pub fn rank_flagged_tracks(rows: &[FlaggedTrack]) -> Vec<FlaggedRank> {
    let identities: Vec<Option<AlbumIdentity>> = rows.iter().map(album_identity).collect();
    let evidences: Vec<Option<CutoffEvidence>> = rows.iter().map(cutoff_evidence).collect();

    // For each Album, the evidence signatures its Tracks carry and how many
    // carry each.
    let mut shared_counts: HashMap<&AlbumIdentity, HashMap<CutoffEvidence, usize>> = HashMap::new();
    for (identity, evidence) in identities.iter().zip(&evidences) {
        if let (Some(identity), Some(evidence)) = (identity, evidence) {
            *shared_counts
                .entry(identity)
                .or_default()
                .entry(*evidence)
                .or_insert(0) += 1;
        }
    }

    identities
        .iter()
        .zip(&evidences)
        .map(|(identity, evidence)| match (identity, evidence) {
            (Some(identity), Some(evidence)) => {
                let count = shared_counts
                    .get(identity)
                    .and_then(|by_evidence| by_evidence.get(evidence))
                    .copied()
                    .unwrap_or(0);
                if count >= 2 {
                    FlaggedRank::AlbumConsistent
                } else {
                    FlaggedRank::Isolated
                }
            }
            // No Album identity or no cutoff evidence: never consistent.
            _ => FlaggedRank::Isolated,
        })
        .collect()
}

/// The flagged rows ordered for the review listing: album-consistent rows
/// first, isolated rows behind, with the input order (the store's path
/// order) preserved inside each group. This is the stable partition the
/// ranking is applied with; it consumes the rows and moves them into the
/// result without cloning a single row.
#[must_use]
pub fn order_flagged_tracks(rows: Vec<FlaggedTrack>) -> Vec<FlaggedTrack> {
    let ranks = rank_flagged_tracks(&rows);
    let mut consistent = Vec::new();
    let mut isolated = Vec::new();
    for (row, rank) in rows.into_iter().zip(ranks) {
        match rank {
            FlaggedRank::AlbumConsistent => consistent.push(row),
            FlaggedRank::Isolated => isolated.push(row),
        }
    }
    consistent.extend(isolated);
    consistent
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_persistence::fidelity::FidelityStatus;
    use riff_persistence::track::{Track, TrackId, TrackMetadata};
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::time::Duration;

    /// One flagged row: the Track metadata, a finding mask, and a cutoff.
    fn row(
        path: &str,
        album_artist: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
        finding_mask: u64,
        cutoff_hz: Option<f64>,
    ) -> FlaggedTrack {
        let metadata = TrackMetadata {
            title: Some(path.to_string()),
            album_artist: album_artist.map(str::to_string),
            artist: artist.map(str::to_string),
            album: album.map(str::to_string),
            ..TrackMetadata::default()
        };
        FlaggedTrack {
            track: Track::fresh_scan(
                TrackId(path.to_string()),
                PathBuf::from(path),
                metadata,
                Some(Duration::from_secs(15)),
                None,
                None,
                None,
            ),
            status: FidelityStatus::Ready,
            error: None,
            finding_mask,
            cutoff_hz,
        }
    }

    fn transcode(path: &str, album_artist: &str, album: &str, cutoff_hz: f64) -> FlaggedTrack {
        row(
            path,
            Some(album_artist),
            None,
            Some(album),
            POSSIBLE_TRANSCODE_BIT,
            Some(cutoff_hz),
        )
    }

    fn narrow_band(path: &str, album_artist: &str, album: &str, cutoff_hz: f64) -> FlaggedTrack {
        row(
            path,
            Some(album_artist),
            None,
            Some(album),
            POSSIBLE_NARROW_BAND_BIT,
            Some(cutoff_hz),
        )
    }

    /// The order the convenience function returns, as Track paths.
    fn ordered_paths(rows: Vec<FlaggedTrack>) -> Vec<String> {
        order_flagged_tracks(rows)
            .into_iter()
            .map(|row| row.track.id.0)
            .collect()
    }

    #[test]
    fn two_tracks_sharing_a_cutoff_bucket_in_one_album_are_consistent() {
        let rows = vec![
            transcode("f:\\a.flac", "Artist", "Album", 16_000.0),
            transcode("f:\\b.flac", "Artist", "Album", 16_250.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::AlbumConsistent, FlaggedRank::AlbumConsistent],
            "the same finding kind inside the same 0.5 kHz bucket makes the Album consistent"
        );
        assert_eq!(
            ordered_paths(rows),
            vec!["f:\\a.flac".to_string(), "f:\\b.flac".to_string()]
        );
    }

    #[test]
    fn a_cutoff_bucket_boundary_is_the_bucket_floor() {
        // 16_499.9 floors to bucket 32; 16_500.0 floors to bucket 33.
        let rows = vec![
            transcode("f:\\a.flac", "Artist", "Album", 16_499.9),
            transcode("f:\\b.flac", "Artist", "Album", 16_500.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "cutoffs in adjacent buckets do not share evidence"
        );
    }

    #[test]
    fn same_album_different_buckets_is_not_consistent() {
        let rows = vec![
            transcode("f:\\a.flac", "Artist", "Album", 16_000.0),
            transcode("f:\\b.flac", "Artist", "Album", 19_000.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "the same Album with cutoffs in different buckets is not consistent"
        );
    }

    #[test]
    fn same_album_same_bucket_different_finding_kinds_is_not_consistent() {
        let rows = vec![
            transcode("f:\\a.flac", "Artist", "Album", 16_000.0),
            narrow_band("f:\\b.flac", "Artist", "Album", 16_100.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "shared cutoff without the same finding kind is not shared evidence"
        );
    }

    #[test]
    fn a_single_track_album_is_not_consistent() {
        let rows = vec![transcode("f:\\a.flac", "Artist", "Album", 16_000.0)];
        assert_eq!(rank_flagged_tracks(&rows), vec![FlaggedRank::Isolated]);
    }

    #[test]
    fn a_track_with_no_album_is_isolated_even_with_identical_evidence() {
        let rows = vec![
            row(
                "f:\\a.flac",
                Some("Artist"),
                None,
                None,
                POSSIBLE_TRANSCODE_BIT,
                Some(16_000.0),
            ),
            row(
                "f:\\b.flac",
                Some("Artist"),
                None,
                None,
                POSSIBLE_TRANSCODE_BIT,
                Some(16_000.0),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "a Track with no album title never joins an Album"
        );
    }

    #[test]
    fn a_track_with_no_artist_and_no_album_artist_is_isolated() {
        let rows = vec![
            row(
                "f:\\a.flac",
                None,
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                Some(16_000.0),
            ),
            row(
                "f:\\b.flac",
                None,
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                Some(16_000.0),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "a Track with no album artist and no artist has no Album identity"
        );
    }

    #[test]
    fn album_identity_falls_back_to_the_artist_and_normalizes_case_and_space() {
        let rows = vec![
            transcode("f:\\a.flac", "  The Artist ", "Album", 16_000.0),
            row(
                "f:\\b.flac",
                None,
                Some("the artist"),
                Some("  ALBUM "),
                POSSIBLE_TRANSCODE_BIT,
                Some(16_200.0),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::AlbumConsistent, FlaggedRank::AlbumConsistent],
            "the album artist falls back to the artist, and both members are trimmed and lowercased"
        );
    }

    #[test]
    fn album_artist_wins_over_artist_when_both_are_present() {
        let rows = vec![
            // Both Tracks share album_artist `VA`; the differing `artist` must
            // not split the Album.
            row(
                "f:\\a.flac",
                Some("VA"),
                Some("Singer One"),
                Some("Compilation"),
                POSSIBLE_TRANSCODE_BIT,
                Some(16_000.0),
            ),
            row(
                "f:\\b.flac",
                Some("VA"),
                Some("Singer Two"),
                Some("Compilation"),
                POSSIBLE_TRANSCODE_BIT,
                Some(16_100.0),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::AlbumConsistent, FlaggedRank::AlbumConsistent],
            "the album artist is the identity member when present"
        );
    }

    #[test]
    fn different_albums_are_never_consistent_with_each_other() {
        let rows = vec![
            transcode("f:\\a.flac", "Artist", "Album One", 16_000.0),
            transcode("f:\\b.flac", "Artist", "Album Two", 16_000.0),
            transcode("f:\\c.flac", "Other Artist", "Album One", 16_000.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![
                FlaggedRank::Isolated,
                FlaggedRank::Isolated,
                FlaggedRank::Isolated
            ],
            "evidence is only shared inside one Album identity"
        );
    }

    #[test]
    fn multiple_groups_rank_each_on_its_own_evidence() {
        let rows = vec![
            transcode("f:\\01.flac", "Artist", "Album One", 16_000.0),
            transcode("f:\\02.flac", "Artist", "Album One", 16_200.0),
            transcode("f:\\03.flac", "Artist", "Album Two", 16_000.0),
            narrow_band("f:\\04.flac", "Artist", "Album Two", 16_100.0),
            transcode("f:\\05.flac", "Artist", "Album Three", 16_000.0),
            transcode("f:\\06.flac", "Artist", "Album Three", 16_100.0),
            transcode("f:\\07.flac", "Artist", "Album Four", 16_000.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![
                FlaggedRank::AlbumConsistent,
                FlaggedRank::AlbumConsistent,
                FlaggedRank::Isolated,
                FlaggedRank::Isolated,
                FlaggedRank::AlbumConsistent,
                FlaggedRank::AlbumConsistent,
                FlaggedRank::Isolated,
            ]
        );
    }

    #[test]
    fn ordering_is_a_stable_partition_preserving_input_order_within_each_group() {
        let rows = vec![
            transcode("f:\\z.flac", "Artist", "Album One", 16_000.0),
            transcode("f:\\m.flac", "Artist", "Album One", 16_200.0),
            transcode("f:\\b.flac", "Artist", "Album Two", 16_000.0),
            transcode("f:\\a.flac", "Artist", "Album Two", 16_100.0),
            transcode("f:\\x.flac", "Artist", "Solo", 16_000.0),
            transcode("f:\\y.flac", "Artist", "Solo Two", 16_000.0),
        ];
        assert_eq!(
            ordered_paths(rows),
            vec![
                "f:\\z.flac".to_string(),
                "f:\\m.flac".to_string(),
                "f:\\b.flac".to_string(),
                "f:\\a.flac".to_string(),
                "f:\\x.flac".to_string(),
                "f:\\y.flac".to_string(),
            ],
            "consistent rows move ahead, input order holds inside each group"
        );
    }

    #[test]
    fn ties_are_deterministic_across_repeated_calls() {
        let make = || {
            vec![
                transcode("f:\\c.flac", "Artist", "Album", 16_000.0),
                transcode("f:\\a.flac", "Artist", "Album", 16_100.0),
                transcode("f:\\b.flac", "Artist", "Album", 16_200.0),
                transcode("f:\\d.flac", "Artist", "Other", 16_000.0),
            ]
        };
        let first = ordered_paths(make());
        for _ in 0..8 {
            assert_eq!(
                ordered_paths(make()),
                first,
                "equal-rank rows keep input order, never a hash or sort order"
            );
        }
        assert_eq!(
            first,
            vec![
                "f:\\c.flac".to_string(),
                "f:\\a.flac".to_string(),
                "f:\\b.flac".to_string(),
                "f:\\d.flac".to_string(),
            ]
        );
    }

    #[test]
    fn narrow_band_buckets_are_shared_evidence() {
        let rows = vec![
            narrow_band("f:\\a.flac", "Artist", "Album", 19_800.0),
            narrow_band("f:\\b.flac", "Artist", "Album", 19_950.0),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::AlbumConsistent, FlaggedRank::AlbumConsistent],
            "two PossibleNarrowBand rows in one bucket make the Album consistent"
        );
    }

    #[test]
    fn a_track_without_a_measured_cutoff_contributes_no_evidence() {
        let rows = vec![
            row(
                "f:\\a.flac",
                Some("Artist"),
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                None,
            ),
            row(
                "f:\\b.flac",
                Some("Artist"),
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                None,
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "a finding bit without a measured cutoff is not shared evidence"
        );
    }

    #[test]
    fn findings_without_a_cutoff_never_make_an_album_consistent() {
        // Clipped (bit 0), Upscale (bit 4), MixedSources (bit 8): none of
        // these carry a cutoff, so even identical rows stay isolated.
        let rows = vec![
            row(
                "f:\\a.flac",
                Some("Artist"),
                None,
                Some("Album"),
                1 << 0,
                None,
            ),
            row(
                "f:\\b.flac",
                Some("Artist"),
                None,
                Some("Album"),
                1 << 0,
                None,
            ),
            row(
                "f:\\c.flac",
                Some("Artist"),
                None,
                Some("Album"),
                1 << 4,
                Some(16_000.0),
            ),
            row(
                "f:\\d.flac",
                Some("Artist"),
                None,
                Some("Album"),
                1 << 4,
                Some(16_000.0),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated; 4],
            "only PossibleTranscode and PossibleNarrowBand carry cutoff evidence"
        );
    }

    #[test]
    fn failed_and_direct_measurement_rows_are_ignored() {
        let mut failed = transcode("f:\\a.flac", "Artist", "Album", 16_000.0);
        failed.status = FidelityStatus::Failed;
        failed.error = Some("decode boom".to_string());
        failed.finding_mask = 1 << 6;
        let mut truncated = transcode("f:\\b.flac", "Artist", "Album", 16_000.0);
        truncated.finding_mask = 1 << 2;
        let mut other = transcode("f:\\c.flac", "Artist", "Album", 16_000.0);
        other.finding_mask = 1 << 1;

        let rows = vec![failed, truncated, other];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated; 3],
            "a failed row, a truncated row, and an integrity-mismatch row never share evidence"
        );
    }

    #[test]
    fn a_transcode_bit_wins_over_a_narrow_band_bit_when_both_are_set() {
        // A row with both spectrum bits is not a real rule outcome, but the
        // evidence choice is pinned: transcode (bit 3) takes precedence, so a
        // bit-3 + bit-7 row shares with another bit-3 row and not with a
        // bit-7-only row.
        let both = row(
            "f:\\a.flac",
            Some("Artist"),
            None,
            Some("Album"),
            POSSIBLE_TRANSCODE_BIT | POSSIBLE_NARROW_BAND_BIT,
            Some(16_000.0),
        );
        let transcode_only = transcode("f:\\b.flac", "Artist", "Album", 16_000.0);
        let narrow_only = narrow_band("f:\\c.flac", "Artist", "Album", 16_000.0);
        assert_eq!(
            rank_flagged_tracks(&[both, transcode_only, narrow_only]),
            vec![
                FlaggedRank::AlbumConsistent,
                FlaggedRank::AlbumConsistent,
                FlaggedRank::Isolated
            ]
        );
    }

    #[test]
    fn a_non_finite_cutoff_contributes_no_evidence() {
        let rows = vec![
            row(
                "f:\\a.flac",
                Some("Artist"),
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                Some(f64::NAN),
            ),
            row(
                "f:\\b.flac",
                Some("Artist"),
                None,
                Some("Album"),
                POSSIBLE_TRANSCODE_BIT,
                Some(f64::INFINITY),
            ),
        ];
        assert_eq!(
            rank_flagged_tracks(&rows),
            vec![FlaggedRank::Isolated, FlaggedRank::Isolated],
            "a cutoff that is not finite cannot be bucketed"
        );
    }

    #[test]
    fn an_empty_list_ranks_to_an_empty_list() {
        assert_eq!(rank_flagged_tracks(&[]), Vec::<FlaggedRank>::new());
        assert_eq!(ordered_paths(Vec::new()), Vec::<String>::new());
    }

    #[test]
    fn the_bucket_is_the_floor_of_cutoff_over_the_named_constant() {
        // 16_000 / 500 = 32; 16_499 / 500 = 32.998 -> 32; 16_500 / 500 = 33.
        let at = |cutoff: f64| {
            let rows = [transcode("f:\\a.flac", "A", "B", cutoff)];
            cutoff_evidence(&rows[0]).expect("the row carries evidence")
        };
        assert_eq!(at(16_000.0).bucket, 32);
        assert_eq!(at(16_499.999).bucket, 32);
        assert_eq!(at(16_500.0).bucket, 33);
        assert_eq!(at(0.0).bucket, 0);
    }

    #[test]
    fn a_hash_set_is_not_used_for_evidence_uniqueness() {
        // Compile-time guard that the evidence key stays hashable and the
        // signature is `(kind, bucket)` — not just the bucket. Two rows with
        // the same bucket but different kinds must be distinguishable.
        let a = CutoffEvidence {
            kind: CutoffEvidenceKind::PossibleTranscode,
            bucket: 32,
        };
        let b = CutoffEvidence {
            kind: CutoffEvidenceKind::PossibleNarrowBand,
            bucket: 32,
        };
        let distinct: HashSet<CutoffEvidence> = [a, b].into_iter().collect();
        assert_eq!(distinct.len(), 2);
    }
}
