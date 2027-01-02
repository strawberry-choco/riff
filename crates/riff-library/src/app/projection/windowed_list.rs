//! The ONE bounded-window list projection in the library read seam.
//!
//! Every paged list read — the flat All Tracks list, the query-keyed hit
//! listings, the browse columns, and the flagged review list — shares one
//! generic [`WindowedListProjection`]: a generation-keyed cache slot, the
//! fetch-first-swap-later page algorithm (an error leaves the previous cache
//! untouched), a FIFO window bound, and the window size. A bounded-window
//! fix is applied here once and only here (deepen-three-modules issue 01).
//!
//! This projection is where the whole paged-listing protocol lives, which is
//! why the seam's paged reads are two calls per listing and one line each:
//!
//! * [`Self::row`](WindowedListProjection::row) answers **"give me row *i*"**
//!   against the **anchor protocol**: the window in hand is keyed by its row
//!   index as ever, but a missing window is fetched by a cursor anchor —
//!   `after` the held window's last row when walking forward, `before` its
//!   first row when walking backward — or, for a cold jump with no adjacent
//!   checkpoint, by walking identity-only key pages in bounded chunks from the
//!   nearest known checkpoint and then fetching only the target window by
//!   anchor.
//! * [`Self::count`](WindowedListProjection::count) answers **"how many rows
//!   does this listing have"** as its own read, cached beside the windows at
//!   the same generation.
//!
//! The arithmetic that used to be written once per paged read here and again
//! in every render site — the alignment, the "refetch only when the row
//! leaves the page in hand" decision, the page-start subtraction, the
//! row-index to cursor-anchor translation — is now written here and nowhere
//! else. An off-by-one in it was a rendering bug that only the rendered frame
//! could catch, six weeks later, for no visible reason; it is now a seam test
//! failure (listing-page-read 03).
//!
//! ## The anchor protocol and its checkpoints
//!
//! The Session Views seam stays index-addressed: a surface names row *i*,
//! never an offset or an anchor. This projection owns the translation. It
//! keeps lightweight paging **checkpoints** beside the windows — the boundary
//! rows of the windows it has loaded, keyed by the window's start index — so
//! an adjacent next window is one keyset read after the held window's last
//! row, and an adjacent previous window is one keyset read before its first
//! row. A window with no adjacent checkpoint walks identity-only **key
//! pages** (the store returns ordered tiebreak identities, never decoded
//! rows) in bounded chunks from the nearest known checkpoint — or from the
//! listing start when none exists — keeping only the last cursor and an index
//! count, then fetches just the target window by anchor and caches it.
//! Checkpoints and windows live in the same cache slot, so they are discarded
//! together on generation or query-key invalidation and a stale anchor is
//! never passed to the store.
//!
//! The concrete names the seam uses — [`TrackListProjection`] and
//! [`HitListProjection`] — are thin aliases over the generic, instantiated
//! with their key and row types; their former duplicated module bodies are
//! deleted.

use crate::app::store::{
    GenerationCache, ListingAnchor, ListingWindow, SortDirection, StoreError, StoreGeneration,
    TrackListOrder,
};
use crate::domain::Track;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// The identity-only key-page walk a cold jump runs: up to `limit` ordered
/// tiebreak identities starting at the given window, never decoded rows.
type WalkKeyPages<'a> = dyn FnMut(&ListingWindow, usize) -> Result<Vec<String>, StoreError> + 'a;

/// The anchored target-window fetch: the decoded rows of the window named by
/// the anchor, capped at the window size.
type FetchWindow<'a, T> = dyn FnMut(&ListingWindow, usize) -> Result<Vec<T>, StoreError> + 'a;

/// The one window size the seam's bounded-window projections share (the
/// flat list's home before deepen-three-modules issue 01): every paged read
/// fetches this many rows per window, so browse and hit lists parity with
/// All Tracks by construction.
///
/// `pub(crate)` because the flagged sibling shares it (the ONE house for
/// the window size), with the alignment that uses it staying here: the
/// Session Views seam names row indices, never offsets, so no caller can be
/// off by a window.
pub(crate) const WINDOW_SIZE: usize = 50;

/// Cached-window bound before FIFO eviction kicks in. Generous for one
/// screen of scrolling; keeps memory bounded regardless of library size.
///
/// The ONE house for the window-cache bound: every bounded-window projection
/// in the seam shares these two constants, so all paged reads parity with
/// All Tracks by construction. `pub(crate)` for the flagged sibling.
pub(crate) const MAX_CACHED_WINDOWS: usize = 8;

/// How many tiebreak identities one anchor walk requests per key page. A
/// cold jump walks `depth / WALK_CHUNK` key pages of at most this many
/// strings each — bounded work per read, bounded memory (only the last
/// cursor is kept), never a full-row window decode for the walked prefix.
pub(crate) const WALK_CHUNK: usize = 256;

/// The query signature a track-list projection was created (or retargeted)
/// for. A key change invalidates cached rows even at an unchanged
/// generation — including the order changing, since the order is part of
/// what the store serves (the sort control's `ORDER BY`, not an in-memory
/// reversal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionKey {
    /// The flat all-tracks list, in the given order.
    Flat(TrackListOrder),
    /// Case-insensitive substring search over title/artist/album/album
    /// artist; the first payload is the raw query text, the second the
    /// listing order.
    Search(String, TrackListOrder),
}

/// Which bounded browse listing a projection serves, plus the sort
/// direction that scopes it. Every mutable element of the read — the list
/// identity *and* the A–Z / Z–A direction — is part of the query
/// signature, so retargeting either (switching genre, reversing the sort)
/// drops cached rows even at an unchanged generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BrowseList {
    /// The Artists root list (issue 02).
    Artists,
    /// The Albums root list (issue 03).
    Albums,
    /// The Genres root list (issue 04).
    Genres,
    /// The artists-within-a-genre drill list (issue 05); the payload is the
    /// genre.
    ArtistsInGenre(String),
    /// The albums-within-an-artist-and-genre drill list (issue 05).
    ArtistAlbumsInGenre { artist: String, genre: String },
}

/// The per-list query-signature key of one paged browse read: which listing
/// plus the direction, so retargeting either drops cached rows even at an
/// unchanged generation (paginate-browse-columns issue 01, checkbox 2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrowseProjectionKey {
    /// The browse listing this projection serves.
    pub list: BrowseList,
    /// The A–Z / Z–A direction baked into the query signature: reversing
    /// the sort retargets the projection exactly like switching lists.
    pub direction: SortDirection,
}

/// The flat all-tracks / search track list: the bounded-window projection
/// over one query signature (ADR 0002), keyed by [`ProjectionKey`].
pub type TrackListProjection = WindowedListProjection<ProjectionKey, Track>;

/// The query-keyed hit listings (hit albums, hit artists): the
/// bounded-window projection keyed by the query text, so a keystroke
/// retarget drops stale rows even at an unchanged generation (ADR 0002).
pub type HitListProjection<T> = WindowedListProjection<String, T>;

/// The cached payload of one query signature: the listing's total, the
/// bounded window map, and the checkpoints that map's windows carry.
///
/// The windows hold **shared row handles** (`Arc<[Arc<T>]>`) rather than
/// plain rows: a render site asks for one row and then makes other seam
/// reads while it draws it, so the row it holds cannot borrow the cache.
/// Wrapping each row once per window load — not once per row per frame — is
/// what makes that free of a per-frame deep copy.
struct WindowedListRows<T> {
    /// The listing's total, as of the last successful count read at this
    /// generation. A window read never fills it: the count is its own read,
    /// so no number enters this slot that no read asked for.
    total: Option<usize>,
    /// Window start index → that window's rows and boundary anchors, in
    /// store order.
    windows: HashMap<usize, CachedWindow<T>>,
    eviction_order: VecDeque<usize>,
}

impl<T> Default for WindowedListRows<T> {
    fn default() -> Self {
        Self {
            total: None,
            windows: HashMap::new(),
            eviction_order: VecDeque::new(),
        }
    }
}

/// One loaded window: its rows in store order plus its two boundary
/// checkpoints.
///
/// The checkpoints are the window's first and last row's tiebreak identities
/// — the anchor a keyset read resumes from — held only while the window
/// itself is cached, so invalidation drops both together and a checkpoint can
/// never outlive its generation or query key, and can never be read without
/// its window.
struct CachedWindow<T> {
    /// The window's rows, in store order.
    rows: Arc<[Arc<T>]>,
    /// The anchor of the window's first row (for a backward read), or `None`
    /// when the window is empty.
    first_anchor: Option<String>,
    /// The anchor of the window's last row (for a forward read), or `None`
    /// when the window is empty.
    last_anchor: Option<String>,
}

impl<T> WindowedListRows<T> {
    /// The cached window that starts at `start`, if any.
    fn window(&self, start: usize) -> Option<&CachedWindow<T>> {
        self.windows.get(&start)
    }

    /// The anchor a forward read resumes from for a window that starts at
    /// `start`: the window's last row. `None` when no such window is cached
    /// or it is empty.
    fn forward_anchor(&self, start: usize) -> Option<&str> {
        self.windows.get(&start)?.last_anchor.as_deref()
    }

    /// The anchor a backward read resumes from for a window that starts at
    /// `start`: the window's first row. `None` when no such window is cached
    /// or it is empty.
    fn backward_anchor(&self, start: usize) -> Option<&str> {
        self.windows.get(&start)?.first_anchor.as_deref()
    }

    /// The nearest cached checkpoint row strictly before the target window
    /// starts at `target`: the largest window start below `target`, returning
    /// that window's start index and its last-row anchor. `None` when no
    /// cached window lies before the target.
    fn nearest_forward_checkpoint(&self, target: usize) -> Option<(usize, &str)> {
        self.windows
            .iter()
            .filter_map(|(&start, window)| {
                (start + WINDOW_SIZE <= target)
                    .then_some(window.last_anchor.as_deref())
                    .flatten()
                    .map(|anchor| (start, anchor))
            })
            .max_by_key(|&(start, _)| start)
    }

    /// The nearest cached checkpoint row strictly after the target window
    /// starts at `target`: the smallest window start at or beyond the target,
    /// returning that window's start index and its first-row anchor. `None`
    /// when no cached window lies after the target.
    fn nearest_backward_checkpoint(&self, target: usize) -> Option<(usize, &str)> {
        self.windows
            .iter()
            .filter_map(|(&start, window)| {
                (start >= target)
                    .then_some(window.first_anchor.as_deref())
                    .flatten()
                    .map(|anchor| (start, anchor))
            })
            .min_by_key(|&(start, _)| start)
    }
}

/// Generic bounded window cache for one store list read, keyed by a
/// caller-shaped query signature `K` (e.g. the browse list plus sort
/// direction, or the flat/search query) over rows `T`.
///
/// A surface asks [`Self::row`] for the row it is about to draw and
/// [`Self::count`] for the total it draws above them — two reads, never one
/// bundled answer, so neither has to carry the other's data. The projection
/// retargets its query signature, reads a window when *i* is not already
/// covered by one in hand, and caches windows and the total together at one
/// generation. A key change drops cached rows even at an unchanged
/// generation, and a bumped generation refetches.
///
/// [`Self::row`] reads windows by cursor anchor (the keyset protocol): it
/// walks identity-only key pages for a cold jump and fetches only the target
/// window. The read declares itself on [`GenerationCache::level`], so this
/// projection spells out no freshness rule of its own.
pub struct WindowedListProjection<K, T> {
    /// The query signature this projection serves. A change invalidates
    /// cached rows even at an unchanged generation.
    key: K,
    /// Generation-keyed slot holding [`WindowedListRows`]; keyed by the
    /// query signature so a retarget drops rows even at an unchanged
    /// generation.
    cache: GenerationCache<K, WindowedListRows<T>>,
}

impl<K, T> WindowedListProjection<K, T>
where
    K: Clone + PartialEq,
{
    /// Start a projection observing `generation`, serving `key`'s list.
    #[must_use]
    pub fn new(generation: StoreGeneration, key: K) -> Self {
        Self {
            key,
            cache: GenerationCache::new(generation),
        }
    }

    /// Retarget the projection to another query signature (the sort
    /// direction flipped, a genre switch, the search box changed). Cached
    /// rows from the old signature are dropped even at an unchanged
    /// generation.
    fn set_key(&mut self, key: K) {
        if key != self.key {
            self.key = key;
            self.cache.invalidate();
        }
    }

    /// The window start that covers row `index` — the alignment, in one
    /// place, so no caller derives an offset from an index.
    fn window_start(index: usize) -> usize {
        index - (index % WINDOW_SIZE)
    }

    /// Row `index` of `key`'s listing, fetched through the **anchor
    /// protocol**.
    ///
    /// The Session Views seam stays index-addressed; this projection owns
    /// the translation from a row index to a cursor anchor:
    ///
    /// * If the aligned window is already held at the current generation,
    ///   no store read happens.
    /// * Otherwise the window is fetched by **one anchored read**:
    ///   [`ListingWindow::Start`] for the first window, `after` the held
    ///   window's last row when the next window is adjacent to the previous
    ///   one, `before` its first row when the previous window is adjacent to
    ///   the next one.
    /// * A window with no adjacent checkpoint is a cold jump: `walk` walks
    ///   identity-only key pages in bounded chunks ([`WALK_CHUNK`] identities
    ///   each) from the nearest known checkpoint — or from the listing start
    ///   when none exists — keeping only the last cursor, then `fetch` reads
    ///   just the target window by anchor. The walked prefix is never
    ///   full-row decoded.
    ///
    /// `walk(window, limit)` returns up to `limit` ordered tiebreak
    /// identities starting at `window` (never decoded rows); `fetch(window,
    /// limit)` returns the decoded rows of the target window. `anchor_of`
    /// names a row's tiebreak identity — the listing's unique `ORDER BY`
    /// column — so the projection can checkpoint the boundary rows it caches.
    ///
    /// # Errors
    /// Propagates a failed walk or window read. The previous cache is
    /// untouched, so [`Self::cached_row`] still answers the last good row.
    pub fn row(
        &mut self,
        key: K,
        index: usize,
        anchor_of: &dyn Fn(&T) -> String,
        walk: &mut WalkKeyPages<'_>,
        fetch: &mut FetchWindow<'_, T>,
    ) -> Result<Option<Arc<T>>, StoreError> {
        let start = Self::window_start(index);
        self.set_key(key);
        // Observe the generation once, serve the held window while it is
        // current, otherwise resolve the anchor, fetch, and commit. The
        // anchor resolution peeks the cache immutably, so it runs before the
        // mutable commit — never against a borrowed slot.
        let epoch = self.cache.observe();
        if self.cache.holds(epoch, &self.key)
            && let Some(window) = self
                .cache
                .peek()
                .and_then(|rows| rows.window(start).map(|window| Arc::clone(&window.rows)))
        {
            return Ok(window.get(index - start).cloned());
        }
        let window = self.resolve_anchor_window(start, walk)?;
        let rows = fetch(&window, WINDOW_SIZE)?;
        let handles = Self::into_handles(rows);
        let anchors = Self::window_anchors(&handles, anchor_of);
        let committed =
            Self::commit_anchor_window(self.cache.slot(epoch, &self.key), start, handles, anchors);
        Ok(committed.get(index - start).cloned())
    }

    /// The anchor that resolves the target window starting at `start`: the
    /// adjacent cached checkpoint when there is one, otherwise a cold jump
    /// walked through identity-only key pages.
    fn resolve_anchor_window(
        &self,
        start: usize,
        walk: &mut WalkKeyPages<'_>,
    ) -> Result<ListingWindow, StoreError> {
        if start == 0 {
            return Ok(ListingWindow::Start);
        }
        let held = self.cache.peek();
        // The adjacent next window: resume after the previous window's last
        // row.
        if let Some(rows) = held
            && let Some(anchor) = rows.forward_anchor(start - WINDOW_SIZE)
        {
            return Ok(ListingWindow::After(ListingAnchor::new(anchor)));
        }
        // The adjacent previous window: resume before the next window's
        // first row.
        if let Some(rows) = held
            && let Some(anchor) = rows.backward_anchor(start)
        {
            return Ok(ListingWindow::Before(ListingAnchor::new(anchor)));
        }
        // A cold jump: walk key pages from the nearest known checkpoint to
        // the target window, then anchor the target window to the row just
        // before (or just after) it.
        self.cold_jump_window(start, walk)
    }

    /// Resolve the target window's anchor by walking identity-only key pages
    /// in bounded chunks.
    ///
    /// * A forward cold jump walks `after` from the nearest cached checkpoint
    ///   before the target (or from the listing start) until the cursor is
    ///   one row past the target window's first index, then anchors the
    ///   target window `after` that row (or `Start` for the first window).
    /// * A backward cold jump — the target lies before every held window,
    ///   which only happens when the held windows are past it — walks
    ///   `before` from the nearest cached checkpoint after the target until
    ///   the cursor is one row before the target window's last index, then
    ///   anchors the target window `before` that row.
    ///
    /// Only the last cursor is kept and each chunk is capped at
    /// [`WALK_CHUNK`] identities; the walked prefix is never full-row
    /// decoded.
    fn cold_jump_window(
        &self,
        start: usize,
        walk: &mut WalkKeyPages<'_>,
    ) -> Result<ListingWindow, StoreError> {
        if start == 0 {
            return Ok(ListingWindow::Start);
        }
        let held = self.cache.peek();
        // The nearest checkpoint before the target, if any.
        let forward_checkpoint = held
            .and_then(|rows| rows.nearest_forward_checkpoint(start))
            .map(|(window_start, anchor)| (window_start + WINDOW_SIZE, anchor.to_owned()));
        // The nearest checkpoint after the target, if any. It is only a
        // useful backward anchor when no checkpoint lies before the target
        // (a jump behind every held window); otherwise the forward walk from
        // the nearer checkpoint before it is the shorter walk.
        let backward_checkpoint = held
            .and_then(|rows| rows.nearest_backward_checkpoint(start))
            .filter(|_| forward_checkpoint.is_none())
            .map(|(window_start, anchor)| (window_start, anchor.to_owned()));

        if let Some((index, anchor)) = backward_checkpoint {
            return Self::backward_walk(start, index, anchor, walk);
        }

        let (mut cursor, mut index) = match forward_checkpoint {
            Some((index, anchor)) => (ListingWindow::after(anchor), index),
            None => (ListingWindow::Start, 0),
        };
        // Walk until the cursor is one row past the target window's first
        // index: `index == start` means the next row is the target window's
        // first row, so the target is read `after` the cursor (or `Start`
        // when nothing was walked).
        while index < start {
            let want = start - index;
            let limit = want.min(WALK_CHUNK);
            let page = walk(&cursor, limit)?;
            if page.is_empty() {
                // The listing ended before the target index: the target
                // window is past the end and an `after`-last anchor returns
                // an empty window, which is the correct answer.
                return Ok(cursor);
            }
            index += page.len();
            let last = page.last().expect("a non-empty page has a last identity");
            cursor = ListingWindow::after(last.clone());
            if page.len() < limit {
                // A short page is the listing's end.
                break;
            }
        }
        if index == 0 {
            return Ok(ListingWindow::Start);
        }
        Ok(cursor)
    }

    /// Walk `before` from the checkpoint at `index` (the anchor row is that
    /// window's first row) down to the target window starting at `start`.
    /// Each key page asks for up to [`WALK_CHUNK`] identities before the
    /// current cursor; when the cursor reaches the row just before the
    /// target window, the target is read `before` that row.
    fn backward_walk(
        start: usize,
        checkpoint_index: usize,
        checkpoint_anchor: String,
        walk: &mut WalkKeyPages<'_>,
    ) -> Result<ListingWindow, StoreError> {
        // `cursor` names the first row of the known held window; `index` is
        // its row index. We walk backward until `index == start + WINDOW_SIZE`
        // (one past the target window's last row), so the target is read
        // `before` the cursor's row.
        let mut cursor = ListingWindow::before(checkpoint_anchor);
        let mut index = checkpoint_index;
        while index > start + WINDOW_SIZE {
            let want = index - (start + WINDOW_SIZE);
            let limit = want.min(WALK_CHUNK);
            let page = walk(&cursor, limit)?;
            if page.is_empty() {
                // The listing starts before the target index: the target
                // window begins at the listing start.
                return Ok(ListingWindow::Start);
            }
            index -= page.len();
            let first = page.first().expect("a non-empty page has a first identity");
            cursor = ListingWindow::before(first.clone());
            if page.len() < limit {
                // A short page is the listing's start.
                break;
            }
        }
        Ok(cursor)
    }

    /// Row `index` of the listing in hand, from the last good window,
    /// regardless of generation — the error fallback a caller takes after
    /// [`Self::row`] failed, so a listing keeps showing its last good rows
    /// rather than blanking. `None` when no window covers it.
    #[must_use]
    pub fn cached_row(&self, index: usize) -> Option<Arc<T>> {
        let start = Self::window_start(index);
        self.cache
            .peek()?
            .window(start)?
            .rows
            .get(index - start)
            .cloned()
    }

    /// How many rows `key`'s listing has, as its own read.
    ///
    /// Cached at the same generation as the windows, so a frame that reads
    /// the total and then walks rows pays for one count read per listing per
    /// generation. `read_count` is the listing's own store read for the
    /// total alone: no window is fetched to be thrown away, and a caller
    /// that never asked for a row never pays for one.
    ///
    /// # Errors
    /// Propagates a failed count read. The previous cache is untouched, so
    /// [`Self::cached_count`] still answers the last good total — which is
    /// what keeps a header from blanking over rows it is still drawing.
    pub fn count(
        &mut self,
        key: K,
        read_count: &mut dyn FnMut() -> Result<usize, StoreError>,
    ) -> Result<usize, StoreError> {
        self.set_key(key);
        self.cache.level(
            &self.key,
            |rows| rows.total,
            || (*read_count)(),
            |rows, total| {
                rows.total = Some(total);
                total
            },
        )
    }

    /// The last good total of the listing in hand, regardless of
    /// generation — the error fallback a caller takes after [`Self::count`]
    /// failed. `None` when the listing never loaded a total.
    #[must_use]
    pub fn cached_count(&self) -> Option<usize> {
        self.cache.peek().and_then(|rows| rows.total)
    }

    /// Wrap one window's rows in shared handles — once per window load, so a
    /// caller holding a row pays a refcount bump rather than a deep copy.
    fn into_handles(rows: Vec<T>) -> Vec<Arc<T>> {
        rows.into_iter().map(Arc::new).collect()
    }

    /// The two boundary anchors of a window: its first and last row's
    /// tiebreak identities. Empty windows carry no anchors.
    fn window_anchors(
        rows: &[Arc<T>],
        anchor_of: &dyn Fn(&T) -> String,
    ) -> (Option<String>, Option<String>) {
        match (rows.first(), rows.last()) {
            (Some(first), Some(last)) => (Some(anchor_of(first)), Some(anchor_of(last))),
            _ => (None, None),
        }
    }

    /// Cache an anchor-protocol window under its start index together with
    /// its boundary checkpoints, evicting the oldest if the bound is
    /// exceeded.
    fn commit_anchor_window(
        rows: &mut WindowedListRows<T>,
        start: usize,
        window: Vec<Arc<T>>,
        anchors: (Option<String>, Option<String>),
    ) -> Arc<[Arc<T>]> {
        let window: Arc<[Arc<T>]> = window.into();
        if !rows.windows.contains_key(&start) {
            rows.eviction_order.push_back(start);
        }
        rows.windows.insert(
            start,
            CachedWindow {
                rows: Arc::clone(&window),
                first_anchor: anchors.0,
                last_anchor: anchors.1,
            },
        );
        Self::enforce_bound(rows);
        window
    }

    /// Keep at most [`MAX_CACHED_WINDOWS`] windows, evicting the oldest
    /// inserted ones first. The evicted window's checkpoints go with it.
    fn enforce_bound(rows: &mut WindowedListRows<T>) {
        while rows.windows.len() > MAX_CACHED_WINDOWS {
            let oldest = rows
                .eviction_order
                .pop_front()
                .expect("eviction order tracks cached windows");
            rows.windows.remove(&oldest);
        }
    }
}
