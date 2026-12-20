//! Candidate blocking over raw `u32` fingerprint sequences.
//!
//! Blocking never runs the full matcher over every pair. It is a transient
//! index built on the Fingerprint worker:
//!
//! 1. **Duration window.** A pair is considered only when the two measured
//!    durations differ by at most [`DURATION_TOLERANCE`] plus
//!    [`DURATION_SAFETY_MARGIN`].
//! 2. **Banded index.** A sub-fingerprint is *sampled* when its low
//!    [`SAMPLE_BITS`] bits are zero — a content-defined choice, so a shifted
//!    copy samples the same positions and an arbitrary alignment offset is
//!    recovered from the posting positions. A sampled sub-fingerprint is
//!    keyed by its low [`BAND_BITS`] bits (the sampling bits are part of the
//!    band, so equal bands are equally sampled). A posting list longer than
//!    [`MAX_BAND_POSTING`] is a common band (a held chord, a repeated loop,
//!    silence) and is dropped entirely so it cannot fan out the Library.
//! 3. **Offset vote.** Matching band hits from two Tracks vote for the
//!    alignment offset `position_b - position_a` they imply. A pair becomes a
//!    candidate only when at least [`MIN_BAND_VOTES`] votes agree on one
//!    offset (within [`OFFSET_VOTE_JITTER`]). The qualifying offsets are
//!    proposed to the full matcher.
//!
//! The index is transient: it holds postings only, never raw fingerprints,
//! and drops when the blocking pass ends. V1 persists no band-index table.

use std::collections::HashMap;
use std::time::Duration;

/// Same-recording duration tolerance: encoders and masters of one recording
/// can differ by a fraction of a second, but not by more than this.
pub const DURATION_TOLERANCE: Duration = Duration::from_secs(2);

/// Safety margin added to [`DURATION_TOLERANCE`] so a near-boundary duplicate
/// is not lost to decoder padding or container duration rounding.
pub const DURATION_SAFETY_MARGIN: Duration = Duration::from_secs(1);

/// Number of low bits used as the content-defined sampling criterion: a
/// sub-fingerprint is sampled when these bits are zero (one in four).
pub const SAMPLE_BITS: u32 = 2;

/// Width of the indexed band, in bits of the mixed 32-bit sub-fingerprint.
/// Twenty-four bits keep unrelated collisions negligible while bounding the
/// key space to sixteen million buckets; the sampling bits are inside the
/// band.
pub const BAND_BITS: u32 = 24;

/// A posting list longer than this is a common band and is discarded.
pub const MAX_BAND_POSTING: usize = 128;

/// Minimum offset votes for a pair to become a candidate.
pub const MIN_BAND_VOTES: u32 = 2;

/// Votes within this many positions of an offset count toward that offset,
/// absorbing one-frame encoder or resampler shifts.
pub const OFFSET_VOTE_JITTER: i64 = 1;

const SAMPLE_MASK: u32 = (1 << SAMPLE_BITS) - 1;
const BAND_MASK: u32 = (1 << BAND_BITS) - 1;

/// Mix a sub-fingerprint so the sampling and band bits are spread across the
/// whole 32-bit value instead of riding on the biased classifier output bits.
/// Equal sub-fingerprints always mix equally, so a shifted copy samples the
/// same positions.
#[inline]
fn mix(hash: u32) -> u32 {
    hash.wrapping_mul(0x9E37_79B9).rotate_left(13)
}

/// The band a sub-fingerprint is indexed under, or `None` when it is not
/// sampled. Sampling is content-defined: the low [`SAMPLE_BITS`] mixed bits
/// must be zero.
#[inline]
fn band_of(hash: u32) -> Option<u32> {
    let mixed = mix(hash);
    (mixed & SAMPLE_MASK == 0).then_some(mixed & BAND_MASK)
}

/// One index posting: which Track and at which position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BandPosting {
    pub track: usize,
    pub position: u32,
}

/// A pair proposed by blocking for full verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidatePair {
    /// Lower Track id.
    pub a: usize,
    /// Higher Track id.
    pub b: usize,
    /// Highest offset-vote count among the proposed offsets.
    pub votes: u32,
    /// Qualifying alignment offsets: `a[i]` aligns with `b[i + offset]`.
    pub offsets: Vec<i64>,
}

/// A Track handed to blocking.
#[derive(Debug, Clone, Copy)]
pub struct BlockingTrack<'a> {
    pub id: usize,
    pub duration: Duration,
    pub raw: &'a [u32],
}

/// Transient banded index over content-defined sampled sub-fingerprints.
///
/// Internally a direct band table (`1 << BAND_BITS` heads plus per-band
/// posting counts) over one contiguous node arena, so a 50k-Track library
/// holds postings in a few hundred MiB instead of millions of small `Vec`
/// allocations. The band, sampling, ban, vote, and candidate rules are
/// identical to the Gate 0 algorithm.
#[derive(Debug, Default)]
pub struct BlockingIndex {
    /// Head node index per band (`0` = empty); allocated on first insert.
    heads: Vec<u32>,
    /// Posting count per band (`BANNED` once the bucket reached the cap).
    counts: Vec<u8>,
    /// Posting arena; index `0` is the null node.
    nodes: Vec<PostingNode>,
    durations: HashMap<usize, Duration>,
    duration_window: Duration,
}

/// One arena node: a posting in a band's linked list.
#[derive(Debug, Clone, Copy)]
struct PostingNode {
    track: u32,
    position: u32,
    next: u32,
}

/// Per-band count sentinel marking a common band that was banned.
const BANNED: u8 = u8::MAX;

impl BlockingIndex {
    /// A fresh index with the fixed duration window.
    #[must_use]
    pub fn new() -> Self {
        Self {
            duration_window: DURATION_TOLERANCE + DURATION_SAFETY_MARGIN,
            ..Self::default()
        }
    }

    /// The fixed duration window: same-recording tolerance plus safety margin.
    #[must_use]
    pub fn duration_window(&self) -> Duration {
        self.duration_window
    }

    /// Allocate the direct band table and the null arena node on first use.
    fn ensure_bands(&mut self) {
        if self.heads.is_empty() {
            self.heads = vec![0; 1 << BAND_BITS];
            self.counts = vec![0; 1 << BAND_BITS];
            self.nodes.push(PostingNode {
                track: 0,
                position: 0,
                next: 0,
            });
        }
    }

    /// Index one Track's sampled bands. A bucket that reaches
    /// [`MAX_BAND_POSTING`] is banned and its postings dropped, so a common
    /// band never fans out.
    pub fn insert(&mut self, track: usize, duration: Duration, raw: &[u32]) {
        self.durations.insert(track, duration);
        let Ok(track_id) = u32::try_from(track) else {
            return;
        };
        self.ensure_bands();
        for (position, &hash) in raw.iter().enumerate() {
            let Some(band) = band_of(hash) else {
                continue;
            };
            let band = band as usize;
            if self.counts[band] == BANNED {
                continue;
            }
            if usize::from(self.counts[band]) >= MAX_BAND_POSTING {
                self.counts[band] = BANNED;
                self.heads[band] = 0;
                continue;
            }
            let Ok(position) = u32::try_from(position) else {
                break;
            };
            let Ok(node_index) = u32::try_from(self.nodes.len()) else {
                break;
            };
            let next = self.heads[band];
            self.nodes.push(PostingNode {
                track: track_id,
                position,
                next,
            });
            self.heads[band] = node_index;
            self.counts[band] += 1;
        }
    }

    /// Propose candidate pairs between `track` (not yet indexed) and the
    /// Tracks already in the index. Pairs whose durations fall outside the
    /// window are ignored; pairs with fewer than [`MIN_BAND_VOTES`] votes at
    /// an offset are not candidates.
    #[must_use]
    pub fn propose(&self, track: usize, duration: Duration, raw: &[u32]) -> Vec<CandidatePair> {
        if self.heads.is_empty() {
            return Vec::new();
        }
        // Votes keyed by (other track, offset).
        let mut votes: HashMap<(usize, i64), u32> = HashMap::new();
        for (position, &hash) in raw.iter().enumerate() {
            let Some(band) = band_of(hash) else {
                continue;
            };
            let mut node = self.heads[band as usize];
            if node == 0 {
                continue;
            }
            let Ok(current) = i64::try_from(position) else {
                break;
            };
            while node != 0 {
                let posting = self.nodes[node as usize];
                node = posting.next;
                let other = posting.track as usize;
                if other == track {
                    continue;
                }
                let Some(&other_duration) = self.durations.get(&other) else {
                    continue;
                };
                if duration.abs_diff(other_duration) > self.duration_window {
                    continue;
                }
                // Equal bands at the indexed Track's posting and the current
                // Track's position align when a[i] matches b[i + d] in the
                // proposed pair's (a, b) = (lower id, higher id) order.
                // Insertion order can be reversed, so reorder the offset the
                // same way as the endpoints: d = p_b - p_a.
                let delta = current - i64::from(posting.position);
                let offset = if other < track { delta } else { -delta };
                *votes.entry((other, offset)).or_insert(0) += 1;
            }
        }

        // Fold jittered offsets: an offset d collects votes from d-jitter..=d+jitter.
        let mut by_track: HashMap<usize, Vec<(i64, u32)>> = HashMap::new();
        for (&(other, offset), &count) in &votes {
            by_track.entry(other).or_default().push((offset, count));
        }

        let mut candidates = Vec::new();
        for (other, mut offset_votes) in by_track {
            offset_votes.sort_unstable_by_key(|&(offset, _)| offset);
            let mut qualifying: Vec<(i64, u32)> = Vec::new();
            for &(offset, _) in &offset_votes {
                let total: u32 = offset_votes
                    .iter()
                    .filter(|&&(o, _)| (o - offset).abs() <= OFFSET_VOTE_JITTER)
                    .map(|&(_, c)| c)
                    .sum();
                if total >= MIN_BAND_VOTES {
                    qualifying.push((offset, total));
                }
            }
            if qualifying.is_empty() {
                continue;
            }
            // Keep local maxima only: drop an offset whose jitter window is
            // contained in a higher-voted neighbour's.
            let mut offsets: Vec<i64> = Vec::new();
            let mut best_votes = 0u32;
            for &(offset, total) in &qualifying {
                let dominated = qualifying.iter().any(|&(o, t)| {
                    o != offset
                        && t >= total
                        && (o - offset).abs() <= OFFSET_VOTE_JITTER
                        && (t > total || o < offset)
                });
                if dominated {
                    continue;
                }
                offsets.push(offset);
                best_votes = best_votes.max(total);
            }
            if offsets.is_empty() {
                continue;
            }
            let (a, b) = if other < track {
                (other, track)
            } else {
                (track, other)
            };
            offsets.sort_unstable();
            candidates.push(CandidatePair {
                a,
                b,
                votes: best_votes,
                offsets,
            });
        }
        candidates.sort_unstable_by_key(|pair| (pair.a, pair.b));
        candidates
    }
}

/// Run blocking over a set of Tracks: build the transient index and return
/// every candidate pair (`a < b`), sorted by `(a, b)`.
#[must_use]
pub fn block_tracks(tracks: &[BlockingTrack<'_>]) -> Vec<CandidatePair> {
    let mut index = BlockingIndex::new();
    let mut candidates = Vec::new();
    for track in tracks {
        candidates.extend(index.propose(track.id, track.duration, track.raw));
        index.insert(track.id, track.duration, track.raw);
    }
    candidates.sort_unstable_by_key(|pair| (pair.a, pair.b));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence(len: usize, seed: u64) -> Vec<u32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u32
            })
            .collect()
    }

    fn track(id: usize, raw: &[u32]) -> BlockingTrack<'_> {
        BlockingTrack {
            id,
            duration: Duration::from_secs(15),
            raw,
        }
    }

    #[test]
    fn identical_sequences_are_proposed_at_offset_zero() {
        let a = sequence(160, 1);
        let candidates = block_tracks(&[track(0, &a), track(1, &a)]);
        assert_eq!(candidates.len(), 1);
        let pair = &candidates[0];
        assert_eq!((pair.a, pair.b), (0, 1));
        assert!(pair.offsets.contains(&0));
        assert!(pair.votes >= MIN_BAND_VOTES);
    }

    #[test]
    fn shifted_copy_is_proposed_at_its_offset() {
        let a = sequence(160, 2);
        let mut b = sequence(12, 3);
        b.extend_from_slice(&a);
        let candidates = block_tracks(&[track(0, &a), track(1, &b)]);
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].offsets.contains(&12));
    }

    #[test]
    fn reversed_track_order_keeps_offsets_in_pair_order() {
        use crate::app::duplicate_detection::matcher::match_at_offsets;

        let a = sequence(160, 2);
        let mut b = sequence(12, 3);
        b.extend_from_slice(&a);
        // Track 0 is the shifted copy `b`; track 1 is `a`. Indexing track 1
        // first makes `propose` reorder the pair from `(1, 0)` to `(0, 1)`.
        let forward = block_tracks(&[track(0, &b), track(1, &a)]);
        let reversed = block_tracks(&[track(1, &a), track(0, &b)]);
        assert_eq!(forward.len(), 1);
        assert_eq!(reversed.len(), 1);
        assert_eq!((forward[0].a, forward[0].b), (0, 1));
        assert_eq!((reversed[0].a, reversed[0].b), (0, 1));
        assert_eq!(
            forward[0].offsets, reversed[0].offsets,
            "pair order, not insertion order, fixes the offset sign"
        );
        assert!(reversed[0].offsets.contains(&-12));
        assert!(
            match_at_offsets(&b, &a, &reversed[0].offsets).is_some_and(|score| score.verified),
            "the matcher verifies at the returned pair-ordered offsets"
        );
    }

    #[test]
    fn unrelated_sequences_are_not_candidates() {
        let a = sequence(160, 4);
        let b = sequence(160, 5);
        assert!(block_tracks(&[track(0, &a), track(1, &b)]).is_empty());
    }

    #[test]
    fn noisy_master_is_still_proposed() {
        // Flip one or two bits in a third of the sampled positions: the
        // band index still votes for the right offset.
        let a = sequence(160, 6);
        let b: Vec<u32> = a
            .iter()
            .enumerate()
            .map(|(i, &h)| match i % 3 {
                0 => h ^ 1,
                1 => h ^ 3,
                _ => h,
            })
            .collect();
        let candidates = block_tracks(&[track(0, &a), track(1, &b)]);
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].offsets.contains(&0));
    }

    #[test]
    fn heavily_noisy_copy_is_not_proposed() {
        let a = sequence(160, 7);
        // Fifteen bit flips per hash: a different performance, not a master.
        let b: Vec<u32> = a.iter().map(|&h| h ^ 0x7FFF).collect();
        assert!(block_tracks(&[track(0, &a), track(1, &b)]).is_empty());
    }

    #[test]
    fn duration_window_excludes_pairs_outside_it() {
        let a = sequence(160, 8);
        let mut index = BlockingIndex::new();
        index.insert(0, Duration::from_secs(15), &a);
        let too_different = index.propose(1, Duration::from_secs(10), &a);
        assert!(
            too_different.is_empty(),
            "a 5 s duration delta exceeds the 3 s window"
        );
        let within_window = index.propose(1, Duration::from_secs(13), &a);
        assert_eq!(within_window.len(), 1);
    }

    #[test]
    fn a_common_band_does_not_fan_out() {
        // Every Track repeats the same sampled band at every position, plus
        // unique content that should not match anything.
        let sampled = (0..u32::MAX)
            .find(|&h| band_of(h).is_some())
            .expect("some hash is sampled");
        let shared = vec![sampled; 160];
        let tracks: Vec<(usize, Vec<u32>)> = (0..80)
            .map(|i| {
                let mut raw = shared.clone();
                raw.extend(sequence(40, 1000 + i as u64));
                (i, raw)
            })
            .collect();
        let refs: Vec<BlockingTrack<'_>> = tracks.iter().map(|(id, raw)| track(*id, raw)).collect();
        let candidates = block_tracks(&refs);
        // The shared band is banned once its bucket fills, so only the early
        // Tracks can pair on it, never all 3,160 pairs.
        assert!(
            candidates.len() < 500,
            "common band must not fan out to all pairs, got {}",
            candidates.len()
        );
        assert!(candidates.len() < 80 * 79 / 2);
    }

    #[test]
    fn many_unrelated_tracks_stay_far_below_all_pairs() {
        let sequences: Vec<Vec<u32>> = (0..64).map(|i| sequence(160, 100 + i)).collect();
        let tracks: Vec<BlockingTrack<'_>> = sequences
            .iter()
            .enumerate()
            .map(|(i, raw)| track(i, raw))
            .collect();
        let candidates = block_tracks(&tracks);
        let all_pairs = tracks.len() * (tracks.len() - 1) / 2;
        assert!(
            candidates.len() * 100 < all_pairs,
            "blocking must not approach all pairs: {} candidates of {all_pairs}",
            candidates.len()
        );
    }

    #[test]
    fn a_single_shared_sample_below_vote_threshold_is_not_a_candidate() {
        let a = sequence(160, 9);
        let mut b = sequence(160, 10);
        // One sampled position shared exactly: only one vote.
        let sampled = (0..160)
            .find(|&i| band_of(a[i]).is_some())
            .expect("a sampled position exists");
        b[sampled] = a[sampled];
        assert!(block_tracks(&[track(0, &a), track(1, &b)]).is_empty());
    }
}
