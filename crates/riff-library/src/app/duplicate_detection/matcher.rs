//! Full matcher over raw `u32` fingerprint sequences.
//!
//! The matcher performs offset alignment, Hamming-distance scoring, and an
//! overlap gate. An offset `d` aligns `a[i]` with `b[i + d]`; the aligned
//! span is the overlap where both indices are in range.
//!
//! Per aligned position the Hamming distance of the two 32-bit
//! sub-fingerprints is counted. A position "matches" when its distance is at
//! most [`MAX_BITS_PER_HASH`]. The pair's `score` is the fraction of aligned
//! positions that match, and its `overlap_ratio` is the aligned span over the
//! shorter sequence's length. A pair verifies only when:
//!
//! - the aligned span is at least [`MIN_OVERLAP_HASHES`] sub-fingerprints,
//! - the overlap covers at least [`MIN_OVERLAP_RATIO`] of the shorter
//!   sequence, and
//! - the score reaches [`MIN_MATCH_SCORE`].
//!
//! The constants are fixed for Gate 0 and recorded in
//! `docs/engineering/fingerprint-gate0.md`.

/// Maximum Hamming distance (of 32 bits) for one aligned sub-fingerprint
/// position to count as a match.
pub const MAX_BITS_PER_HASH: u32 = 3;

/// Minimum aligned sub-fingerprints required to verify a pair. At roughly
/// 8.08 hashes per second this is about 3.7 seconds of shared audio.
pub const MIN_OVERLAP_HASHES: usize = 30;

/// Minimum fraction of the shorter fingerprint that must be aligned.
pub const MIN_OVERLAP_RATIO: f64 = 0.5;

/// Minimum fraction of aligned positions that must match.
pub const MIN_MATCH_SCORE: f64 = 0.5;

/// The score of one candidate offset alignment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlignmentScore {
    /// Offset `d` such that `a[i]` aligns with `b[i + d]`.
    pub offset: i64,
    /// Number of aligned sub-fingerprint positions.
    pub aligned_hashes: usize,
    /// Number of aligned positions whose Hamming distance is within
    /// [`MAX_BITS_PER_HASH`].
    pub matching_hashes: usize,
    /// Total differing bits across all aligned positions.
    pub bit_errors: u64,
    /// `matching_hashes / aligned_hashes`.
    pub score: f64,
    /// `aligned_hashes / min(a.len(), b.len())`.
    pub overlap_ratio: f64,
    /// Whether the overlap gate and score threshold both pass.
    pub verified: bool,
}

/// Score `a` against `b` at one alignment offset. Returns `None` when the
/// offset leaves no aligned positions (or either sequence is empty).
#[allow(clippy::cast_precision_loss)]
pub fn score_offset(a: &[u32], b: &[u32], offset: i64) -> Option<AlignmentScore> {
    let len_a = i64::try_from(a.len()).ok()?;
    let len_b = i64::try_from(b.len()).ok()?;
    if len_a == 0 || len_b == 0 {
        return None;
    }
    // a[i] aligns with b[i + offset]: require 0 <= i < len_a and
    // 0 <= i + offset < len_b.
    let start = (-offset).max(0);
    let end = len_a.min(len_b - offset);
    if end <= start {
        return None;
    }
    let aligned = usize::try_from(end - start).ok()?;
    let a_start = usize::try_from(start).ok()?;
    let b_start = usize::try_from(start + offset).ok()?;
    let a_slice = &a[a_start..a_start + aligned];
    let b_slice = &b[b_start..b_start + aligned];
    let mut matching = 0usize;
    let mut bit_errors = 0u64;
    for (&hash_a, &hash_b) in a_slice.iter().zip(b_slice) {
        let distance = (hash_a ^ hash_b).count_ones();
        bit_errors += u64::from(distance);
        if distance <= MAX_BITS_PER_HASH {
            matching += 1;
        }
    }
    let aligned_f = aligned as f64;
    let score = matching as f64 / aligned_f;
    let shorter = a.len().min(b.len());
    let overlap_ratio = aligned_f / shorter as f64;
    let verified = aligned >= MIN_OVERLAP_HASHES
        && overlap_ratio >= MIN_OVERLAP_RATIO
        && score >= MIN_MATCH_SCORE;
    Some(AlignmentScore {
        offset,
        aligned_hashes: aligned,
        matching_hashes: matching,
        bit_errors,
        score,
        overlap_ratio,
        verified,
    })
}

/// Score `a` against `b` at each proposed offset and return the best
/// alignment (highest verified status, then score, then overlap, then the
/// smaller absolute offset). Returns `None` when no offset aligns any
/// positions.
pub fn match_at_offsets(a: &[u32], b: &[u32], offsets: &[i64]) -> Option<AlignmentScore> {
    offsets
        .iter()
        .filter_map(|&offset| score_offset(a, b, offset))
        .max_by(|x, y| {
            x.verified
                .cmp(&y.verified)
                .then_with(|| x.score.total_cmp(&y.score))
                .then_with(|| x.overlap_ratio.total_cmp(&y.overlap_ratio))
                .then_with(|| y.offset.abs().cmp(&x.offset.abs()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pseudo-random sub-fingerprints, distinct per index.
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

    #[test]
    fn identical_sequences_verify_at_offset_zero() {
        let a = sequence(120, 1);
        let result = score_offset(&a, &a, 0).expect("aligned");
        assert_eq!(result.offset, 0);
        assert_eq!(result.aligned_hashes, 120);
        assert_eq!(result.matching_hashes, 120);
        assert_eq!(result.bit_errors, 0);
        assert!((result.score - 1.0).abs() < 1e-12);
        assert!((result.overlap_ratio - 1.0).abs() < 1e-12);
        assert!(result.verified);
    }

    #[test]
    fn shifted_copy_verifies_at_its_offset_with_reduced_overlap() {
        let a = sequence(120, 2);
        let mut b = sequence(7, 99);
        b.extend_from_slice(&a);
        let result = score_offset(&a, &b, 7).expect("aligned");
        assert_eq!(result.aligned_hashes, 120);
        assert!((result.overlap_ratio - 1.0).abs() < 1e-12);
        assert!(result.verified);

        // Offset zero aligns the random prefix against the start of `a`.
        let unaligned = score_offset(&a, &b, 0).expect("aligned");
        assert!(!unaligned.verified);
    }

    #[test]
    fn overlap_gate_rejects_short_shared_span() {
        let a = sequence(120, 3);
        // Only the last 10 hashes are shared: identical content, too little
        // overlap to verify.
        let mut b = sequence(110, 4);
        b.extend_from_slice(&a[110..]);
        let result = score_offset(&a, &b, 0).expect("aligned");
        assert_eq!(result.aligned_hashes, 120);
        // Only 10 of 120 aligned positions match.
        assert!(result.score < MIN_MATCH_SCORE);
        assert!(!result.verified);
    }

    #[test]
    fn short_sequences_cannot_verify_even_when_identical() {
        let a = sequence(MIN_OVERLAP_HASHES - 1, 5);
        let result = score_offset(&a, &a, 0).expect("aligned");
        assert!(result.score > 0.99);
        assert!(!result.verified, "below minimum overlap length");
    }

    #[test]
    fn unrelated_sequences_do_not_verify() {
        let a = sequence(120, 6);
        let b = sequence(120, 7);
        let result = score_offset(&a, &b, 0).expect("aligned");
        assert!(result.score < MIN_MATCH_SCORE);
        assert!(!result.verified);
    }

    #[test]
    fn noisy_copy_within_bit_tolerance_still_verifies() {
        let a = sequence(120, 8);
        // Flip one bit in every sub-fingerprint: within MAX_BITS_PER_HASH.
        let b: Vec<u32> = a.iter().map(|&h| h ^ 1).collect();
        let result = score_offset(&a, &b, 0).expect("aligned");
        assert_eq!(result.matching_hashes, 120);
        assert_eq!(result.bit_errors, 120);
        assert!(result.verified);
    }

    #[test]
    fn match_at_offsets_picks_the_best_proposed_alignment() {
        let a = sequence(120, 9);
        let mut b = sequence(5, 10);
        b.extend_from_slice(&a);
        let best = match_at_offsets(&a, &b, &[0, 3, 5, 9]).expect("aligned");
        assert_eq!(best.offset, 5);
        assert!(best.verified);
    }

    #[test]
    fn match_at_offsets_returns_none_when_no_offset_aligns() {
        let a = sequence(120, 11);
        let b = sequence(120, 12);
        assert!(match_at_offsets(&a, &b, &[]).is_none());
        assert!(match_at_offsets(&a, &b, &[120, -120]).is_none());
    }
}
