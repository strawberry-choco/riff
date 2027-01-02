//! The Flagged Tracks Session Projection (ADR 0002): the review list of
//! analyzed Tracks that carry a finding or a failed analysis, ranked by
//! album consistency and keyed on both the Fidelity generation and the
//! Library generation.
//!
//! ## Why a full-list cache, not a windowed one
//!
//! The flagged listing is paged like every other list, but its order is not
//! the store's `path ASC`: album-consistent Tracks come ahead of isolated
//! flags globally, and that ranking is computed over the whole flagged set
//! before slicing — never inside a fetched window. So the projection holds
//! the one ranked snapshot of the full list and serves any row index from it
//! directly; the window size and FIFO bound of the other listings do not
//! apply because there is nothing to evict: exactly one snapshot is held and
//! replaced on reload.
//!
//! The generation arrangement follows the
//! [`DuplicateProjection`](crate::app::projection::DuplicateProjection)
//! pattern:
//!
//! * the snapshot cache is stamped on the **Fidelity** generation — a
//!   committed Passport batch moves it, so every row and the flagged count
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

use std::sync::Arc;

use crate::app::fidelity_ranking::order_flagged_tracks;
use crate::app::store::{GenerationCache, StoreError, StoreGeneration};
use riff_persistence::fidelity::FlaggedTrack;

/// The per-epoch query signature of the flagged review listing: the Library
/// generation's epoch alone.
///
/// The key exists to carry the cross-generation epoch — nothing else. The
/// projection's snapshot cache is stamped on the Fidelity generation, so the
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

/// The cached payload of the flagged review listing at one pair of
/// generations: the ranked full list and its total.
///
/// The rows are held as shared handles (`Arc<[Arc<FlaggedTrack>]>`) so a
/// render site holding one row pays a refcount bump rather than a deep copy,
/// and the whole snapshot is replaced on reload — exactly one snapshot is
/// ever held.
#[derive(Clone, Default)]
struct FlaggedSnapshot {
    /// The ranked full list in listing order: album-consistent Tracks first,
    /// isolated flags behind, path order inside each group.
    rows: Option<Arc<[Arc<FlaggedTrack>]>>,
    /// The listing's total as of the last successful count read at this pair
    /// of generations. A row read never fills it: the count is its own read.
    total: Option<usize>,
}

/// The flagged review list (ADR 0002): a full-list cached projection over
/// [`FlaggedProjectionKey`], stamped on the Fidelity generation.
///
/// Unlike the bounded-window listings, this one holds the whole ranked list:
/// the album-consistency ranking needs the entire flagged set, so the first
/// row read loads every flagged row once, ranks it, and serves every later
/// index from that snapshot. The listing total is its own read, cached beside
/// the rows at the same pair of generations, exactly like the other listings.
pub struct FlaggedListProjection {
    /// Generation-keyed slot holding the fresh [`FlaggedSnapshot`] at one
    /// pair of generations; keyed on the Library epoch so a Library change
    /// drops the snapshot even at an unchanged Fidelity generation.
    cache: GenerationCache<FlaggedProjectionKey, FlaggedSnapshot>,
    /// The last good ranked rows and total, regardless of generation — the
    /// error fallback a caller takes after a failed fetch, so the listing
    /// keeps showing its last good rows rather than blanking. It is updated
    /// only when a fresh snapshot commits, never wiped by a generation move
    /// or a count-only reload.
    last_good: FlaggedSnapshot,
}

impl FlaggedListProjection {
    /// Start the flagged projection observing `fidelity_generation`, with
    /// the Library epoch carried per read through
    /// [`FlaggedProjectionKey::at`].
    ///
    /// The cache starts empty, so the initial key cannot serve a stale
    /// answer regardless of the epoch it names.
    #[must_use]
    pub fn observing(fidelity_generation: StoreGeneration) -> Self {
        Self {
            cache: GenerationCache::new(fidelity_generation),
            last_good: FlaggedSnapshot::default(),
        }
    }

    /// Row `index` of the ranked flagged listing, loaded and ranked if the
    /// snapshot in hand is stale for `key`.
    ///
    /// On a miss, `read_rows` is asked once for the whole flagged list (the
    /// store's path-ordered `flagged_rows` read), the pure album-consistency
    /// ranking orders it, and the snapshot is committed at the observed
    /// Fidelity epoch and `key`. A later index within the same snapshot costs
    /// no store read.
    ///
    /// `Ok(None)` means the ranked listing has no row at that index — a
    /// caller asking past its end.
    ///
    /// # Errors
    /// Propagates a failed fetch without stamping the cache: the previous
    /// snapshot survives for [`Self::cached_row`] and the next read retries.
    pub fn row(
        &mut self,
        key: FlaggedProjectionKey,
        index: usize,
        read_rows: &mut dyn FnMut() -> Result<Vec<FlaggedTrack>, StoreError>,
    ) -> Result<Option<Arc<FlaggedTrack>>, StoreError> {
        let epoch = self.cache.observe();
        let fresh_rows_held = self.cache.holds(epoch, &key)
            && self
                .cache
                .peek()
                .is_some_and(|snapshot| snapshot.rows.is_some());
        if !fresh_rows_held {
            let ranked = order_flagged_tracks(read_rows()?);
            let rows: Arc<[Arc<FlaggedTrack>]> =
                ranked.into_iter().map(Arc::new).collect::<Vec<_>>().into();
            // A count-only entry at this same epoch/key may already hold the
            // listing total; keep it rather than dropping it on the row load.
            // A total from an older epoch/key is stale and never carried.
            let total = if self.cache.holds(epoch, &key) {
                self.cache.peek().and_then(|snapshot| snapshot.total)
            } else {
                None
            };
            self.cache.store(
                epoch,
                key.clone(),
                FlaggedSnapshot {
                    rows: Some(rows.clone()),
                    total,
                },
            );
            self.last_good = FlaggedSnapshot {
                rows: Some(rows),
                total,
            };
        }
        Ok(self
            .cache
            .peek()
            .and_then(|snapshot| snapshot.rows.as_ref())
            .and_then(|rows| rows.get(index))
            .cloned())
    }

    /// Row `index` of the ranked listing in hand, from the last good
    /// snapshot, regardless of generation — the error fallback a caller takes
    /// after [`Self::row`] failed, so a listing keeps showing its last good
    /// rows rather than blanking. `None` when no snapshot covers it.
    #[must_use]
    pub fn cached_row(&self, index: usize) -> Option<Arc<FlaggedTrack>> {
        self.last_good.rows.as_ref()?.get(index).cloned()
    }

    /// How many rows the flagged listing has, as its own read.
    ///
    /// Cached at the same pair of generations as the rows, so a frame that
    /// reads the total and then walks rows pays for one count read per pair.
    /// `read_count` is the listing's own store read for the total alone: a
    /// caller that never asked for a row never pays for one.
    ///
    /// # Errors
    /// Propagates a failed count read without stamping the cache: the
    /// previous total survives for [`Self::cached_count`] and the next read
    /// retries.
    pub fn count(
        &mut self,
        key: FlaggedProjectionKey,
        read_count: &mut dyn FnMut() -> Result<usize, StoreError>,
    ) -> Result<usize, StoreError> {
        let epoch = self.cache.observe();
        if self.cache.holds(epoch, &key)
            && let Some(total) = self.cache.peek().and_then(|snapshot| snapshot.total)
        {
            return Ok(total);
        }
        let total = read_count()?;
        // The fresh entry records the total; the last good rows are untouched
        // (a count-only reload never wipes the error fallback's snapshot).
        let slot = self.cache.slot(epoch, &key);
        slot.total = Some(total);
        self.last_good.total = Some(total);
        Ok(total)
    }

    /// The last good total of the listing in hand, regardless of generation —
    /// the error fallback a caller takes after [`Self::count`] failed. `None`
    /// when the listing never loaded a total.
    #[must_use]
    pub fn cached_count(&self) -> Option<usize> {
        self.last_good.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::store::StoreError;
    use crate::domain::{Track, TrackId};
    use riff_persistence::fidelity::FidelityStatus;
    use riff_persistence::track::TrackMetadata;
    use std::path::PathBuf;
    use std::time::Duration;

    /// One flagged row with a title and no Album identity, so it is isolated
    /// by default: `f:\{n:03}.flac`.
    fn isolated_row(n: usize) -> FlaggedTrack {
        let path = format!("f:\\{n:03}.flac");
        let metadata = TrackMetadata {
            title: Some(format!("Track {n}")),
            ..TrackMetadata::default()
        };
        FlaggedTrack {
            track: Track::fresh_scan(
                TrackId(path.clone()),
                PathBuf::from(path),
                metadata,
                Some(Duration::from_secs(15)),
                None,
                None,
                None,
            ),
            status: FidelityStatus::Ready,
            error: None,
            finding_mask: 1,
            cutoff_hz: None,
        }
    }

    /// One flagged row with Album metadata and a transcode cutoff, so a pair
    /// of them in one Album is album-consistent.
    fn album_row(n: usize, artist: &str, album: &str, cutoff_hz: f64) -> FlaggedTrack {
        let path = format!("f:\\{n:03}.flac");
        let metadata = TrackMetadata {
            title: Some(format!("Track {n}")),
            album_artist: Some(artist.to_string()),
            album: Some(album.to_string()),
            ..TrackMetadata::default()
        };
        FlaggedTrack {
            track: Track::fresh_scan(
                TrackId(path.clone()),
                PathBuf::from(path),
                metadata,
                Some(Duration::from_secs(15)),
                None,
                None,
                None,
            ),
            status: FidelityStatus::Ready,
            error: None,
            finding_mask: 1 << 3,
            cutoff_hz: Some(cutoff_hz),
        }
    }

    /// `rows` deterministic isolated flagged entries, path-ordered like the
    /// store's `path ASC` read: `f:\000.flac` … `f:\{rows-1}.flac`.
    fn tracks(rows: usize) -> Vec<FlaggedTrack> {
        (0..rows).map(isolated_row).collect()
    }

    /// A fake flagged row source: the full path-ordered list, a count answer
    /// independent of the row count, load counters, and a failure knob.
    struct Fixture {
        projection: FlaggedListProjection,
        fidelity_generation: StoreGeneration,
        library_generation: StoreGeneration,
        rows: Vec<FlaggedTrack>,
        total: usize,
        row_loads: usize,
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
                row_loads: 0,
                count_loads: 0,
                fail: false,
            }
        }

        /// The Library-epoch key the next read carries, derived per read
        /// exactly as the seam does.
        fn key(&self) -> FlaggedProjectionKey {
            FlaggedProjectionKey::at(&self.library_generation)
        }

        /// Row `index` through the projection, against the fake row source,
        /// accumulating the fetch counter.
        fn row(&mut self, index: usize) -> Result<Option<Arc<FlaggedTrack>>, StoreError> {
            let key = self.key();
            let rows = self.rows.clone();
            let fail = self.fail;
            let mut loads = 0usize;
            let mut read_rows = || {
                loads += 1;
                if fail {
                    return Err(StoreError::InvalidOperation(
                        "flagged rows boom".to_string(),
                    ));
                }
                Ok(rows.clone())
            };
            let result = self.projection.row(key, index, &mut read_rows);
            self.row_loads += loads;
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
    fn the_first_row_read_loads_the_whole_list_once() {
        let mut f = Fixture::new(120, 120);

        let first = f.row(0).expect("rows load").expect("row 0 exists");
        assert_eq!(first.track.id.0, "f:\\000.flac");
        assert_eq!(f.row_loads, 1, "the first read fetches the whole list once");

        // Every later index inside the snapshot costs no store read.
        for index in 1..120 {
            let row = f.row(index).expect("snapshot serves").expect("row exists");
            assert_eq!(row.track.id.0, format!("f:\\{index:03}.flac"));
        }
        assert_eq!(f.row_loads, 1, "the snapshot serves every index for free");
        assert!(f.row(120).expect("past the end").is_none());
    }

    #[test]
    fn the_count_is_its_own_read_never_the_rows_length() {
        // One FULL list of rows (50) against a listing whose own count is 7:
        // if the count were inferred from the rows' length it would say 50.
        let mut f = Fixture::new(50, 7);

        assert_eq!(
            f.count().expect("count loads"),
            7,
            "the count is the count closure's answer"
        );
        assert_eq!(f.count_loads, 1);
        assert_eq!(f.cached_count(), Some(7));
        assert_eq!(
            f.row_loads, 0,
            "a caller that never asked for a row never pays for one"
        );

        // The row read never feeds the count: two reads, never one bundled
        // answer.
        let _ = f.row(0).expect("rows load").expect("row 0 exists");
        assert_eq!(f.row_loads, 1);
        assert_eq!(f.count_loads, 1, "the row read does not touch the count");
        assert_eq!(f.cached_count(), Some(7));
    }

    #[test]
    fn a_fidelity_bump_reloads_the_count_and_rows() {
        let mut f = Fixture::new(120, 120);

        let _ = f.row(0).expect("rows load");
        let _ = f.count().expect("count loads");
        assert_eq!(f.row_loads, 1);
        assert_eq!(f.count_loads, 1);

        f.commit_fidelity();

        let _ = f.row(0).expect("rows load");
        assert_eq!(f.row_loads, 2, "a fidelity commit reloads the list");
        let _ = f.count().expect("count loads");
        assert_eq!(f.count_loads, 2, "a fidelity commit reloads the count");
    }

    #[test]
    fn a_library_epoch_change_retargets_the_listing() {
        let mut f = Fixture::new(120, 120);

        let _ = f.row(0).expect("rows load");
        let _ = f.count().expect("count loads");
        assert_eq!(f.row_loads, 1);
        assert_eq!(f.count_loads, 1);

        f.commit_library();

        let _ = f.row(0).expect("rows load");
        assert_eq!(f.row_loads, 2, "a Library change reloads the list");
        let _ = f.count().expect("count loads");
        assert_eq!(f.count_loads, 2, "a Library change reloads the count");
    }

    #[test]
    fn a_failed_fetch_keeps_the_previous_rows_and_count() {
        let mut f = Fixture::new(120, 120);

        let cached = f.row(0).expect("first load").expect("row 0 exists");
        let _ = f.count().expect("first count");

        f.commit_fidelity();
        f.fail = true;

        assert!(f.row(0).is_err(), "the failed fetch propagates");
        assert_eq!(
            f.cached_row(0).expect("previous rows survive").track.id,
            cached.track.id,
            "the previous snapshot is kept"
        );
        assert_eq!(f.cached_count(), Some(120), "the previous count is kept");

        assert!(f.count().is_err());
        assert_eq!(
            f.cached_count(),
            Some(120),
            "a failed count keeps the previous one"
        );
        assert_eq!(
            f.cached_row(0)
                .expect("rows survive a failed count")
                .track
                .id,
            cached.track.id,
            "a failed count never drops the last good rows"
        );

        // Fetch-first-swap-later: the failures never advanced the stamp, so
        // the next call retries instead of serving stale rows as fresh.
        f.fail = false;
        let fresh = f.row(0).expect("retry loads").expect("row 0 exists");
        assert_eq!(
            f.row_loads, 3,
            "the failed fetch is retried on the next call"
        );
        assert_eq!(fresh.track.id, cached.track.id);
        let _ = f.count().expect("retry count");
        assert_eq!(f.count_loads, 3);
    }

    #[test]
    fn a_count_reload_keeps_the_last_good_rows() {
        let mut f = Fixture::new(120, 120);

        let cached = f.row(0).expect("first load").expect("row 0 exists");

        // A new pair of generations: the row read fails, the count read
        // succeeds. The count's own reload must not wipe the rows the error
        // fallback still needs.
        f.commit_fidelity();
        f.fail = true;
        assert!(f.row(0).is_err());
        f.fail = false;
        let _ = f.count().expect("count loads");
        assert_eq!(
            f.cached_row(0)
                .expect("rows survive the count reload")
                .track
                .id,
            cached.track.id,
            "a count-only reload carries the last good ranked rows"
        );
    }

    #[test]
    fn album_consistent_tracks_precede_isolated_flags_across_page_boundaries() {
        // Path order would put the isolated flag `f:\000.flac` first and the
        // album pair `f:\100.flac`, `f:\200.flac` later; after ranking the pair
        // must move ahead of it, including at an index past any single window.
        let rows = vec![
            isolated_row(0),
            album_row(100, "Artist", "Album", 16_000.0),
            album_row(200, "Artist", "Album", 16_100.0),
        ];
        let mut f = Fixture {
            projection: FlaggedListProjection::observing(StoreGeneration::new()),
            fidelity_generation: StoreGeneration::new(),
            library_generation: StoreGeneration::new(),
            rows,
            total: 3,
            row_loads: 0,
            count_loads: 0,
            fail: false,
        };

        let paths: Vec<String> = (0..3)
            .map(|index| {
                f.row(index)
                    .expect("rows load")
                    .expect("row exists")
                    .track
                    .id
                    .0
                    .clone()
            })
            .collect();
        assert_eq!(
            paths,
            vec![
                "f:\\100.flac".to_string(),
                "f:\\200.flac".to_string(),
                "f:\\000.flac".to_string(),
            ],
            "the album-consistent pair precedes the isolated flag, which sorts earlier by path"
        );
        assert_eq!(f.row_loads, 1, "one ranking snapshot serves every index");
    }

    #[test]
    fn membership_and_counts_are_unchanged_by_ranking() {
        let rows = vec![
            isolated_row(0),
            album_row(100, "Artist", "Album", 16_000.0),
            album_row(200, "Artist", "Album", 16_100.0),
        ];
        let mut f = Fixture {
            projection: FlaggedListProjection::observing(StoreGeneration::new()),
            fidelity_generation: StoreGeneration::new(),
            library_generation: StoreGeneration::new(),
            rows: rows.clone(),
            total: 3,
            row_loads: 0,
            count_loads: 0,
            fail: false,
        };

        let mut served = Vec::new();
        for index in 0..3 {
            served.push(
                f.row(index)
                    .expect("rows load")
                    .expect("row exists")
                    .track
                    .id
                    .0
                    .clone(),
            );
        }
        assert_eq!(served.len(), rows.len(), "ranking reorders, never drops");
        assert_eq!(f.count().expect("count loads"), 3);
        let mut sorted_served = served.clone();
        sorted_served.sort();
        let mut sorted_rows: Vec<String> = rows.iter().map(|row| row.track.id.0.clone()).collect();
        sorted_rows.sort();
        assert_eq!(
            sorted_served, sorted_rows,
            "the same membership, only reordered"
        );
    }

    #[test]
    fn path_order_holds_within_each_group() {
        let rows = vec![
            isolated_row(0),
            isolated_row(1),
            album_row(100, "Artist", "Album", 16_000.0),
            album_row(200, "Artist", "Album", 16_100.0),
            album_row(50, "Artist", "Album", 16_200.0),
        ];
        let mut f = Fixture {
            projection: FlaggedListProjection::observing(StoreGeneration::new()),
            fidelity_generation: StoreGeneration::new(),
            library_generation: StoreGeneration::new(),
            rows,
            total: 5,
            row_loads: 0,
            count_loads: 0,
            fail: false,
        };

        let paths: Vec<String> = (0..5)
            .map(|index| {
                f.row(index)
                    .expect("rows load")
                    .expect("row exists")
                    .track
                    .id
                    .0
                    .clone()
            })
            .collect();
        assert_eq!(
            paths,
            vec![
                "f:\\100.flac".to_string(),
                "f:\\200.flac".to_string(),
                "f:\\050.flac".to_string(),
                "f:\\000.flac".to_string(),
                "f:\\001.flac".to_string(),
            ],
            "the album group keeps input order, then the isolated group keeps input order"
        );
    }
}
