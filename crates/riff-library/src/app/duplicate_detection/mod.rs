//! Duplicate detection matching: raw fingerprint comparison and blocking.
//!
//! This module owns all acoustic-duplicate logic over raw `u32` fingerprint
//! sequences. It never names the fingerprint engine: the adapter in
//! `riff-infra` produces the raw sequence (and the compressed BLOB), and this
//! crate scores and blocks it.

pub mod blocking;
pub mod matcher;
pub mod matching;

pub use blocking::{
    BAND_BITS, BandPosting, BlockingIndex, BlockingTrack, CandidatePair, DURATION_SAFETY_MARGIN,
    DURATION_TOLERANCE, MAX_BAND_POSTING, MIN_BAND_VOTES, OFFSET_VOTE_JITTER, SAMPLE_BITS,
    block_tracks,
};
pub use matcher::{
    AlignmentScore, MAX_BITS_PER_HASH, MIN_MATCH_SCORE, MIN_OVERLAP_HASHES, MIN_OVERLAP_RATIO,
    match_at_offsets, score_offset,
};
pub use matching::{
    MATCH_BATCH_SIZE, MATCH_PAGE_SIZE, MatchReport, match_pending, match_pending_observed,
};
