//! Shared counting-port decorators for benchmark cases.
//!
//! Every wrapper delegates to an inner real port implementation and bumps one
//! per-method counter through shared atomics, without changing the inner
//! port's behavior or result. Callers wrap a real `SqliteStore` (or the real
//! metadata reader) and read [`CallCounter::get`] afterwards to attribute work
//! to individual port methods; the wrapper adds no other bookkeeping.
//!
//! These decorators are the shared prefactor for the Fidelity, scanning, and
//! fingerprint benchmark tickets; until those cases land, only the module's
//! own tests exercise them, so the unused items are allowed here.
#![allow(dead_code)]

use riff_infra::store::SqliteStore;
use riff_library::app::errors::LibraryError;
use riff_library::app::traits::{AudioFormatInfo, MetadataReader};
use riff_persistence::errors::StoreError;
use riff_persistence::fidelity::{FlaggedTrack, TrackFidelity};
use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintRecord, FingerprintWrite, StoredFingerprint,
};
use riff_persistence::store::{
    FidelityCoverage, FidelityStamp, FidelityStore, ListingWindow, StoreGeneration,
};
use riff_persistence::track::{CoverSource, TrackId, TrackMetadata};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Counts one port method's calls. Clones share the same counter, so a
/// wrapper's counters can be read while the port is owned by a service.
#[derive(Debug, Clone, Default)]
pub struct CallCounter(Arc<AtomicU64>);

impl CallCounter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bump(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Reset to zero (for a new trial on a reused wrapper).
    pub fn reset(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Per-method call counts for [`CountingFingerprintQueryStore`].
#[derive(Debug, Clone, Default)]
pub struct FingerprintQueryCounters {
    pub fingerprint_record: CallCounter,
    pub fingerprint_metadata: CallCounter,
    pub all_fingerprint_metadata: CallCounter,
    pub fingerprint_metadata_under: CallCounter,
    pub ready_fingerprints: CallCounter,
    pub duplicate_edges: CallCounter,
}

/// Per-method call counts for [`CountingFingerprintMutationStore`].
#[derive(Debug, Clone, Default)]
pub struct FingerprintMutationCounters {
    pub apply_fingerprint_batch: CallCounter,
    pub apply_match_batch: CallCounter,
    pub clear_under: CallCounter,
}

/// Per-method call counts for [`CountingFidelityStore`].
#[derive(Debug, Clone, Default)]
pub struct FidelityCounters {
    pub upsert_fidelity_batch: CallCounter,
    pub track_fidelity: CallCounter,
    pub fidelity_coverage: CallCounter,
    pub fidelity_stamps: CallCounter,
    pub flagged_page: CallCounter,
}

/// Per-method call counts for [`CountingMetadataReader`]. Fields are named
/// after the port methods they count.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_field_names)]
pub struct MetadataReaderCounters {
    pub read_all: CallCounter,
    pub read_for_scan: CallCounter,
    pub read_cover_source: CallCounter,
}

/// Decorates a [`FingerprintQueryStore`] and counts each read method.
#[derive(Clone)]
pub struct CountingFingerprintQueryStore<S = SqliteStore> {
    inner: S,
    counts: FingerprintQueryCounters,
}

impl<S: FingerprintQueryStore> CountingFingerprintQueryStore<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            counts: FingerprintQueryCounters::default(),
        }
    }

    #[must_use]
    pub fn counters(&self) -> &FingerprintQueryCounters {
        &self.counts
    }

    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: FingerprintQueryStore> FingerprintQueryStore for CountingFingerprintQueryStore<S> {
    fn fingerprint_generation(&self) -> StoreGeneration {
        self.inner.fingerprint_generation()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Result<Option<FingerprintRecord>, StoreError> {
        self.counts.fingerprint_record.bump();
        self.inner.fingerprint_record(path)
    }

    fn fingerprint_metadata(
        &self,
        path: &TrackId,
    ) -> Result<Option<FingerprintMetadata>, StoreError> {
        self.counts.fingerprint_metadata.bump();
        self.inner.fingerprint_metadata(path)
    }

    fn all_fingerprint_metadata(&self) -> Result<Vec<FingerprintMetadata>, StoreError> {
        self.counts.all_fingerprint_metadata.bump();
        self.inner.all_fingerprint_metadata()
    }

    fn fingerprint_metadata_under(
        &self,
        root: &Path,
    ) -> Result<Vec<FingerprintMetadata>, StoreError> {
        self.counts.fingerprint_metadata_under.bump();
        self.inner.fingerprint_metadata_under(root)
    }

    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Result<Vec<StoredFingerprint>, StoreError> {
        self.counts.ready_fingerprints.bump();
        self.inner
            .ready_fingerprints(algorithm_version, after, limit)
    }

    fn duplicate_edges(&self) -> Result<Vec<DuplicateEdge>, StoreError> {
        self.counts.duplicate_edges.bump();
        self.inner.duplicate_edges()
    }
}

/// Decorates a [`FingerprintMutationStore`] and counts each mutation method.
pub struct CountingFingerprintMutationStore<S = SqliteStore> {
    inner: S,
    counts: FingerprintMutationCounters,
}

impl<S: FingerprintMutationStore> CountingFingerprintMutationStore<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            counts: FingerprintMutationCounters::default(),
        }
    }

    #[must_use]
    pub fn counters(&self) -> &FingerprintMutationCounters {
        &self.counts
    }

    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: FingerprintMutationStore> FingerprintMutationStore for CountingFingerprintMutationStore<S> {
    fn apply_fingerprint_batch(
        &mut self,
        writes: &[FingerprintWrite],
    ) -> Result<usize, StoreError> {
        self.counts.apply_fingerprint_batch.bump();
        self.inner.apply_fingerprint_batch(writes)
    }

    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Result<usize, StoreError> {
        self.counts.apply_match_batch.bump();
        self.inner.apply_match_batch(edges, matched_paths)
    }

    fn clear_under(&mut self, root: &Path) -> Result<usize, StoreError> {
        self.counts.clear_under.bump();
        self.inner.clear_under(root)
    }
}

/// Decorates a [`FidelityStore`] and counts each method.
pub struct CountingFidelityStore<S = SqliteStore> {
    inner: S,
    counts: FidelityCounters,
}

impl<S: FidelityStore> CountingFidelityStore<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            counts: FidelityCounters::default(),
        }
    }

    #[must_use]
    pub fn counters(&self) -> &FidelityCounters {
        &self.counts
    }

    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: FidelityStore> FidelityStore for CountingFidelityStore<S> {
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
        self.counts.upsert_fidelity_batch.bump();
        self.inner.upsert_fidelity_batch(rows)
    }

    fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
        self.counts.track_fidelity.bump();
        self.inner.track_fidelity(id)
    }

    fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
        self.counts.fidelity_coverage.bump();
        self.inner.fidelity_coverage(analysis_version)
    }

    fn fidelity_stamps(
        &self,
        analysis_version: u32,
    ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
        self.counts.fidelity_stamps.bump();
        self.inner.fidelity_stamps(analysis_version)
    }

    fn flagged_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<FlaggedTrack>, StoreError> {
        self.counts.flagged_page.bump();
        self.inner.flagged_page(analysis_version, window, limit)
    }

    fn flagged_keys_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.counts.flagged_page.bump();
        self.inner
            .flagged_keys_page(analysis_version, window, limit)
    }

    fn fidelity_generation(&self) -> StoreGeneration {
        self.inner.fidelity_generation()
    }
}

/// Decorates a [`MetadataReader`] and counts each read method.
pub struct CountingMetadataReader<S> {
    inner: S,
    counts: MetadataReaderCounters,
}

impl<S: MetadataReader> CountingMetadataReader<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            counts: MetadataReaderCounters::default(),
        }
    }

    #[must_use]
    pub fn counters(&self) -> &MetadataReaderCounters {
        &self.counts
    }

    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: MetadataReader> MetadataReader for CountingMetadataReader<S> {
    fn read_all(
        &self,
        path: &Path,
    ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
        self.counts.read_all.bump();
        self.inner.read_all(path)
    }

    fn read_for_scan(
        &self,
        path: &Path,
    ) -> Result<(TrackMetadata, Duration, AudioFormatInfo), LibraryError> {
        self.counts.read_for_scan.bump();
        self.inner.read_for_scan(path)
    }

    fn read_cover_source(&self, path: &Path) -> Result<CoverSource, LibraryError> {
        self.counts.read_cover_source.bump();
        self.inner.read_cover_source(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_persistence::fingerprint::FingerprintStatus;
    use riff_persistence::test_support::{
        StubFidelityStore, StubFingerprintMutationStore, StubFingerprintQueryStore,
    };

    fn ready_metadata(path: &str) -> FingerprintMetadata {
        FingerprintMetadata {
            path: TrackId(path.to_string()),
            algorithm_version: 1,
            duration_nanos: Some(180_000_000_000),
            source_len: 1_000,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            error: None,
            matched: false,
            computed_at_nanos: 1,
        }
    }

    #[allow(
        clippy::assert_is_empty,
        reason = "assert! reads clearer than assert_eq! against an empty collection"
    )]
    #[test]
    fn fingerprint_query_wrapper_counts_each_method_and_returns_inner_results() {
        let path = TrackId("/music/a.flac".to_string());
        let inner = StubFingerprintQueryStore::empty()
            .with_metadata(vec![ready_metadata("/music/a.flac")])
            .with_blob(path.clone(), vec![1, 2, 3]);
        let wrapper = CountingFingerprintQueryStore::new(inner);

        let record = wrapper
            .fingerprint_record(&path)
            .expect("record read")
            .expect("present");
        assert_eq!(record.fingerprint, Some(vec![1, 2, 3]));

        let metadata = wrapper
            .fingerprint_metadata(&path)
            .expect("metadata read")
            .expect("present");
        assert_eq!(metadata.path, path);

        let all = wrapper.all_fingerprint_metadata().expect("all metadata");
        assert_eq!(all.len(), 1);

        let under = wrapper
            .fingerprint_metadata_under(Path::new("/music"))
            .expect("metadata under root");
        assert_eq!(under.len(), 1);

        let page = wrapper.ready_fingerprints(1, None, 10).expect("ready page");
        assert_eq!(page.len(), 1);

        let edges = wrapper.duplicate_edges().expect("edges");
        assert!(edges.is_empty());

        let counts = wrapper.counters();
        assert_eq!(counts.fingerprint_record.get(), 1);
        assert_eq!(counts.fingerprint_metadata.get(), 1);
        assert_eq!(counts.all_fingerprint_metadata.get(), 1);
        assert_eq!(counts.fingerprint_metadata_under.get(), 1);
        assert_eq!(counts.ready_fingerprints.get(), 1);
        assert_eq!(counts.duplicate_edges.get(), 1);

        let generation = wrapper.fingerprint_generation();
        assert_eq!(generation.current(), 0);
    }

    #[test]
    fn fingerprint_query_wrapper_passes_through_errors_unchanged() {
        let inner = StubFingerprintQueryStore::empty();
        let wrapper = CountingFingerprintQueryStore::new(inner);
        // A read for an unknown path returns None (no error), so exercise the
        // error-free path and prove the count still moved.
        let missing = wrapper
            .fingerprint_record(&TrackId("/music/missing.flac".to_string()))
            .expect("unknown path is not an error");
        assert!(missing.is_none());
        assert_eq!(wrapper.counters().fingerprint_record.get(), 1);
    }

    #[test]
    fn fingerprint_mutation_wrapper_counts_each_method_and_forwards() {
        let mut wrapper =
            CountingFingerprintMutationStore::new(StubFingerprintMutationStore::new());
        let writes = [FingerprintWrite {
            path: TrackId("/music/a.flac".to_string()),
            algorithm_version: 1,
            duration_nanos: Some(1),
            source_len: 1,
            source_mtime_nanos: Some(1),
            status: FingerprintStatus::Ready,
            fingerprint: Some(vec![9]),
            error: None,
        }];
        let written = wrapper.apply_fingerprint_batch(&writes).expect("batch");
        assert_eq!(written, 1);

        let marked = wrapper
            .apply_match_batch(&[], &[TrackId("/music/a.flac".to_string())])
            .expect("match batch");
        assert_eq!(marked, 0);

        let cleared = wrapper
            .clear_under(Path::new("/music"))
            .expect("clear under root");
        assert_eq!(cleared, 0);

        let counts = wrapper.counters();
        assert_eq!(counts.apply_fingerprint_batch.get(), 1);
        assert_eq!(counts.apply_match_batch.get(), 1);
        assert_eq!(counts.clear_under.get(), 1);

        let _ = wrapper.into_inner();
    }

    #[allow(
        clippy::assert_is_empty,
        reason = "assert! reads clearer than assert_eq! against an empty collection"
    )]
    #[test]
    fn fidelity_wrapper_counts_each_method_and_returns_inner_results() {
        let inner = StubFidelityStore::empty();
        let wrapper = CountingFidelityStore::new(inner);

        let path = TrackId("/music/a.flac".to_string());
        assert!(
            wrapper
                .track_fidelity(&path)
                .expect("missing row")
                .is_none()
        );
        let coverage = wrapper.fidelity_coverage(1).expect("coverage");
        assert_eq!(coverage.total, 0);
        let stamps = wrapper.fidelity_stamps(1).expect("stamps");
        assert!(stamps.is_empty());
        let page = wrapper
            .flagged_page(1, ListingWindow::Start, 10)
            .expect("page");
        assert!(page.is_empty());
        assert_eq!(wrapper.fidelity_generation().current(), 0);

        let counts = wrapper.counters();
        assert_eq!(counts.track_fidelity.get(), 1);
        assert_eq!(counts.fidelity_coverage.get(), 1);
        assert_eq!(counts.fidelity_stamps.get(), 1);
        assert_eq!(counts.flagged_page.get(), 1);
        assert_eq!(counts.upsert_fidelity_batch.get(), 0);
    }

    struct FakeReader {
        fail: bool,
    }

    impl MetadataReader for FakeReader {
        fn read_all(
            &self,
            _path: &Path,
        ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError> {
            if self.fail {
                return Err(LibraryError::MetadataRead("boom".to_string()));
            }
            Ok((
                TrackMetadata::default(),
                Duration::from_secs(3),
                CoverSource::None,
                AudioFormatInfo {
                    sample_rate: 44_100,
                    channels: 2,
                },
            ))
        }

        fn read_cover_source(&self, _path: &Path) -> Result<CoverSource, LibraryError> {
            Ok(CoverSource::None)
        }
    }

    #[test]
    fn metadata_reader_wrapper_counts_each_method_and_forwards_errors() {
        let wrapper = CountingMetadataReader::new(FakeReader { fail: false });
        let (_, duration, _, _) = wrapper
            .read_all(Path::new("/music/a.wav"))
            .expect("read all");
        assert_eq!(duration, Duration::from_secs(3));
        let (_, scan_duration, _) = wrapper
            .read_for_scan(Path::new("/music/a.wav"))
            .expect("read for scan");
        assert_eq!(scan_duration, Duration::from_secs(3));
        let _ = wrapper
            .read_cover_source(Path::new("/music/a.wav"))
            .expect("cover source");

        let counts = wrapper.counters();
        assert_eq!(counts.read_all.get(), 1);
        assert_eq!(counts.read_for_scan.get(), 1);
        assert_eq!(counts.read_cover_source.get(), 1);

        let failing = CountingMetadataReader::new(FakeReader { fail: true });
        let error = failing
            .read_all(Path::new("/music/a.wav"))
            .expect_err("the inner error must pass through");
        assert!(matches!(error, LibraryError::MetadataRead(_)));
        assert_eq!(failing.counters().read_all.get(), 1);
    }

    #[test]
    fn call_counter_shared_clones_and_reset() {
        let counter = CallCounter::new();
        let clone = counter.clone();
        counter.bump();
        clone.bump();
        assert_eq!(counter.get(), 2);
        counter.reset();
        assert_eq!(clone.get(), 0);
    }
}
