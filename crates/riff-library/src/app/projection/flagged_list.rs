//! The Flagged Tracks Session Projection (ADR 0002): the bounded review
//! list of analyzed Tracks that carry a finding or a failed analysis,
//! keyed on both the Fidelity generation and the Library generation.
//!
//! ## Why a sibling of the generic windowed projection, and which
//! two-generation arrangement it uses
//!
//! The flagged listing is a paged list like every other one, so it reuses
//! the shared bounded-window rules — the window size, the FIFO eviction
//! bound, fetch-first-swap-later, a count that is its own read — by *being
//! one*: a [`WindowedListProjection`] over [`FlaggedProjectionKey`], not a
//! second window implementation. The spec's carve-out for a sibling exists
//! because the generic's key type is a query signature and cannot carry two
//! generations; this sibling follows the
//! [`DuplicateProjection`](crate::app::projection::DuplicateProjection)
//! arrangement instead:
//!
//! * the window cache is stamped on the **Fidelity** generation — a
//!   committed Passport batch moves it, so every page and the flagged count
//!   reload; and
//! * the **Library** generation's epoch rides in the key — a Library
//!   mutation (a Track removal, Clear Library) moves it, so the same reload
//!   happens without a fidelity commit having landed.
//!
//! Either counter moving therefore drops the cached answer, and the mirror
//! arrangement (cache stamped on the Library generation, fidelity epoch in
//! the key) would behave identically; this one is chosen because every
//! answer this projection holds is a Fidelity answer first — rows and count
//! alike are current-version reads of the flagged predicate — so the
//! fidelity stamp is the freshness spine and the Library epoch is the
//! retarget. The Library counter itself is never a constructor argument:
//! the key is derived per read through [`FlaggedProjectionKey::at`], so the
//! epoch a read carries is the one current when the read happens.

use crate::app::projection::windowed_list::WindowedListProjection;
use crate::app::store::StoreGeneration;
use riff_persistence::fidelity::FlaggedTrack;

/// The per-epoch query signature of the flagged review listing: the Library
/// generation's epoch alone.
///
/// The key exists to carry the cross-generation epoch — nothing else. The
/// projection's window cache is stamped on the Fidelity generation, so the
/// Library generation must ride *somewhere*; the key is that somewhere. And
/// there is exactly one flagged listing — the store fixes its `path ASC`
/// order, and it has no sort variants and no query text — so unlike the
/// browse or search keys it has no other member. Built per read through
/// [`Self::at`], so the epoch value never crosses the seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlaggedProjectionKey {
    /// The Library generation epoch the cached rows and count were loaded
    /// under.
    library_epoch: u64,
}

impl FlaggedProjectionKey {
    /// The key at the Library generation `library_generation` currently
    /// reports. Read per call, so a Library change retargets the projection
    /// exactly like a fidelity commit reloads it.
    #[must_use]
    pub fn at(library_generation: &StoreGeneration) -> Self {
        Self {
            library_epoch: library_generation.current(),
        }
    }
}

/// The flagged review list (ADR 0002): the bounded-window projection over
/// [`FlaggedProjectionKey`], stamped on the Fidelity generation.
///
/// The whole paged-listing protocol — window alignment, the refetch
/// decision, the FIFO bound, fetch-first-swap-later, the count as its own
/// read — is the generic's, inherited, never restated.
pub type FlaggedListProjection = WindowedListProjection<FlaggedProjectionKey, FlaggedTrack>;

impl FlaggedListProjection {
    /// Start the flagged projection observing `fidelity_generation`, with
    /// the Library epoch carried per read through
    /// [`FlaggedProjectionKey::at`].
    ///
    /// Named apart from the generic [`WindowedListProjection::new`], whose
    /// two-argument shape takes a key this projection derives per read. The
    /// cache starts empty, so the initial key cannot serve a stale answer
    /// regardless of the epoch it names.
    #[must_use]
    pub fn observing(fidelity_generation: StoreGeneration) -> Self {
        WindowedListProjection::new(
            fidelity_generation,
            FlaggedProjectionKey { library_epoch: 0 },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::projection::windowed_list::{MAX_CACHED_WINDOWS, WINDOW_SIZE};
    use crate::app::store::StoreError;
    use crate::domain::{Track, TrackId};
    use riff_persistence::fidelity::FidelityStatus;
    use riff_persistence::track::TrackMetadata;
    use std::sync::Arc;
    use std::time::Duration;

    /// `rows` deterministic flagged entries, path-ordered like the store's
    /// `path ASC` page read: `f:\000.flac` … `f:\{rows-1}.flac`.
    fn tracks(rows: usize) -> Vec<FlaggedTrack> {
        (0..rows)
            .map(|n| {
                let path = format!("f:\\{n:03}.flac");
                let metadata = TrackMetadata {
                    title: Some(format!("Track {n}")),
                    ..TrackMetadata::default()
                };
                FlaggedTrack {
                    track: Track::fresh_scan(
                        TrackId(path.clone()),
                        std::path::PathBuf::from(path),
                        metadata,
                        Some(Duration::from_secs(15)),
                        None,
                        None,
                        None,
                    ),
                    status: FidelityStatus::Ready,
                    error: None,
                    finding_mask: 1,
                }
            })
            .collect()
    }

    /// A fake flagged page source: `rows` window slices in path order, a
    /// count answer independent of the window length, load counters, and a
    /// failure knob.
    struct Fixture {
        projection: FlaggedListProjection,
        fidelity_generation: StoreGeneration,
        library_generation: StoreGeneration,
        rows: Vec<FlaggedTrack>,
        total: usize,
        window_loads: usize,
        count_loads: usize,
        fail: bool,
    }

    impl Fixture {
        fn new(rows: usize, total: usize) -> Self {
            let fidelity_generation = StoreGeneration::new();
            let library_generation = StoreGeneration::new();
            Self {
                projection: FlaggedListProjection::observing(fidelity_generation.clone()),
                fidelity_generation,
                library_generation,
                rows: tracks(rows),
                total,
                window_loads: 0,
                count_loads: 0,
                fail: false,
            }
        }

        /// The Library-epoch key the next read carries, derived per read
        /// exactly as the seam does.
        fn key(&self) -> FlaggedProjectionKey {
            FlaggedProjectionKey::at(&self.library_generation)
        }

        /// Row `index` through the projection, against the fake page
        /// source, accumulating the fetch counter.
        fn row(&mut self, index: usize) -> Result<Option<Arc<FlaggedTrack>>, StoreError> {
            let key = self.key();
            let rows = self.rows.clone();
            let fail = self.fail;
            let mut loads = 0usize;
            let mut window = |offset: usize, limit: usize| {
                loads += 1;
                if fail {
                    return Err(StoreError::InvalidOperation(
                        "flagged page boom".to_string(),
                    ));
                }
                let start = offset.min(rows.len());
                let end = start.saturating_add(limit).min(rows.len());
                Ok(rows[start..end].to_vec())
            };
            let result = self.projection.row(key, index, &mut window);
            self.window_loads += loads;
            result
        }

        /// The listing total through the projection, against the fake count
        /// source, accumulating the fetch counter.
        fn count(&mut self) -> Result<usize, StoreError> {
            let key = self.key();
            let total = self.total;
            let fail = self.fail;
            let mut loads = 0usize;
            let mut read_count = || {
                loads += 1;
                if fail {
                    return Err(StoreError::InvalidOperation(
                        "flagged count boom".to_string(),
                    ));
                }
                Ok(total)
            };
            let result = self.projection.count(key, &mut read_count);
            self.count_loads += loads;
            result
        }

        /// The last good row, read through the projection (the error
        /// fallback path).
        fn cached_row(&self, index: usize) -> Option<Arc<FlaggedTrack>> {
            self.projection.cached_row(index)
        }

        /// The last good total, read through the projection.
        fn cached_count(&self) -> Option<usize> {
            self.projection.cached_count()
        }

        /// A committed Passport batch: bumps the Fidelity generation.
        fn commit_fidelity(&mut self) {
            self.fidelity_generation.bump();
        }

        /// A Library mutation: bumps the Library generation, retargeting
        /// the key.
        fn commit_library(&mut self) {
            self.library_generation.bump();
        }
    }

    #[test]
    fn the_first_window_fetch_loads_at_most_one_window() {
        let mut f = Fixture::new(120, 120);

        let first = f.row(0).expect("window loads").expect("row 0 exists");
        assert_eq!(first.track.id.0, "f:\\000.flac");
        assert_eq!(f.window_loads, 1, "the first read fetches one window");

        // Rows inside the window in hand cost no store read.
        for index in 1..WINDOW_SIZE {
            let row = f.row(index).expect("window loads").expect("row exists");
            assert_eq!(row.track.id.0, format!("f:\\{index:03}.flac"));
        }
        assert_eq!(f.window_loads, 1, "rows inside the window cost no read");

        // Crossing the boundary fetches exactly one more window.
        let _ = f
            .row(WINDOW_SIZE)
            .expect("window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 2, "the next window is one read");
        let _ = f
            .row(WINDOW_SIZE + 1)
            .expect("window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 2, "still the same window");
    }

    #[test]
    fn the_count_is_its_own_read_never_a_windows_length() {
        // One FULL window of rows (50) against a listing whose own count is
        // 7: if the count were inferred from a window's length it would say
        // 50.
        let mut f = Fixture::new(WINDOW_SIZE, 7);

        assert_eq!(
            f.count().expect("count loads"),
            7,
            "the count is the count closure's answer"
        );
        assert_eq!(f.count_loads, 1);
        assert_eq!(f.cached_count(), Some(7));
        assert_eq!(
            f.window_loads, 0,
            "a caller that never asked for a row never pays for one"
        );

        // The row read never feeds the count: two reads, never one bundled
        // answer.
        let _ = f.row(0).expect("window loads").expect("row 0 exists");
        assert_eq!(f.window_loads, 1);
        assert_eq!(f.count_loads, 1, "the row read does not touch the count");
        assert_eq!(f.cached_count(), Some(7));
    }

    #[test]
    fn a_fidelity_bump_reloads_the_count_and_pages() {
        let mut f = Fixture::new(120, 120);

        let _ = f.row(0).expect("window loads");
        let _ = f.count().expect("count loads");
        assert_eq!(f.window_loads, 1);
        assert_eq!(f.count_loads, 1);

        f.commit_fidelity();

        let _ = f.row(0).expect("window loads");
        assert_eq!(f.window_loads, 2, "a fidelity commit reloads the page");
        let _ = f.count().expect("count loads");
        assert_eq!(f.count_loads, 2, "a fidelity commit reloads the count");
    }

    #[test]
    fn a_library_epoch_change_retargets_the_listing() {
        let mut f = Fixture::new(120, 120);

        let _ = f.row(0).expect("window loads");
        let _ = f.count().expect("count loads");
        assert_eq!(f.window_loads, 1);
        assert_eq!(f.count_loads, 1);

        f.commit_library();

        let _ = f.row(0).expect("window loads");
        assert_eq!(f.window_loads, 2, "a Library change reloads the page");
        let _ = f.count().expect("count loads");
        assert_eq!(f.count_loads, 2, "a Library change reloads the count");
    }

    #[test]
    fn a_failed_fetch_keeps_the_previous_window_and_count() {
        let mut f = Fixture::new(120, 120);

        let cached = f.row(0).expect("first load").expect("row 0 exists");
        let _ = f.count().expect("first count");

        f.commit_fidelity();
        f.fail = true;

        assert!(f.row(0).is_err(), "the failed fetch propagates");
        assert_eq!(
            f.cached_row(0).expect("previous window survives").track.id,
            cached.track.id,
            "the previous window is kept"
        );
        assert_eq!(f.cached_count(), Some(120), "the previous count is kept");

        assert!(f.count().is_err());
        assert_eq!(
            f.cached_count(),
            Some(120),
            "a failed count keeps the previous one"
        );

        // Fetch-first-swap-later: the failures never advanced the stamp, so
        // the next call retries instead of serving stale rows as fresh.
        f.fail = false;
        let fresh = f.row(0).expect("retry loads").expect("row 0 exists");
        assert_eq!(
            f.window_loads, 3,
            "the failed fetch is retried on the next call"
        );
        assert_eq!(fresh.track.id, cached.track.id);
        let _ = f.count().expect("retry count");
        assert_eq!(f.count_loads, 3);
    }

    #[test]
    fn windows_evict_fifo_at_the_bound() {
        let rows = WINDOW_SIZE * (MAX_CACHED_WINDOWS + 1) + 1;
        let mut f = Fixture::new(rows, rows);

        for window in 0..MAX_CACHED_WINDOWS {
            let _ = f.row(window * WINDOW_SIZE).expect("window loads");
        }
        assert!(
            f.cached_row(0).is_some(),
            "the first window is still held at the bound"
        );

        // One more window pushes the oldest out.
        let _ = f
            .row(MAX_CACHED_WINDOWS * WINDOW_SIZE)
            .expect("window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, MAX_CACHED_WINDOWS + 1);
        assert!(f.cached_row(0).is_none(), "the oldest window was evicted");
        assert!(f.cached_row(WINDOW_SIZE).is_some(), "newer windows survive");

        // The evicted window refetches on demand.
        let _ = f.row(0).expect("window loads").expect("row exists");
        assert_eq!(
            f.window_loads,
            MAX_CACHED_WINDOWS + 2,
            "the evicted window refetches"
        );
        assert!(f.cached_row(0).is_some());
    }
}
