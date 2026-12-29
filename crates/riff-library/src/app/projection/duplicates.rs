//! The Duplicate Tracks Session Projection (ADR 0002): verified Duplicate
//! Groups and coverage over stored fingerprints, observing both the
//! fingerprint generation and the Library generation.
//!
//! ## Two generations
//!
//! Fingerprint rows and edges move the **fingerprint** generation; Tracks and
//! folders move the **library** generation. Coverage needs both because new
//! Tracks change the total while new fingerprints change the numerator, and a
//! group's resolved `Track` rows embed Library metadata. A Library mutation
//! can also cascade fingerprint rows and edges through the foreign keys
//! (removing a Library Path, Clear Library, deleting a Track) without bumping
//! the fingerprint generation, so the core snapshot must observe both
//! counters as well. The projection uses two [`GenerationCache`]s:
//!
//! * the **core snapshot** (BLOB-free metadata plus maximal-clique groups) is
//!   keyed on the fingerprint generation with the library epoch and the
//!   algorithm version in the key; and
//! * the **scoped view** (the scope's groups and coverage) is keyed on the
//!   library generation with the fingerprint epoch, scope, and algorithm
//!   version baked into the key.
//!
//! Either counter moving therefore drops the affected answer, so a cascade
//! cannot leave a stale core behind, and a fresh scoped read issues no store
//! query at all.
//!
//! ## Groups are maximal cliques
//!
//! A Duplicate Group is a pairwise clique of matching Tracks, not a connected
//! component: an A-B-C chain where A and C do not match yields the two
//! two-copy groups `{A, B}` and `{B, C}`, never one three-Track group. Groups
//! are maximal cliques of size at least two over verified edges whose both
//! endpoints are `ready`, `matched = 1`, and at the current algorithm version.
//! Pending, too-short, unreadable, and stale-version rows never enter a group.
//!
//! The projection never reads fingerprint BLOBs: it consumes only the
//! metadata and edge reads, so a first read costs no payload scan.

use crate::app::store::{
    DuplicateEdge, FingerprintMetadata, FingerprintStatus, GenerationCache, StoreError,
    StoreGeneration,
};
use crate::domain::{Track, TrackId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The scope a Duplicate Tracks view is filtered to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DuplicateScope {
    /// Every Track in the Library.
    All,
    /// Only Tracks under this registered Library Path (folder-prefix
    /// membership, never a byte prefix: `music` does not contain `music2`).
    Root(PathBuf),
}

/// Coverage counts for one Duplicate Tracks scope.
///
/// `analyzed` is the number of current-version rows that have finished
/// fingerprinting: `ready` rows (matched or awaiting matching) plus
/// `too_short` rows. A too-short clip has a completed result that simply
/// cannot enter a group, so it counts as analyzed rather than leaving the
/// coverage line short of the total. `pending()` combines Tracks awaiting a
/// fingerprint (no row or a stale-version row) with current-version rows
/// awaiting matching. `too_short` and `failed` (`unreadable`) are reported
/// separately and never appear in groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DuplicateCoverage {
    /// Every Track in the scope.
    pub total: usize,
    /// Current-version rows that finished fingerprinting: `ready` rows
    /// (matched plus pending match) and `too_short` rows.
    pub analyzed: usize,
    /// Current-version `ready` rows whose matching completed (`matched = 1`).
    pub matched: usize,
    /// Tracks in the scope with no row or a stale-version row.
    pub pending_fingerprint: usize,
    /// Current-version `ready` rows still awaiting matching (`matched = 0`).
    pub pending_match: usize,
    /// Current-version `too_short` rows in the scope.
    pub too_short: usize,
    /// Current-version `unreadable` rows in the scope.
    pub failed: usize,
}

impl DuplicateCoverage {
    /// Tracks not yet analyzed: pending fingerprinting plus pending matching.
    #[must_use]
    pub const fn pending(&self) -> usize {
        self.pending_fingerprint + self.pending_match
    }

    /// Whether every Track in the scope has finished analysis (no pending
    /// work). Failed and too-short rows count as finished analysis.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.pending() == 0
    }

    /// Whether no Track in the scope has been analyzed yet: every Track is
    /// still awaiting a fingerprint, with no matched, pending-match,
    /// too-short, or failed rows. A complete scope with failed rows or
    /// too-short rows is not untouched.
    #[must_use]
    pub const fn is_untouched(&self) -> bool {
        self.analyzed == 0
            && self.pending_fingerprint == self.total
            && self.pending_match == 0
            && self.too_short == 0
            && self.failed == 0
    }
}

/// One Track inside a Duplicate Group, with the file fact the group row and
/// the copy row make decisions on.
#[derive(Debug, Clone)]
pub struct DuplicateCopyView {
    /// The resolved Track.
    pub track: Track,
    /// The source file's length in bytes, from the fingerprint row's stamp.
    pub source_len: u64,
}

/// One verified Duplicate Group, ready to render.
#[derive(Debug, Clone)]
pub struct DuplicateGroupView {
    /// The group's stable key: its copy paths joined in path order. Two
    /// cliques can share their first Track, so the whole member set is the
    /// identity selection and ordering ride on.
    pub key: String,
    /// Display title of the group's first Track by path.
    pub title: String,
    /// Display artist of the group's first Track by path.
    pub artist: String,
    /// The group's Tracks, ordered by path ascending.
    pub copies: Arc<[DuplicateCopyView]>,
    /// Lowest pairwise matcher confidence across the clique's edges.
    pub confidence: f64,
    /// Lowest pairwise overlap ratio across the clique's edges.
    pub overlap_ratio: f64,
    /// Sum of every copy's source length in bytes.
    pub total_bytes: u64,
    /// How many distinct parent folders the copies live in.
    pub folder_count: usize,
    /// The copies' distinct file formats, in name order.
    pub formats: Arc<[String]>,
    /// The lowercased title, artist and copy paths, for the pane's search.
    pub search_text: String,
    /// Every pair in the clique is marked "not a duplicate".
    pub ignored: bool,
}

impl DuplicateGroupView {
    /// How many Tracks the group holds.
    #[must_use]
    pub fn track_count(&self) -> usize {
        self.copies.len()
    }

    /// Source bytes beyond the largest copy: what trashing every other copy
    /// would reclaim. Zero when every copy is the same size.
    #[must_use]
    pub fn wasted_bytes(&self) -> u64 {
        let largest = self
            .copies
            .iter()
            .map(|copy| copy.source_len)
            .max()
            .unwrap_or(0);
        self.total_bytes.saturating_sub(largest)
    }
}

/// One Track whose fingerprint could not be read, with the adapter's reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateFailureView {
    /// The Track's path, the identity the retry submits.
    pub path: TrackId,
    /// The adapter's error text, when it recorded one.
    pub error: Option<String>,
}

/// Raw fingerprint read handed to the projection: BLOB-free metadata, the
/// verified edges, and the user's "not a duplicate" pairs. Kept separate from
/// the port so the projection names no store trait and tests can drive it
/// directly.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DuplicateSnapshot {
    /// Every stored fingerprint metadata row (no BLOBs).
    pub metadata: Vec<FingerprintMetadata>,
    /// Every verified duplicate edge whose endpoints are ready and matched.
    pub edges: Vec<DuplicateEdge>,
    /// Every pair the user marked as not a duplicate.
    pub ignored_pairs: Vec<(TrackId, TrackId)>,
}

/// One maximal clique of matching Tracks.
#[derive(Debug, Clone, PartialEq)]
struct Clique {
    tracks: Vec<TrackId>,
    confidence: f64,
    overlap_ratio: f64,
    ignored: bool,
}

/// The fingerprint-generation snapshot: metadata by path and the maximal
/// cliques built from verified edges.
#[derive(Debug, Clone)]
struct CoreSnapshot {
    metadata: HashMap<TrackId, FingerprintMetadata>,
    cliques: Vec<Clique>,
}

/// The key of one core snapshot beyond its fingerprint epoch: the Library
/// generation it was built under (a Library cascade can delete fingerprint
/// rows and edges without moving the fingerprint epoch) and the algorithm
/// version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoreKey {
    library_epoch: u64,
    algorithm_version: u32,
}

/// The key of one scoped view: the fingerprint epoch it was built under, the
/// scope, and the algorithm version. The cache itself is stamped on the
/// library generation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopedKey {
    fingerprint_epoch: u64,
    scope: DuplicateScope,
    algorithm_version: u32,
}

/// Cached bundle slot for one scoped view.
#[derive(Default, Clone)]
struct ScopedBundle {
    view: Option<Arc<DuplicateScopedView>>,
}

/// The groups, coverage and failed reads of one scope at one pair of
/// generations.
#[derive(Debug, Clone, Default)]
pub struct DuplicateScopedView {
    /// The scope's verified groups, in path order.
    pub groups: Arc<[DuplicateGroupView]>,
    /// The scope's coverage counters.
    pub coverage: DuplicateCoverage,
    /// The scope's Tracks whose fingerprint read failed.
    pub failures: Arc<[DuplicateFailureView]>,
}

/// Session Projection for the Duplicate Tracks view (ADR 0002).
pub struct DuplicateProjection {
    core: GenerationCache<CoreKey, CoreBundle>,
    scoped: GenerationCache<ScopedKey, ScopedBundle>,
    algorithm_version: u32,
}

/// Cached bundle slot for the core snapshot keyed on the library epoch and
/// algorithm version, stamped on the fingerprint generation.
#[derive(Default, Clone)]
struct CoreBundle {
    snapshot: Option<Arc<CoreSnapshot>>,
}

/// The default fingerprint algorithm version when the composition root does
/// not inject one. Matches `CURRENT_ALGORITHM_VERSION` today; composition
/// injects the adapter's constant so the two cannot drift.
pub const DEFAULT_ALGORITHM_VERSION: u32 = 1;

impl DuplicateProjection {
    /// Wire the projection to the fingerprint and Library generation handles
    /// and the current fingerprint algorithm version.
    #[must_use]
    pub fn new(
        fingerprint_generation: StoreGeneration,
        library_generation: StoreGeneration,
        algorithm_version: u32,
    ) -> Self {
        Self {
            core: GenerationCache::new(fingerprint_generation),
            scoped: GenerationCache::new(library_generation),
            algorithm_version,
        }
    }

    /// The algorithm version whose rows and edges are projected.
    #[must_use]
    pub fn algorithm_version(&self) -> u32 {
        self.algorithm_version
    }

    /// Change the algorithm version whose rows and edges are projected. The
    /// version is part of both cache keys, so the next read reloads.
    pub fn set_algorithm_version(&mut self, algorithm_version: u32) {
        self.algorithm_version = algorithm_version;
    }

    /// Load (or reuse) the core snapshot at the observed fingerprint and
    /// Library epochs.
    fn core_snapshot(
        &mut self,
        fingerprint_epoch: u64,
        library_epoch: u64,
        load_fingerprints: &mut dyn FnMut() -> Result<DuplicateSnapshot, StoreError>,
    ) -> Result<Arc<CoreSnapshot>, StoreError> {
        let key = CoreKey {
            library_epoch,
            algorithm_version: self.algorithm_version,
        };
        if self.core.holds(fingerprint_epoch, &key)
            && let Some(snapshot) = self
                .core
                .peek()
                .and_then(|bundle| bundle.snapshot.as_ref())
                .cloned()
        {
            return Ok(snapshot);
        }
        let raw = load_fingerprints()?;
        let snapshot = Arc::new(build_core_snapshot(raw, key.algorithm_version));
        self.core.store(
            fingerprint_epoch,
            key,
            CoreBundle {
                snapshot: Some(Arc::clone(&snapshot)),
            },
        );
        Ok(snapshot)
    }

    /// The groups, coverage and failed reads for `scope` at the observed
    /// generations.
    ///
    /// A fresh scoped read calls no loader. A load runs the metadata/edge
    /// read only when the fingerprint epoch moved and the scope's Track-id
    /// read only when the scoped cache missed; failures propagate without
    /// stamping either cache.
    ///
    /// # Errors
    /// Propagates loader failures without touching the cache.
    pub fn scoped_view(
        &mut self,
        scope: &DuplicateScope,
        load_fingerprints: &mut dyn FnMut() -> Result<DuplicateSnapshot, StoreError>,
        load_scope_ids: &mut dyn FnMut(&DuplicateScope) -> Result<Vec<TrackId>, StoreError>,
        resolve_track: &mut dyn FnMut(&TrackId) -> Result<Option<Track>, StoreError>,
    ) -> Result<Arc<DuplicateScopedView>, StoreError> {
        let fingerprint_epoch = self.core.observe();
        let library_epoch = self.scoped.observe();
        let key = ScopedKey {
            fingerprint_epoch,
            scope: scope.clone(),
            algorithm_version: self.algorithm_version,
        };
        if self.scoped.holds(library_epoch, &key)
            && let Some(view) = self
                .scoped
                .peek()
                .and_then(|bundle| bundle.view.as_ref())
                .cloned()
        {
            return Ok(view);
        }

        // Load before committing either cache: a failing read leaves the
        // previous entries intact so the next frame retries.
        let core = self.core_snapshot(fingerprint_epoch, library_epoch, load_fingerprints)?;
        let scope_ids = load_scope_ids(scope)?;
        let scope_set: HashSet<&str> = scope_ids.iter().map(|id| id.0.as_str()).collect();
        let coverage = coverage_for(&scope_ids, &core.metadata, self.algorithm_version);
        let mut groups: Vec<DuplicateGroupView> = Vec::new();
        for clique in &core.cliques {
            if !clique
                .tracks
                .iter()
                .all(|id| scope_set.contains(id.0.as_str()))
            {
                continue;
            }
            let mut copies: Vec<DuplicateCopyView> = Vec::with_capacity(clique.tracks.len());
            let mut complete = true;
            for id in &clique.tracks {
                if let Some(track) = resolve_track(id)? {
                    let source_len = core
                        .metadata
                        .get(id)
                        .map_or(0, |row| u64::try_from(row.source_len.max(0)).unwrap_or(0));
                    copies.push(DuplicateCopyView { track, source_len });
                } else {
                    complete = false;
                    break;
                }
            }
            if !complete || copies.len() < 2 {
                continue;
            }
            let title = copies[0]
                .track
                .metadata
                .display_title(&copies[0].track.file_path);
            let artist = copies[0].track.metadata.display_artist();
            groups.push(group_view(clique, title, artist, copies));
        }
        let failures: Vec<DuplicateFailureView> = scope_ids
            .iter()
            .filter_map(|id| {
                let row = core.metadata.get(id)?;
                (row.algorithm_version == self.algorithm_version
                    && row.status == FingerprintStatus::Unreadable)
                    .then(|| DuplicateFailureView {
                        path: id.clone(),
                        error: row.error.clone(),
                    })
            })
            .collect();
        let view = Arc::new(DuplicateScopedView {
            groups: groups.into(),
            coverage,
            failures: failures.into(),
        });
        self.scoped.store(
            library_epoch,
            key,
            ScopedBundle {
                view: Some(Arc::clone(&view)),
            },
        );
        Ok(view)
    }

    /// The groups for `scope`, cached per fingerprint generation and Library
    /// generation (with the algorithm version and both epochs in the keys).
    ///
    /// # Errors
    /// Propagates loader failures without touching the cache.
    pub fn groups(
        &mut self,
        scope: &DuplicateScope,
        load_fingerprints: &mut dyn FnMut() -> Result<DuplicateSnapshot, StoreError>,
        load_scope_ids: &mut dyn FnMut(&DuplicateScope) -> Result<Vec<TrackId>, StoreError>,
        resolve_track: &mut dyn FnMut(&TrackId) -> Result<Option<Track>, StoreError>,
    ) -> Result<Arc<[DuplicateGroupView]>, StoreError> {
        self.scoped_view(scope, load_fingerprints, load_scope_ids, resolve_track)
            .map(|view| Arc::clone(&view.groups))
    }

    /// The coverage for `scope`, cached with the same two-generation
    /// contract as [`Self::groups`].
    ///
    /// # Errors
    /// Propagates loader failures without touching the cache.
    pub fn coverage(
        &mut self,
        scope: &DuplicateScope,
        load_fingerprints: &mut dyn FnMut() -> Result<DuplicateSnapshot, StoreError>,
        load_scope_ids: &mut dyn FnMut(&DuplicateScope) -> Result<Vec<TrackId>, StoreError>,
        resolve_track: &mut dyn FnMut(&TrackId) -> Result<Option<Track>, StoreError>,
    ) -> Result<DuplicateCoverage, StoreError> {
        self.scoped_view(scope, load_fingerprints, load_scope_ids, resolve_track)
            .map(|view| view.coverage)
    }

    /// The stale-but-present scoped view, if any — the error fallback keeps
    /// the last good groups, coverage and failures instead of blanking the
    /// stage.
    #[must_use]
    pub fn cached_view(&self) -> Option<Arc<DuplicateScopedView>> {
        self.scoped
            .peek()
            .and_then(|bundle| bundle.view.as_ref())
            .cloned()
    }

    /// The stale-but-present groups for `scope`, if any — the error fallback
    /// keeps the last good list instead of blanking the stage.
    #[must_use]
    pub fn cached_groups(&self) -> Option<Arc<[DuplicateGroupView]>> {
        self.scoped
            .peek()
            .and_then(|bundle| bundle.view.as_ref())
            .map(|view| Arc::clone(&view.groups))
    }

    /// The stale-but-present coverage, if any.
    #[must_use]
    pub fn cached_coverage(&self) -> Option<DuplicateCoverage> {
        self.scoped
            .peek()
            .and_then(|bundle| bundle.view.as_ref())
            .map(|view| view.coverage)
    }
}

impl Default for DuplicateProjection {
    fn default() -> Self {
        Self::new(
            StoreGeneration::new(),
            StoreGeneration::new(),
            DEFAULT_ALGORITHM_VERSION,
        )
    }
}

/// Build the core snapshot: usable rows by path, then maximal cliques over
/// verified edges whose both endpoints are usable at `algorithm_version`.
fn build_core_snapshot(raw: DuplicateSnapshot, algorithm_version: u32) -> CoreSnapshot {
    let DuplicateSnapshot {
        metadata: raw_metadata,
        edges,
        ignored_pairs,
    } = raw;
    let metadata: HashMap<TrackId, FingerprintMetadata> = raw_metadata
        .into_iter()
        .map(|row| (row.path.clone(), row))
        .collect();
    let ignored: HashSet<(&str, &str)> = ignored_pairs
        .iter()
        .map(|(a, b)| (a.0.as_str(), b.0.as_str()))
        .collect();
    let usable: HashSet<&str> = metadata
        .values()
        .filter(|row| {
            row.status == FingerprintStatus::Ready
                && row.matched
                && row.algorithm_version == algorithm_version
        })
        .map(|row| row.path.0.as_str())
        .collect();

    let mut vertices: BTreeSet<&str> = BTreeSet::new();
    let mut filtered: Vec<(&str, &str, f64, f64)> = Vec::new();
    for edge in &edges {
        let (a, b) = (edge.track_a.0.as_str(), edge.track_b.0.as_str());
        if !usable.contains(a) || !usable.contains(b) || a == b {
            continue;
        }
        vertices.insert(a);
        vertices.insert(b);
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        filtered.push((a, b, edge.confidence, edge.overlap_ratio));
    }
    let paths: Vec<&str> = vertices.into_iter().collect();
    let index: HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(i, path)| (*path, i))
        .collect();
    let mut adjacency: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); paths.len()];
    let mut weights: HashMap<(usize, usize), (f64, f64)> = HashMap::new();
    for (a, b, confidence, overlap_ratio) in filtered {
        let (Some(&i), Some(&j)) = (index.get(a), index.get(b)) else {
            continue;
        };
        adjacency[i].insert(j);
        adjacency[j].insert(i);
        weights.insert((i, j), (confidence, overlap_ratio));
    }

    let mut raw_cliques: Vec<Vec<usize>> = Vec::new();
    let mut p: BTreeSet<usize> = (0..paths.len()).collect();
    let mut x: BTreeSet<usize> = BTreeSet::new();
    let mut r: Vec<usize> = Vec::new();
    bron_kerbosch(&mut r, &mut p, &mut x, &adjacency, &mut raw_cliques);

    let mut cliques: Vec<Clique> = Vec::with_capacity(raw_cliques.len());
    for mut members in raw_cliques {
        if members.len() < 2 {
            continue;
        }
        members.sort_unstable();
        let tracks: Vec<TrackId> = members
            .iter()
            .map(|&i| TrackId(paths[i].to_string()))
            .collect();
        let mut confidence = f64::INFINITY;
        let mut overlap_ratio = f64::INFINITY;
        let mut all_ignored = true;
        for (offset, &i) in members.iter().enumerate() {
            for &j in &members[offset + 1..] {
                if let Some(&(c, o)) = weights.get(&(i, j)) {
                    confidence = confidence.min(c);
                    overlap_ratio = overlap_ratio.min(o);
                }
                if !ignored.contains(&(paths[i], paths[j])) {
                    all_ignored = false;
                }
            }
        }
        if !confidence.is_finite() {
            confidence = 0.0;
        }
        if !overlap_ratio.is_finite() {
            overlap_ratio = 0.0;
        }
        cliques.push(Clique {
            tracks,
            confidence,
            overlap_ratio,
            ignored: all_ignored,
        });
    }
    cliques.sort_by(|a, b| {
        a.tracks
            .iter()
            .map(|t| t.0.as_str())
            .cmp(b.tracks.iter().map(|t| t.0.as_str()))
    });
    CoreSnapshot { metadata, cliques }
}

/// Enumerate every maximal clique (including singletons; callers filter to
/// size at least two) with the Bron–Kerbosch pivot rule.
fn bron_kerbosch(
    r: &mut Vec<usize>,
    p: &mut BTreeSet<usize>,
    x: &mut BTreeSet<usize>,
    adjacency: &[BTreeSet<usize>],
    out: &mut Vec<Vec<usize>>,
) {
    if p.is_empty() && x.is_empty() {
        if !r.is_empty() {
            out.push(r.clone());
        }
        return;
    }
    let pivot = p
        .iter()
        .chain(x.iter())
        .copied()
        .max_by_key(|&u| adjacency[u].intersection(p).count());
    let Some(pivot) = pivot else {
        return;
    };
    let candidates: Vec<usize> = p.difference(&adjacency[pivot]).copied().collect();
    for v in candidates {
        r.push(v);
        let mut p_next: BTreeSet<usize> = p.intersection(&adjacency[v]).copied().collect();
        let mut x_next: BTreeSet<usize> = x.intersection(&adjacency[v]).copied().collect();
        bron_kerbosch(r, &mut p_next, &mut x_next, adjacency, out);
        r.pop();
        p.remove(&v);
        x.insert(v);
    }
}

/// Build one rendered group from its clique and resolved copies.
fn group_view(
    clique: &Clique,
    title: String,
    artist: String,
    copies: Vec<DuplicateCopyView>,
) -> DuplicateGroupView {
    let mut total_bytes = 0u64;
    let mut folders: HashSet<&Path> = HashSet::new();
    let mut formats: BTreeSet<String> = BTreeSet::new();
    let mut search_text = format!("{title} {artist}").to_lowercase();
    for copy in &copies {
        total_bytes = total_bytes.saturating_add(copy.source_len);
        if let Some(parent) = copy.track.file_path.parent() {
            folders.insert(parent);
        }
        if let Some(format) = copy
            .track
            .file_path
            .extension()
            .and_then(|extension| extension.to_str())
        {
            formats.insert(format.to_uppercase());
        }
        search_text.push(' ');
        search_text.push_str(&copy.track.file_path.to_string_lossy().to_lowercase());
    }
    let key = copies
        .iter()
        .map(|copy| copy.track.id.0.as_str())
        .collect::<Vec<_>>()
        .join("\u{1f}");
    let folder_count = folders.len();
    drop(folders);
    DuplicateGroupView {
        key,
        title,
        artist,
        copies: copies.into(),
        confidence: clique.confidence,
        overlap_ratio: clique.overlap_ratio,
        total_bytes,
        folder_count,
        formats: formats.into_iter().collect::<Vec<String>>().into(),
        search_text,
        ignored: clique.ignored,
    }
}

/// Build coverage for `track_ids` from the core metadata map. Rows for paths
/// outside `track_ids` are ignored, matching `coverage_from_metadata`.
fn coverage_for(
    track_ids: &[TrackId],
    metadata: &HashMap<TrackId, FingerprintMetadata>,
    algorithm_version: u32,
) -> DuplicateCoverage {
    let mut coverage = DuplicateCoverage {
        total: track_ids.len(),
        ..DuplicateCoverage::default()
    };
    for id in track_ids {
        match metadata.get(id) {
            Some(row) if row.algorithm_version == algorithm_version => {
                match (row.status, row.matched) {
                    (FingerprintStatus::Ready, true) => {
                        coverage.analyzed += 1;
                        coverage.matched += 1;
                    }
                    (FingerprintStatus::Ready, false) => {
                        coverage.analyzed += 1;
                        coverage.pending_match += 1;
                    }
                    (FingerprintStatus::TooShort, _) => {
                        coverage.analyzed += 1;
                        coverage.too_short += 1;
                    }
                    (FingerprintStatus::Unreadable, _) => coverage.failed += 1,
                }
            }
            _ => coverage.pending_fingerprint += 1,
        }
    }
    coverage
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_persistence::track::TrackMetadata;
    use std::path::Path;
    use std::time::Duration;

    const VERSION: u32 = 1;

    fn row(path: &str, matched: bool) -> FingerprintMetadata {
        FingerprintMetadata {
            path: TrackId(path.to_string()),
            algorithm_version: VERSION,
            duration_nanos: Some(15_000_000_000),
            source_len: 1,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            error: None,
            matched,
            computed_at_nanos: 1,
        }
    }

    fn edge(a: &str, b: &str, confidence: f64, overlap_ratio: f64) -> DuplicateEdge {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        DuplicateEdge {
            track_a: TrackId(a.to_string()),
            track_b: TrackId(b.to_string()),
            confidence,
            overlap_ratio,
        }
    }

    fn track(path: &str, title: &str, artist: &str) -> Track {
        let metadata = TrackMetadata {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            ..TrackMetadata::default()
        };
        Track::fresh_scan(
            TrackId(path.to_string()),
            PathBuf::from(path),
            metadata,
            Some(Duration::from_secs(15)),
            None,
            None,
            None,
        )
    }

    struct Fixture {
        projection: DuplicateProjection,
        fingerprint_generation: StoreGeneration,
        library_generation: StoreGeneration,
        snapshot: DuplicateSnapshot,
        scope_ids: Vec<TrackId>,
        tracks: HashMap<TrackId, Track>,
        fingerprint_loads: usize,
        scope_loads: usize,
    }

    impl Fixture {
        fn new(paths: &[&str], edges: Vec<DuplicateEdge>) -> Self {
            let metadata = paths.iter().map(|p| row(p, true)).collect();
            let tracks: HashMap<TrackId, Track> = paths
                .iter()
                .map(|p| {
                    let title = Path::new(p)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("track");
                    (TrackId((*p).to_string()), track(p, title, "Artist"))
                })
                .collect();
            let scope_ids: Vec<TrackId> = paths.iter().map(|p| TrackId((*p).to_string())).collect();
            let fingerprint_generation = StoreGeneration::new();
            let library_generation = StoreGeneration::new();
            Self {
                projection: DuplicateProjection::new(
                    fingerprint_generation.clone(),
                    library_generation.clone(),
                    VERSION,
                ),
                fingerprint_generation,
                library_generation,
                snapshot: DuplicateSnapshot {
                    metadata,
                    edges,
                    ignored_pairs: Vec::new(),
                },
                scope_ids,
                tracks,
                fingerprint_loads: 0,
                scope_loads: 0,
            }
        }

        fn groups(&mut self, scope: &DuplicateScope) -> Arc<[DuplicateGroupView]> {
            let snapshot = self.snapshot.clone();
            let ids = self.scope_ids.clone();
            let tracks = self.tracks.clone();
            let mut fingerprint_loads = 0usize;
            let mut scope_loads = 0usize;
            let result = {
                let mut load_fingerprints = || {
                    fingerprint_loads += 1;
                    Ok(snapshot.clone())
                };
                let mut load_scope = |_scope: &DuplicateScope| {
                    scope_loads += 1;
                    Ok(ids.clone())
                };
                let mut resolve = |id: &TrackId| Ok(tracks.get(id).cloned());
                self.projection
                    .groups(scope, &mut load_fingerprints, &mut load_scope, &mut resolve)
            };
            self.fingerprint_loads += fingerprint_loads;
            self.scope_loads += scope_loads;
            result.expect("groups load")
        }

        fn coverage(&mut self, scope: &DuplicateScope) -> DuplicateCoverage {
            let snapshot = self.snapshot.clone();
            let ids = self.scope_ids.clone();
            let tracks = self.tracks.clone();
            let mut fingerprint_loads = 0usize;
            let mut scope_loads = 0usize;
            let result = {
                let mut load_fingerprints = || {
                    fingerprint_loads += 1;
                    Ok(snapshot.clone())
                };
                let mut load_scope = |_scope: &DuplicateScope| {
                    scope_loads += 1;
                    Ok::<Vec<TrackId>, StoreError>(ids.clone())
                };
                let mut resolve = |id: &TrackId| Ok(tracks.get(id).cloned());
                self.projection.coverage(
                    scope,
                    &mut load_fingerprints,
                    &mut load_scope,
                    &mut resolve,
                )
            };
            self.fingerprint_loads += fingerprint_loads;
            self.scope_loads += scope_loads;
            result.expect("coverage load")
        }
    }

    #[test]
    fn a_chain_without_the_closing_edge_does_not_merge() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac", "music/c.flac"],
            vec![
                edge("music/a.flac", "music/b.flac", 0.9, 1.0),
                edge("music/b.flac", "music/c.flac", 0.8, 0.9),
            ],
        );
        let groups = fixture.groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 2, "chain yields two two-copy groups");
        let mut sizes: Vec<usize> = groups.iter().map(DuplicateGroupView::track_count).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, vec![2, 2]);
        assert!(
            groups.iter().all(|group| group.copies.len() == 2),
            "never a three-Track connected component"
        );
    }

    #[test]
    fn a_triangle_is_one_group_with_minimum_evidence() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac", "music/c.flac"],
            vec![
                edge("music/a.flac", "music/b.flac", 0.9, 1.0),
                edge("music/a.flac", "music/c.flac", 0.7, 0.8),
                edge("music/b.flac", "music/c.flac", 0.95, 0.9),
            ],
        );
        let groups = fixture.groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.track_count(), 3);
        assert!((group.confidence - 0.7).abs() < 1e-12);
        assert!((group.overlap_ratio - 0.8).abs() < 1e-12);
        let paths: Vec<&str> = group
            .copies
            .iter()
            .map(|copy| copy.track.id.0.as_str())
            .collect();
        assert_eq!(paths, vec!["music/a.flac", "music/b.flac", "music/c.flac"]);
        assert_eq!(group.title, "a");
        assert_eq!(group.artist, "Artist");
    }

    #[test]
    fn disjoint_pairs_form_separate_groups_in_path_order() {
        let mut fixture = Fixture::new(
            &[
                "music/a.flac",
                "music/b.flac",
                "music/c.flac",
                "music/d.flac",
            ],
            vec![
                edge("music/c.flac", "music/d.flac", 0.9, 1.0),
                edge("music/a.flac", "music/b.flac", 0.8, 0.9),
            ],
        );
        let groups = fixture.groups(&DuplicateScope::All);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].copies[0].track.id.0, "music/a.flac");
        assert_eq!(groups[1].copies[0].track.id.0, "music/c.flac");
    }

    #[test]
    fn groups_spanning_roots_appear_only_under_all() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music2/b.flac", "music/c.flac"],
            vec![
                edge("music/a.flac", "music/c.flac", 0.9, 1.0),
                edge("music/a.flac", "music2/b.flac", 0.8, 0.9),
            ],
        );
        let all = fixture.groups(&DuplicateScope::All);
        assert_eq!(all.len(), 2);
        // The scope membership is supplied by the caller's folder-prefix
        // query; the projection only sees the ids in scope.
        fixture.scope_ids = vec![
            TrackId("music/a.flac".to_string()),
            TrackId("music/c.flac".to_string()),
        ];
        let scoped = fixture.groups(&DuplicateScope::Root(PathBuf::from("music")));
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].copies[0].track.id.0, "music/a.flac");
        assert_eq!(scoped[0].copies[1].track.id.0, "music/c.flac");
    }

    #[test]
    fn coverage_counts_analyzed_pending_and_failed_and_excludes_stale_versions() {
        let mut metadata = vec![
            row("music/matched.flac", true),
            row("music/pending_match.flac", false),
            row("music/short.flac", false),
            row("music/bad.flac", false),
        ];
        metadata[2].status = FingerprintStatus::TooShort;
        metadata[3].status = FingerprintStatus::Unreadable;
        let mut stale = row("music/stale.flac", true);
        stale.algorithm_version = VERSION - 1;
        metadata.push(stale);
        let mut fixture = Fixture::new(
            &[
                "music/matched.flac",
                "music/pending_match.flac",
                "music/short.flac",
                "music/bad.flac",
                "music/stale.flac",
                "music/missing.flac",
            ],
            vec![],
        );
        fixture.snapshot.metadata = metadata;
        let coverage = fixture.coverage(&DuplicateScope::All);
        assert_eq!(
            coverage,
            DuplicateCoverage {
                total: 6,
                analyzed: 3,
                matched: 1,
                pending_fingerprint: 2,
                pending_match: 1,
                too_short: 1,
                failed: 1,
            }
        );
        assert_eq!(coverage.pending(), 3);
        assert!(!coverage.is_complete());
        assert!(!coverage.is_untouched());
    }

    #[test]
    fn a_too_short_track_counts_as_analyzed_and_completes_coverage() {
        let mut fixture = Fixture::new(&["music/short.flac"], Vec::new());
        fixture.snapshot.metadata[0].status = FingerprintStatus::TooShort;
        fixture.snapshot.metadata[0].matched = false;
        let coverage = fixture.coverage(&DuplicateScope::All);
        assert_eq!(
            coverage,
            DuplicateCoverage {
                total: 1,
                analyzed: 1,
                matched: 0,
                pending_fingerprint: 0,
                pending_match: 0,
                too_short: 1,
                failed: 0,
            }
        );
        assert!(coverage.is_complete());
        assert!(!coverage.is_untouched());
    }

    #[test]
    fn an_unanalyzed_scope_is_untouched() {
        let mut fixture = Fixture::new(&["music/a.flac", "music/b.flac"], Vec::new());
        fixture.snapshot.metadata.clear();
        let coverage = fixture.coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 2);
        assert_eq!(coverage.pending_fingerprint, 2);
        assert!(coverage.is_untouched());
        assert!(!coverage.is_complete());
    }

    #[test]
    fn pending_and_stale_rows_never_enter_groups() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac", "music/c.flac"],
            vec![
                edge("music/a.flac", "music/b.flac", 0.9, 1.0),
                edge("music/b.flac", "music/c.flac", 0.9, 1.0),
            ],
        );
        // b is pending matching: its incident edges cannot form a group.
        fixture.snapshot.metadata[1].matched = false;
        let groups = fixture.groups(&DuplicateScope::All);
        assert!(groups.is_empty());

        // A stale algorithm version excludes the edge too.
        fixture.snapshot.metadata[1].matched = true;
        fixture.snapshot.metadata[1].algorithm_version = VERSION - 1;
        let groups = fixture.groups(&DuplicateScope::All);
        assert!(groups.is_empty());
    }

    #[test]
    fn both_generations_invalidate_and_fresh_reads_issue_no_loads() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac"],
            vec![edge("music/a.flac", "music/b.flac", 0.9, 1.0)],
        );
        let _ = fixture.groups(&DuplicateScope::All);
        assert_eq!(fixture.fingerprint_loads, 1);
        assert_eq!(fixture.scope_loads, 1);

        // Fresh at both generations: zero loads.
        let _ = fixture.groups(&DuplicateScope::All);
        assert_eq!(fixture.fingerprint_loads, 1);
        assert_eq!(fixture.scope_loads, 1);

        // Library generation moves: the scope reloads and the core snapshot
        // reloads too, because a Library cascade can change stored rows.
        fixture.library_generation.bump();
        fixture.scope_ids.push(TrackId("music/c.flac".to_string()));
        let _ = fixture.coverage(&DuplicateScope::All);
        assert_eq!(fixture.fingerprint_loads, 2);
        assert_eq!(fixture.scope_loads, 2);

        // Fingerprint generation moves: both reload.
        fixture.fingerprint_generation.bump();
        let _ = fixture.groups(&DuplicateScope::All);
        assert_eq!(fixture.fingerprint_loads, 3);
        assert_eq!(fixture.scope_loads, 3);
    }

    #[test]
    fn a_library_generation_change_refreshes_the_core_snapshot() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac"],
            vec![edge("music/a.flac", "music/b.flac", 0.9, 1.0)],
        );
        assert_eq!(fixture.groups(&DuplicateScope::All).len(), 1);
        assert_eq!(fixture.fingerprint_loads, 1);

        // A Library mutation can cascade fingerprint rows and edges (remove
        // a Library Path, Clear Library, delete a Track) while only moving
        // the Library generation. The core snapshot must not serve stale
        // rows or cliques from the earlier epoch.
        fixture.snapshot.metadata.truncate(1);
        fixture.snapshot.edges.clear();
        fixture.library_generation.bump();
        let groups = fixture.groups(&DuplicateScope::All);
        assert!(
            groups.is_empty(),
            "the cascaded edge and Track metadata are not served from the cached core"
        );
        assert_eq!(
            fixture.fingerprint_loads, 2,
            "the core snapshot reloaded when the Library generation moved"
        );
        let coverage = fixture.coverage(&DuplicateScope::All);
        assert_eq!(coverage.total, 2);
        assert_eq!(coverage.analyzed, 1);
        assert_eq!(coverage.pending_fingerprint, 1);
        assert_eq!(fixture.fingerprint_loads, 2, "the refreshed core is cached");
    }

    #[test]
    fn ignored_pairs_mark_the_group_and_decision_facts_are_computed() {
        let mut fixture = Fixture::new(
            &["music/x/a.flac", "music/y/b.mp3"],
            vec![edge("music/x/a.flac", "music/y/b.mp3", 0.9, 0.8)],
        );
        fixture.snapshot.metadata[0].source_len = 100;
        fixture.snapshot.metadata[1].source_len = 50;
        fixture.snapshot.ignored_pairs = vec![(
            TrackId("music/x/a.flac".to_string()),
            TrackId("music/y/b.mp3".to_string()),
        )];
        let groups = fixture.groups(&DuplicateScope::All);
        let group = &groups[0];
        assert!(group.ignored, "every pair ignored marks the group ignored");
        assert_eq!(group.total_bytes, 150);
        assert_eq!(group.wasted_bytes(), 50);
        assert_eq!(group.folder_count, 2);
        assert_eq!(
            group.formats.as_ref(),
            ["FLAC".to_owned(), "MP3".to_owned()]
        );
        assert!(group.search_text.contains("music/x/a.flac"));
        assert!(group.search_text.contains("music/y/b.mp3"));
        assert!(group.key.contains("music/x/a.flac"));
        assert!(group.key.contains("music/y/b.mp3"));

        fixture.snapshot.ignored_pairs.clear();
        fixture.library_generation.bump();
        let restored = fixture.groups(&DuplicateScope::All);
        assert!(
            !restored[0].ignored,
            "restoring the pair reloads the Library-keyed snapshot"
        );
    }

    #[test]
    fn a_failed_load_keeps_the_previous_answer() {
        let mut fixture = Fixture::new(
            &["music/a.flac", "music/b.flac"],
            vec![edge("music/a.flac", "music/b.flac", 0.9, 1.0)],
        );
        let first = fixture.groups(&DuplicateScope::All);
        assert_eq!(first.len(), 1);
        fixture.fingerprint_generation.bump();
        let snapshot = fixture.snapshot.clone();
        let tracks = fixture.tracks.clone();
        let mut load_fingerprints = || Ok(snapshot.clone());
        let mut resolve = |id: &TrackId| Ok(tracks.get(id).cloned());
        let result = fixture.projection.scoped_view(
            &DuplicateScope::All,
            &mut load_fingerprints,
            &mut |_| Err(StoreError::InvalidOperation("boom".to_string())),
            &mut resolve,
        );
        assert!(result.is_err());
        let cached = fixture
            .projection
            .cached_groups()
            .expect("previous groups stay readable");
        assert_eq!(cached.len(), 1);
    }
}
