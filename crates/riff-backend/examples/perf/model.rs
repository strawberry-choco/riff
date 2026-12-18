//! Shared shapes for the perf harness: profiles, the static case registry,
//! run records, and the sample summary rules.

use serde::{Deserialize, Serialize};
use std::time::Instant;

pub const RUN_RECORD_SCHEMA_VERSION: u32 = 1;
pub const HARNESS_VERSION: &str = "1";
pub const FIXTURE_SCHEMA_VERSION: u32 = 1;

const SMOKE_QUERY_TRACKS: [usize; 1] = [2_000];
const CORE_QUERY_TRACKS: [usize; 2] = [100_000, 500_000];
const FULL_QUERY_TRACKS: [usize; 3] = [100_000, 500_000, 1_000_000];

const SCAN_AND_QUERIES: [Suite; 2] = [Suite::Scan, Suite::Queries];
const ALL_SUITES: [Suite; 3] = [Suite::Scan, Suite::Queries, Suite::Metadata];

/// One named dataset size profile. Profiles fix the workload sizes and the
/// number of timed samples; cases keep their identity across profiles
/// because `(id, dataset)` carries the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Smoke,
    Core,
    Full,
}

impl Profile {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "smoke" => Some(Self::Smoke),
            "core" => Some(Self::Core),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smoke => "smoke",
            Self::Core => "core",
            Self::Full => "full",
        }
    }

    pub fn runs(self) -> usize {
        match self {
            Self::Smoke => 1,
            Self::Core => 3,
            Self::Full => 5,
        }
    }

    pub fn scan_files(self) -> usize {
        match self {
            Self::Smoke => 1_000,
            Self::Core | Self::Full => 100_000,
        }
    }

    pub fn query_tracks(self) -> &'static [usize] {
        match self {
            Self::Smoke => &SMOKE_QUERY_TRACKS,
            Self::Core => &CORE_QUERY_TRACKS,
            Self::Full => &FULL_QUERY_TRACKS,
        }
    }

    pub fn metadata_files(self) -> usize {
        match self {
            Self::Smoke => 50,
            Self::Core | Self::Full => 5_000,
        }
    }

    pub fn default_suites(self) -> &'static [Suite] {
        match self {
            Self::Smoke | Self::Core => &SCAN_AND_QUERIES,
            Self::Full => &ALL_SUITES,
        }
    }

    pub fn includes_by_default(self, suite: Suite) -> bool {
        self.default_suites().contains(&suite)
    }
}

/// The three benchmark suites. Each owns fixtures with different shapes, so
/// selecting a suite selects only the fixtures it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suite {
    Scan,
    Queries,
    Metadata,
}

impl Suite {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "scan" => Some(Self::Scan),
            "queries" => Some(Self::Queries),
            "metadata" => Some(Self::Metadata),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::Queries => "queries",
            Self::Metadata => "metadata",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ScanKind {
    WalkOnly,
    ColdEndToEnd,
    WarmEndToEnd,
    Lookup,
    MetadataReads,
    Commit,
}

#[derive(Debug, Clone, Copy)]
pub enum QueryKind {
    FirstReadSidebarCounts,
    FirstReadFlatListing,
    FirstReadTitleListing,
    FirstReadSearchListing,
    FirstReadAlbumListing,
    FirstReadGenreListing,
    FirstReadFolderRoot,
    FirstReadSmartListMostPlayed,
    WarmTrackRows300,
    WarmSidebarCounts,
    StoreTracksPagePathFirst,
    StoreTracksPageTitleFirst,
    StoreTracksPageArtistMid,
    StoreSearchPageCommon,
    StoreLibraryCounts,
    StoreSmartListCounts,
    StoreAllTrackIds,
    StoreArtistAlbums,
    StoreAlbumTracks,
    StoreAlbumsPage,
    StoreGenresPage,
    StoreSubdirsWithAudioRoot,
}

impl QueryKind {
    pub fn is_first_read(self) -> bool {
        matches!(
            self,
            Self::FirstReadSidebarCounts
                | Self::FirstReadFlatListing
                | Self::FirstReadTitleListing
                | Self::FirstReadSearchListing
                | Self::FirstReadAlbumListing
                | Self::FirstReadGenreListing
                | Self::FirstReadFolderRoot
                | Self::FirstReadSmartListMostPlayed
        )
    }

    pub fn is_store(self) -> bool {
        matches!(
            self,
            Self::StoreTracksPagePathFirst
                | Self::StoreTracksPageTitleFirst
                | Self::StoreTracksPageArtistMid
                | Self::StoreSearchPageCommon
                | Self::StoreLibraryCounts
                | Self::StoreSmartListCounts
                | Self::StoreAllTrackIds
                | Self::StoreArtistAlbums
                | Self::StoreAlbumTracks
                | Self::StoreAlbumsPage
                | Self::StoreGenresPage
                | Self::StoreSubdirsWithAudioRoot
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataVariant {
    Untagged,
    TaggedNoArt,
    TaggedArt300k,
}

impl MetadataVariant {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Untagged => "untagged",
            Self::TaggedNoArt => "tagged_no_art",
            Self::TaggedArt300k => "tagged_art_300k",
        }
    }

    pub fn is_tagged(self) -> bool {
        !matches!(self, Self::Untagged)
    }

    pub fn art_bytes(self) -> usize {
        match self {
            Self::TaggedArt300k => 300_000,
            Self::Untagged | Self::TaggedNoArt => 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum MetadataKind {
    Reads,
    ColdScan,
}

#[derive(Debug, Clone, Copy)]
pub enum CaseKind {
    Scan(ScanKind),
    Query(QueryKind),
    Metadata {
        kind: MetadataKind,
        variant: MetadataVariant,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct CaseSpec {
    pub id: &'static str,
    pub group: &'static str,
    pub suite: Suite,
    pub kind: CaseKind,
}

const SCAN_SPECS: [CaseSpec; 6] = [
    CaseSpec {
        id: "scan.walk_only",
        group: "scan",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::WalkOnly),
    },
    CaseSpec {
        id: "scan.cold_end_to_end",
        group: "scan",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::ColdEndToEnd),
    },
    CaseSpec {
        id: "scan.warm_end_to_end",
        group: "scan",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::WarmEndToEnd),
    },
    CaseSpec {
        id: "scan.breakdown.lookup",
        group: "scan.breakdown",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::Lookup),
    },
    CaseSpec {
        id: "scan.breakdown.metadata",
        group: "scan.breakdown",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::MetadataReads),
    },
    CaseSpec {
        id: "scan.breakdown.commit",
        group: "scan.breakdown",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::Commit),
    },
];

const QUERY_SPECS: [CaseSpec; 22] = [
    CaseSpec {
        id: "views.first_read.sidebar_counts",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadSidebarCounts),
    },
    CaseSpec {
        id: "views.first_read.flat_listing",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadFlatListing),
    },
    CaseSpec {
        id: "views.first_read.title_listing",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadTitleListing),
    },
    CaseSpec {
        id: "views.first_read.search_listing",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadSearchListing),
    },
    CaseSpec {
        id: "views.first_read.album_listing",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadAlbumListing),
    },
    CaseSpec {
        id: "views.first_read.genre_listing",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadGenreListing),
    },
    CaseSpec {
        id: "views.first_read.folder_root",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadFolderRoot),
    },
    CaseSpec {
        id: "views.first_read.smart_list_most_played",
        group: "views.first_read",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::FirstReadSmartListMostPlayed),
    },
    CaseSpec {
        id: "views.warm.track_rows_300",
        group: "views.warm",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::WarmTrackRows300),
    },
    CaseSpec {
        id: "views.warm.sidebar_counts",
        group: "views.warm",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::WarmSidebarCounts),
    },
    CaseSpec {
        id: "store.tracks_page.path_first",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreTracksPagePathFirst),
    },
    CaseSpec {
        id: "store.tracks_page.title_first",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreTracksPageTitleFirst),
    },
    CaseSpec {
        id: "store.tracks_page.artist_mid",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreTracksPageArtistMid),
    },
    CaseSpec {
        id: "store.search_page.common",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreSearchPageCommon),
    },
    CaseSpec {
        id: "store.library_counts",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreLibraryCounts),
    },
    CaseSpec {
        id: "store.smart_list_counts",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreSmartListCounts),
    },
    CaseSpec {
        id: "store.all_track_ids",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreAllTrackIds),
    },
    CaseSpec {
        id: "store.artist_albums",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreArtistAlbums),
    },
    CaseSpec {
        id: "store.album_tracks",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreAlbumTracks),
    },
    CaseSpec {
        id: "store.albums_page",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreAlbumsPage),
    },
    CaseSpec {
        id: "store.genres_page",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreGenresPage),
    },
    CaseSpec {
        id: "store.subdirs_with_audio_root",
        group: "store",
        suite: Suite::Queries,
        kind: CaseKind::Query(QueryKind::StoreSubdirsWithAudioRoot),
    },
];

const METADATA_SPECS: [CaseSpec; 6] = [
    CaseSpec {
        id: "metadata.reads.untagged",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::Reads,
            variant: MetadataVariant::Untagged,
        },
    },
    CaseSpec {
        id: "metadata.reads.tagged_no_art",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::Reads,
            variant: MetadataVariant::TaggedNoArt,
        },
    },
    CaseSpec {
        id: "metadata.reads.tagged_art_300k",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::Reads,
            variant: MetadataVariant::TaggedArt300k,
        },
    },
    CaseSpec {
        id: "scan.cold.untagged",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::ColdScan,
            variant: MetadataVariant::Untagged,
        },
    },
    CaseSpec {
        id: "scan.cold.tagged_no_art",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::ColdScan,
            variant: MetadataVariant::TaggedNoArt,
        },
    },
    CaseSpec {
        id: "scan.cold.tagged_art_300k",
        group: "metadata",
        suite: Suite::Metadata,
        kind: CaseKind::Metadata {
            kind: MetadataKind::ColdScan,
            variant: MetadataVariant::TaggedArt300k,
        },
    },
];

/// One executable case after a profile resolved its dataset.
#[derive(Debug, Clone)]
pub struct Case {
    pub id: &'static str,
    pub group: &'static str,
    pub suite: Suite,
    pub dataset: String,
    pub tier: &'static str,
    pub kind: CaseKind,
}

impl Case {
    fn from_spec(spec: CaseSpec, dataset: String, tier: &'static str) -> Self {
        Self {
            id: spec.id,
            group: spec.group,
            suite: spec.suite,
            dataset,
            tier,
            kind: spec.kind,
        }
    }
}

fn tier_for(spec: CaseSpec, profile: Profile) -> &'static str {
    if profile.includes_by_default(spec.suite) {
        "default"
    } else {
        "explicit"
    }
}

/// The full registry for one profile, in stable run order.
pub fn cases_for(profile: Profile) -> Vec<Case> {
    let scan_dataset = format!("files={}", profile.scan_files());
    let mut cases: Vec<Case> = SCAN_SPECS
        .iter()
        .map(|spec| Case::from_spec(*spec, scan_dataset.clone(), tier_for(*spec, profile)))
        .collect();
    for &tracks in profile.query_tracks() {
        let dataset = format!("tracks={tracks}");
        for spec in QUERY_SPECS {
            cases.push(Case::from_spec(
                spec,
                dataset.clone(),
                tier_for(spec, profile),
            ));
        }
    }
    let metadata_dataset_prefix = format!("files={},tags=", profile.metadata_files());
    for spec in METADATA_SPECS {
        let CaseKind::Metadata { variant, .. } = spec.kind else {
            unreachable!("metadata registry holds only metadata kinds");
        };
        let dataset = format!("{metadata_dataset_prefix}{}", variant.as_str());
        cases.push(Case::from_spec(spec, dataset, tier_for(spec, profile)));
    }
    cases
}

/// Nanosecond summary of one case's timed samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub median: u64,
    pub min: u64,
    pub max: u64,
    pub mean: u64,
}

pub fn summarize(samples: &[u64]) -> Option<Summary> {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let min = *sorted.first()?;
    let max = *sorted.last()?;
    let len = sorted.len();
    let median = if len % 2 == 1 {
        sorted[len / 2]
    } else {
        let low = u128::from(sorted[len / 2 - 1]);
        let high = u128::from(sorted[len / 2]);
        u64::try_from(u128::midpoint(low, high)).unwrap_or(u64::MAX)
    };
    let total: u128 = sorted.iter().map(|&sample| u128::from(sample)).sum();
    let mean = u64::try_from(total / len as u128).unwrap_or(u64::MAX);
    Some(Summary {
        median,
        min,
        max,
        mean,
    })
}

/// One case's measured answer, stored in a run record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Measurement {
    pub id: String,
    pub group: String,
    pub dataset: String,
    pub samples_ns: Vec<u64>,
    pub median_ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub mean_ns: u64,
    pub errors: usize,
    pub verified: bool,
    pub work: Option<u64>,
    pub work_unit: Option<String>,
    pub notes: String,
}

impl Measurement {
    pub fn from_samples(
        case: &Case,
        samples: Vec<u64>,
        errors: usize,
        expected_runs: usize,
        work: Option<u64>,
        work_unit: Option<&str>,
        notes: impl Into<String>,
    ) -> Self {
        let summary = summarize(&samples).unwrap_or(Summary {
            median: 0,
            min: 0,
            max: 0,
            mean: 0,
        });
        Self {
            id: case.id.to_string(),
            group: case.group.to_string(),
            dataset: case.dataset.clone(),
            verified: errors == 0 && samples.len() == expected_runs,
            samples_ns: samples,
            median_ns: summary.median,
            min_ns: summary.min,
            max_ns: summary.max,
            mean_ns: summary.mean,
            errors,
            work,
            work_unit: work_unit.map(str::to_string),
            notes: notes.into(),
        }
    }

    /// A row is usable only when every trial passed its own verification.
    pub fn is_valid(&self) -> bool {
        self.verified && self.errors == 0 && !self.samples_ns.is_empty()
    }
}

/// Run a case's timed trial `expected_runs` times. A failed trial increments
/// the error count and contributes no sample, so nothing is silently dropped.
pub fn measure_case(
    case: &Case,
    expected_runs: usize,
    work: Option<u64>,
    work_unit: Option<&str>,
    notes: &str,
    mut trial: impl FnMut() -> Result<(), String>,
) -> Measurement {
    let mut samples = Vec::with_capacity(expected_runs);
    let mut errors = 0usize;
    for _ in 0..expected_runs {
        let start = Instant::now();
        let result = trial();
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        match result {
            Ok(()) => samples.push(elapsed_ns),
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    Measurement::from_samples(case, samples, errors, expected_runs, work, work_unit, notes)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Environment {
    pub os: String,
    pub arch: String,
    pub logical_cpus: usize,
    pub rustc_version: Option<String>,
    pub git_commit: Option<String>,
    pub git_dirty: Option<bool>,
    pub debug_build: bool,
    pub target: Option<String>,
}

/// The durable result of one run. All comparability inputs live here, not in
/// prose printed beside the numbers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub schema_version: u32,
    pub harness_version: String,
    pub created_unix_secs: u64,
    pub profile: String,
    pub suites: Vec<String>,
    pub filter: Option<String>,
    pub environment: Environment,
    pub fixture_schema: u32,
    pub measurements: Vec<Measurement>,
}

pub fn format_ms(nanoseconds: u64) -> String {
    format!(
        "{}.{:03}",
        nanoseconds / 1_000_000,
        (nanoseconds % 1_000_000) / 1_000
    )
}

pub fn print_measurement_table(measurements: &[Measurement]) {
    println!(
        "{:<18} {:<38} {:<34} {:>3} {:>12} {:>12} {:>12} {:>6} {:<8}",
        "group", "case", "dataset", "n", "median_ms", "min_ms", "max_ms", "errors", "verified"
    );
    for measurement in measurements {
        println!(
            "{:<18} {:<38} {:<34} {:>3} {:>12} {:>12} {:>12} {:>6} {:<8}",
            measurement.group,
            measurement.id,
            measurement.dataset,
            measurement.samples_ns.len(),
            format_ms(measurement.median_ns),
            format_ms(measurement.min_ns),
            format_ms(measurement.max_ns),
            measurement.errors,
            measurement.verified
        );
    }
}

pub fn print_case_list(cases: &[Case], profile: Profile) {
    println!(
        "profile {}: runs={} scan_files={} query_tracks={:?} metadata_files={}",
        profile.as_str(),
        profile.runs(),
        profile.scan_files(),
        profile.query_tracks(),
        profile.metadata_files()
    );
    println!(
        "{:<38} {:<18} {:<34} {:<9} {:<8}",
        "case", "group", "dataset", "suite", "tier"
    );
    for case in cases {
        println!(
            "{:<38} {:<18} {:<34} {:<9} {:<8}",
            case.id,
            case.group,
            case.dataset,
            case.suite.as_str(),
            case.tier
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_uses_median_min_max_and_rounded_mean() {
        let summary = summarize(&[300, 100, 200]).expect("samples");
        assert_eq!(
            summary,
            Summary {
                median: 200,
                min: 100,
                max: 300,
                mean: 200,
            }
        );

        let even = summarize(&[100, 201]).expect("samples");
        assert_eq!(even.median, 150);
        assert_eq!(even.mean, 150);

        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn case_ids_are_unique_and_carry_their_dataset_size() {
        let cases = cases_for(Profile::Smoke);
        let mut ids = std::collections::BTreeSet::new();
        for case in &cases {
            assert!(ids.insert(case.id), "duplicate case id {}", case.id);
            assert!(case.dataset.contains('='), "{} has no dataset", case.id);
        }
        assert!(cases.iter().any(|case| case.dataset == "files=1000"));
        assert!(cases.iter().any(|case| case.dataset == "tracks=2000"));
    }
}
