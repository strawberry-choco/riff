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
    use crate::app::store::{ListingAnchor, ListingWindow, StoreError};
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
    ///
    /// The fake implements the anchor protocol the real flagged listing
    /// moved to: `walk` serves identity-only key pages (ordered paths, never
    /// decoded rows) and `fetch` serves the decoded target window by anchor.
    /// The two counters tell a cold jump's walk from its single window read.
    struct Fixture {
        projection: FlaggedListProjection,
        fidelity_generation: StoreGeneration,
        library_generation: StoreGeneration,
        rows: Vec<FlaggedTrack>,
        total: usize,
        window_loads: usize,
        walk_loads: usize,
        walked_identities: usize,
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
                walk_loads: 0,
                walked_identities: 0,
                count_loads: 0,
                fail: false,
            }
        }

        /// The Library-epoch key the next read carries, derived per read
        /// exactly as the seam does.
        fn key(&self) -> FlaggedProjectionKey {
            FlaggedProjectionKey::at(&self.library_generation)
        }

        /// The tiebreak identity of one flagged row: its path.
        fn anchor_of(row: &FlaggedTrack) -> String {
            row.track.id.0.clone()
        }

        /// The rows of the window named by `window`, capped by `limit`, in
        /// listing order — the fake `fetch`.
        fn window_rows(
            rows: &[FlaggedTrack],
            window: &ListingWindow,
            limit: usize,
        ) -> Vec<FlaggedTrack> {
            let (start, end) = Self::slice(rows, window, limit);
            rows[start..end].to_vec()
        }

        /// The identity-only key page named by `window`, capped by `limit` —
        /// the fake `walk`.
        fn key_page(rows: &[FlaggedTrack], window: &ListingWindow, limit: usize) -> Vec<String> {
            let (start, end) = Self::slice(rows, window, limit);
            rows[start..end].iter().map(Self::anchor_of).collect()
        }

        /// The half-open slice of `rows` a keyset window names: the listing
        /// start, the rows strictly after an anchor, or the rows strictly
        /// before an anchor (returned in listing order, not reversed).
        fn slice(rows: &[FlaggedTrack], window: &ListingWindow, limit: usize) -> (usize, usize) {
            match window {
                ListingWindow::Start => {
                    let end = limit.min(rows.len());
                    (0, end)
                }
                ListingWindow::After(ListingAnchor { id }) => {
                    let start = rows
                        .iter()
                        .position(|row| row.track.id.0.as_str() > id.as_str())
                        .unwrap_or(rows.len());
                    let end = start.saturating_add(limit).min(rows.len());
                    (start, end)
                }
                ListingWindow::Before(ListingAnchor { id }) => {
                    let end = rows
                        .iter()
                        .position(|row| row.track.id.0.as_str() >= id.as_str())
                        .unwrap_or(rows.len());
                    let start = end.saturating_sub(limit);
                    (start, end)
                }
            }
        }

        /// Row `index` through the projection, against the fake anchor page
        /// source, accumulating the fetch and walk counters.
        fn row(&mut self, index: usize) -> Result<Option<Arc<FlaggedTrack>>, StoreError> {
            let key = self.key();
            let rows = self.rows.clone();
            let fail = self.fail;
            let mut window_loads = 0usize;
            let mut walk_loads = 0usize;
            let mut walked = 0usize;
            let mut walk = |window: &ListingWindow, limit: usize| {
                walk_loads += 1;
                if fail {
                    return Err(StoreError::InvalidOperation(
                        "flagged key page boom".to_string(),
                    ));
                }
                let page = Self::key_page(&rows, window, limit);
                walked += page.len();
                Ok(page)
            };
            let mut fetch = |window: &ListingWindow, limit: usize| {
                window_loads += 1;
                if fail {
                    return Err(StoreError::InvalidOperation(
                        "flagged page boom".to_string(),
                    ));
                }
                Ok(Self::window_rows(&rows, window, limit))
            };
            let result = self
                .projection
                .row(key, index, &Self::anchor_of, &mut walk, &mut fetch);
            self.window_loads += window_loads;
            self.walk_loads += walk_loads;
            self.walked_identities += walked;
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

    #[test]
    fn backward_scroll_reads_the_previous_window_before_the_first_held_row() {
        // Three windows plus a tail: rows 0..157.
        let rows = WINDOW_SIZE * 3 + 7;
        let mut f = Fixture::new(rows, rows);

        // Load the first window and the third window, skipping the second:
        // the third window is a cold jump, so its previous window is not
        // held.
        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        let _ = f
            .row(2 * WINDOW_SIZE)
            .expect("third window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 2, "two windows fetched so far");
        assert!(f.walk_loads > 0, "the cold jump walked key pages");

        // Scroll back up one window: it is not held, so the projection reads
        // exactly one window `before` the first held row (the third window's
        // first row) and returns the row at that index.
        let row = f
            .row(2 * WINDOW_SIZE - 1)
            .expect("previous window loads")
            .expect("row exists");
        assert_eq!(
            row.track.id.0,
            format!("f:\\{:03}.flac", 2 * WINDOW_SIZE - 1),
            "the row is the last row of the previous window"
        );
        assert_eq!(
            f.window_loads, 3,
            "one anchored `before` read fetches the previous window"
        );
        assert_eq!(
            f.walk_loads, 1,
            "a backward scroll never walks key pages — only the cold jump did"
        );

        // Rows inside the now-held previous window cost no store read.
        let _ = f
            .row(2 * WINDOW_SIZE - 2)
            .expect("window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 3, "the previous window is held");
    }

    #[test]
    fn a_cold_jump_walks_identity_only_key_pages_then_fetches_one_window() {
        // A listing deep enough that jumping straight to a far window has no
        // adjacent checkpoint.
        let rows = WINDOW_SIZE * 12;
        let mut f = Fixture::new(rows, rows);

        // Load the first window so there is a known checkpoint to walk from.
        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        assert_eq!(f.window_loads, 1);
        assert_eq!(f.walk_loads, 0);

        // Cold jump to the tenth window: the walk must read key pages only,
        // in bounded chunks, then fetch the one target window.
        let target = 10 * WINDOW_SIZE;
        let row = f.row(target).expect("cold jump loads").expect("row exists");
        assert_eq!(row.track.id.0, format!("f:\\{target:03}.flac"));
        assert_eq!(
            f.window_loads, 2,
            "the cold jump fetches exactly one target window"
        );
        assert!(
            f.walk_loads > 1,
            "the walked prefix is read in bounded key-page chunks, not one full decode"
        );
        // The walk starts after the held first window's last row (index
        // WINDOW_SIZE - 1) and walks the rows between that checkpoint and the
        // target window: exactly `target - WINDOW_SIZE` identities, read in
        // bounded key pages of at most WALK_CHUNK.
        let walked_prefix = target - WINDOW_SIZE;
        assert_eq!(
            f.walked_identities, walked_prefix,
            "the walk counts exactly the rows between the checkpoint and the target"
        );
        assert_eq!(
            f.walk_loads,
            walked_prefix.div_ceil(crate::app::projection::windowed_list::WALK_CHUNK),
            "the walk reads bounded key pages, never full-row window decode"
        );
    }

    #[test]
    fn checkpoint_reuse_makes_adjacent_windows_one_anchored_read() {
        let rows = WINDOW_SIZE * 4;
        let mut f = Fixture::new(rows, rows);

        // Walk forward one window at a time: each next window is one anchored
        // read after the previous window's last row, with no key-page walk.
        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        for window in 1..4 {
            let _ = f
                .row(window * WINDOW_SIZE)
                .expect("window loads")
                .expect("row exists");
        }
        assert_eq!(f.window_loads, 4, "four windows, one anchored read each");
        assert_eq!(
            f.walk_loads, 0,
            "adjacent windows reuse checkpoints and never walk"
        );
    }

    #[test]
    fn a_fidelity_bump_drops_checkpoints_so_a_stale_anchor_is_never_used() {
        let rows = WINDOW_SIZE * 4;
        let mut f = Fixture::new(rows, rows);

        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        let _ = f
            .row(WINDOW_SIZE)
            .expect("second window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 2);
        assert_eq!(f.walk_loads, 0);

        // A committed Passport batch moves the fidelity generation: the held
        // windows and their checkpoints are dropped together.
        f.commit_fidelity();

        // The next window is loaded again — it does not reuse a stale anchor.
        let _ = f
            .row(WINDOW_SIZE)
            .expect("window reloads")
            .expect("row exists");
        assert_eq!(
            f.window_loads, 3,
            "the generation bump discarded the cached window and its checkpoint"
        );
    }

    #[test]
    fn a_library_epoch_change_drops_checkpoints_so_a_stale_anchor_is_never_used() {
        let rows = WINDOW_SIZE * 4;
        let mut f = Fixture::new(rows, rows);

        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        let _ = f
            .row(WINDOW_SIZE)
            .expect("second window loads")
            .expect("row exists");
        assert_eq!(f.window_loads, 2);

        f.commit_library();

        let _ = f
            .row(WINDOW_SIZE)
            .expect("window reloads")
            .expect("row exists");
        assert_eq!(
            f.window_loads, 3,
            "the key retarget discarded the cached window and its checkpoint"
        );
    }

    #[test]
    fn past_the_end_after_a_walk_returns_no_row() {
        let rows = WINDOW_SIZE * 3;
        let mut f = Fixture::new(rows, rows);

        let _ = f.row(0).expect("first window loads").expect("row 0 exists");
        assert!(
            f.row(rows + WINDOW_SIZE)
                .expect("past the end answers")
                .is_none(),
            "a jump past the listing end returns no row"
        );
    }
}
