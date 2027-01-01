//! Shared shapes for the perf harness: profiles, the static case registry,
//! run records, and the sample summary rules.

use serde::{Deserialize, Serialize};
use std::time::Instant;

pub const RUN_RECORD_SCHEMA_VERSION: u32 = 3;
pub const HARNESS_VERSION: &str = "3";
pub const FIXTURE_SCHEMA_VERSION: u32 = 1;

const SMOKE_QUERY_TRACKS: [usize; 1] = [2_000];
const CORE_QUERY_TRACKS: [usize; 2] = [100_000, 500_000];
const FULL_QUERY_TRACKS: [usize; 3] = [100_000, 500_000, 1_000_000];

const SCAN_AND_QUERIES: [Suite; 2] = [Suite::Scan, Suite::Queries];
const ALL_SUITES: [Suite; 3] = [Suite::Scan, Suite::Queries, Suite::Metadata];
const SMOKE_FINGERPRINT_TRACKS: [usize; 1] = [2_000];
const CORE_FINGERPRINT_TRACKS: [usize; 2] = [10_000, 50_000];
const SMOKE_DUPLICATES_TRACKS: [usize; 1] = [2_000];
const CORE_DUPLICATES_TRACKS: [usize; 2] = [10_000, 50_000];
const SMOKE_FIDELITY_TRACKS: [usize; 1] = [2_000];
const CORE_FIDELITY_TRACKS: [usize; 2] = [10_000, 50_000];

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

    /// The new scan cases' dataset sizes: `scan.parallel_roots` is
    /// `roots=2,files=50000` and `scan.metadata_refresh` is `files=50000` at
    /// core/full (smoke `files=1000`). Kept apart from [`Self::scan_files`]
    /// so the six original scan cases keep their `files=100000` dataset.
    pub fn new_scan_files(self) -> usize {
        match self {
            Self::Smoke => 1_000,
            Self::Core | Self::Full => 50_000,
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

    /// The fingerprint storage dataset sizes. Smoke keeps the storage case
    /// tiny so a smoke run only checks the harness; core/full record the
    /// spec's 10,000 and 50,000 Track sizes.
    pub fn fingerprint_tracks(self) -> &'static [usize] {
        match self {
            Self::Smoke => &SMOKE_FINGERPRINT_TRACKS,
            Self::Core | Self::Full => &CORE_FINGERPRINT_TRACKS,
        }
    }

    /// The `fingerprint.pass` dataset sizes: 100 Tracks at smoke, 500 at
    /// core/full.
    pub fn fingerprint_pass_tracks(self) -> usize {
        match self {
            Self::Smoke => 100,
            Self::Core | Self::Full => 500,
        }
    }

    /// The duplicates matching and projection dataset sizes.
    pub fn duplicates_tracks(self) -> &'static [usize] {
        match self {
            Self::Smoke => &SMOKE_DUPLICATES_TRACKS,
            Self::Core | Self::Full => &CORE_DUPLICATES_TRACKS,
        }
    }

    /// The Fidelity Pass, views, and storage dataset sizes.
    pub fn fidelity_tracks(self) -> &'static [usize] {
        match self {
            Self::Smoke => &SMOKE_FIDELITY_TRACKS,
            Self::Core | Self::Full => &CORE_FIDELITY_TRACKS,
        }
    }

    pub fn fidelity_pass_tracks(self) -> usize {
        match self {
            Self::Smoke => 100,
            Self::Core | Self::Full => 500,
        }
    }

    pub fn fidelity_analyze_rounds(self) -> usize {
        match self {
            Self::Smoke => 2,
            Self::Core | Self::Full => 8,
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

/// The benchmark suites. Each owns fixtures with different shapes, so
/// selecting a suite selects only the fixtures it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suite {
    Scan,
    Queries,
    Metadata,
    Fingerprint,
    Duplicates,
    Fidelity,
}

impl Suite {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "scan" => Some(Self::Scan),
            "queries" => Some(Self::Queries),
            "metadata" => Some(Self::Metadata),
            "fingerprint" => Some(Self::Fingerprint),
            "duplicates" => Some(Self::Duplicates),
            "fidelity" => Some(Self::Fidelity),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scan => "scan",
            Self::Queries => "queries",
            Self::Metadata => "metadata",
            Self::Fingerprint => "fingerprint",
            Self::Duplicates => "duplicates",
            Self::Fidelity => "fidelity",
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
    ParallelRoots,
    MetadataRefresh,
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
pub enum FingerprintKind {
    Extract,
    ExtractLong,
    Pass { tracks: usize },
    Storage { tracks: usize },
}

#[derive(Debug, Clone, Copy)]
pub enum DuplicatesKind {
    Match { tracks: usize },
    Views { tracks: usize },
    Clear { tracks: usize },
    ViewsScoped { tracks: usize },
    ViewsDense { tracks: usize, groups: usize },
}

#[derive(Debug, Clone, Copy)]
pub enum FidelityKind {
    Analyze { rounds: usize },
    AnalyzeLong,
    Pass { tracks: usize },
    ViewsFirstRead { tracks: usize },
    ViewsFlagged { tracks: usize },
    Inspect,
    Storage { tracks: usize },
}

#[derive(Debug, Clone, Copy)]
pub enum CaseKind {
    Scan(ScanKind),
    Query(QueryKind),
    Metadata {
        kind: MetadataKind,
        variant: MetadataVariant,
    },
    Fingerprint(FingerprintKind),
    Duplicates(DuplicatesKind),
    Fidelity(FidelityKind),
}

#[derive(Debug, Clone, Copy)]
pub struct CaseSpec {
    pub id: &'static str,
    pub group: &'static str,
    pub suite: Suite,
    pub kind: CaseKind,
}

const SCAN_SPECS: [CaseSpec; 8] = [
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
    CaseSpec {
        id: "scan.parallel_roots",
        group: "scan",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::ParallelRoots),
    },
    CaseSpec {
        id: "scan.metadata_refresh",
        group: "scan",
        suite: Suite::Scan,
        kind: CaseKind::Scan(ScanKind::MetadataRefresh),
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

const FINGERPRINT_SPECS: [CaseSpec; 4] = [
    CaseSpec {
        id: "fingerprint.extract",
        group: "fingerprint",
        suite: Suite::Fingerprint,
        kind: CaseKind::Fingerprint(FingerprintKind::Extract),
    },
    CaseSpec {
        id: "fingerprint.extract.long",
        group: "fingerprint",
        suite: Suite::Fingerprint,
        kind: CaseKind::Fingerprint(FingerprintKind::ExtractLong),
    },
    CaseSpec {
        id: "fingerprint.pass",
        group: "fingerprint",
        suite: Suite::Fingerprint,
        kind: CaseKind::Fingerprint(FingerprintKind::Pass { tracks: 0 }),
    },
    CaseSpec {
        id: "fingerprint.storage",
        group: "fingerprint",
        suite: Suite::Fingerprint,
        kind: CaseKind::Fingerprint(FingerprintKind::Storage { tracks: 0 }),
    },
];

const DUPLICATES_SPECS: [CaseSpec; 5] = [
    CaseSpec {
        id: "duplicates.match",
        group: "duplicates",
        suite: Suite::Duplicates,
        kind: CaseKind::Duplicates(DuplicatesKind::Match { tracks: 0 }),
    },
    CaseSpec {
        id: "duplicates.views.first_read",
        group: "duplicates",
        suite: Suite::Duplicates,
        kind: CaseKind::Duplicates(DuplicatesKind::Views { tracks: 0 }),
    },
    CaseSpec {
        id: "duplicates.clear",
        group: "duplicates",
        suite: Suite::Duplicates,
        kind: CaseKind::Duplicates(DuplicatesKind::Clear { tracks: 0 }),
    },
    CaseSpec {
        id: "duplicates.views.scoped",
        group: "duplicates",
        suite: Suite::Duplicates,
        kind: CaseKind::Duplicates(DuplicatesKind::ViewsScoped { tracks: 0 }),
    },
    CaseSpec {
        id: "duplicates.views.dense_groups",
        group: "duplicates",
        suite: Suite::Duplicates,
        kind: CaseKind::Duplicates(DuplicatesKind::ViewsDense {
            tracks: 0,
            groups: 0,
        }),
    },
];

const FIDELITY_SPECS: [CaseSpec; 7] = [
    CaseSpec {
        id: "fidelity.analyze",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::Analyze { rounds: 0 }),
    },
    CaseSpec {
        id: "fidelity.analyze.long",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::AnalyzeLong),
    },
    CaseSpec {
        id: "fidelity.pass",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::Pass { tracks: 0 }),
    },
    CaseSpec {
        id: "fidelity.views.first_read",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::ViewsFirstRead { tracks: 0 }),
    },
    CaseSpec {
        id: "fidelity.views.flagged",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::ViewsFlagged { tracks: 0 }),
    },
    CaseSpec {
        id: "fidelity.inspect",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::Inspect),
    },
    CaseSpec {
        id: "fidelity.storage",
        group: "fidelity",
        suite: Suite::Fidelity,
        kind: CaseKind::Fidelity(FidelityKind::Storage { tracks: 0 }),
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
    cases_for_query_tracks(profile, profile.query_tracks())
}

/// The registry for one profile with explicit query dataset sizes.
#[allow(clippy::too_many_lines)]
pub fn cases_for_query_tracks(profile: Profile, query_tracks: &[usize]) -> Vec<Case> {
    let scan_dataset = format!("files={}", profile.scan_files());
    let new_scan_files = profile.new_scan_files();
    let mut cases: Vec<Case> = Vec::new();
    for spec in SCAN_SPECS {
        let dataset = match spec.kind {
            CaseKind::Scan(ScanKind::ParallelRoots) => {
                format!("roots=2,files={new_scan_files}")
            }
            CaseKind::Scan(ScanKind::MetadataRefresh) => {
                format!("files={new_scan_files}")
            }
            _ => scan_dataset.clone(),
        };
        cases.push(Case::from_spec(spec, dataset, tier_for(spec, profile)));
    }
    for &tracks in query_tracks {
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
    for spec in FINGERPRINT_SPECS {
        let CaseKind::Fingerprint(kind) = spec.kind else {
            unreachable!("fingerprint registry holds only fingerprint kinds");
        };
        match kind {
            FingerprintKind::Extract => {
                let dataset = format!(
                    "tracks={},formats=flac,mp3,aac,rounds={}",
                    crate::fingerprint::EXTRACT_SOURCES.len(),
                    crate::fingerprint::EXTRACT_ROUNDS
                );
                cases.push(Case::from_spec(spec, dataset, tier_for(spec, profile)));
            }
            FingerprintKind::ExtractLong => {
                cases.push(Case::from_spec(
                    spec,
                    format!(
                        "tracks=1,seconds={},rounds={}",
                        crate::fingerprint::THREE_MINUTE_SECONDS,
                        crate::fingerprint::EXTRACT_LONG_ROUNDS
                    ),
                    tier_for(spec, profile),
                ));
            }
            FingerprintKind::Pass { .. } => {
                let tracks = profile.fingerprint_pass_tracks();
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Fingerprint(FingerprintKind::Pass { tracks }),
                        ..spec
                    },
                    format!("tracks={tracks}"),
                    tier_for(spec, profile),
                ));
            }
            FingerprintKind::Storage { .. } => {
                for &tracks in profile.fingerprint_tracks() {
                    cases.push(Case::from_spec(
                        CaseSpec {
                            kind: CaseKind::Fingerprint(FingerprintKind::Storage { tracks }),
                            ..spec
                        },
                        format!("tracks={tracks}"),
                        tier_for(spec, profile),
                    ));
                }
            }
        }
    }
    for spec in FIDELITY_SPECS {
        let CaseKind::Fidelity(kind) = spec.kind else {
            unreachable!("fidelity registry holds only fidelity kinds");
        };
        match kind {
            FidelityKind::Analyze { .. } => {
                let rounds = profile.fidelity_analyze_rounds();
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Fidelity(FidelityKind::Analyze { rounds }),
                        ..spec
                    },
                    format!("tracks=3,formats=flac,alac,rounds={rounds}"),
                    tier_for(spec, profile),
                ));
            }
            FidelityKind::AnalyzeLong | FidelityKind::Inspect => {
                let id = if matches!(kind, FidelityKind::AnalyzeLong) {
                    "fidelity.analyze.long"
                } else {
                    "fidelity.inspect"
                };
                let _ = id;
                cases.push(Case::from_spec(
                    spec,
                    "tracks=1,seconds=180,rounds=3".to_string(),
                    tier_for(spec, profile),
                ));
            }
            FidelityKind::Pass { .. } => {
                let tracks = profile.fidelity_pass_tracks();
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Fidelity(FidelityKind::Pass { tracks }),
                        ..spec
                    },
                    format!("tracks={tracks}"),
                    tier_for(spec, profile),
                ));
            }
            FidelityKind::ViewsFirstRead { .. }
            | FidelityKind::ViewsFlagged { .. }
            | FidelityKind::Storage { .. } => {
                for &tracks in profile.fidelity_tracks() {
                    let kind = match kind {
                        FidelityKind::ViewsFirstRead { .. } => {
                            FidelityKind::ViewsFirstRead { tracks }
                        }
                        FidelityKind::ViewsFlagged { .. } => FidelityKind::ViewsFlagged { tracks },
                        FidelityKind::Storage { .. } => FidelityKind::Storage { tracks },
                        _ => unreachable!("handled above"),
                    };
                    cases.push(Case::from_spec(
                        CaseSpec {
                            kind: CaseKind::Fidelity(kind),
                            ..spec
                        },
                        format!("tracks={tracks}"),
                        tier_for(spec, profile),
                    ));
                }
            }
        }
    }
    for spec in DUPLICATES_SPECS {
        let CaseKind::Duplicates(kind) = spec.kind else {
            unreachable!("duplicates registry holds only duplicate kinds");
        };
        match kind {
            DuplicatesKind::Clear { .. } => {
                let tracks = match profile {
                    Profile::Smoke => 2_000,
                    Profile::Core | Profile::Full => 10_000,
                };
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Duplicates(DuplicatesKind::Clear { tracks }),
                        ..spec
                    },
                    format!("tracks={tracks}"),
                    tier_for(spec, profile),
                ));
            }
            DuplicatesKind::ViewsScoped { .. } => {
                let tracks = match profile {
                    Profile::Smoke => 2_000,
                    Profile::Core | Profile::Full => 50_000,
                };
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Duplicates(DuplicatesKind::ViewsScoped { tracks }),
                        ..spec
                    },
                    format!("tracks={tracks},roots=2,scope=root"),
                    tier_for(spec, profile),
                ));
            }
            DuplicatesKind::ViewsDense { .. } => {
                let (tracks, groups) = match profile {
                    Profile::Smoke => (2_000, 20),
                    Profile::Core | Profile::Full => (10_000, 100),
                };
                cases.push(Case::from_spec(
                    CaseSpec {
                        kind: CaseKind::Duplicates(DuplicatesKind::ViewsDense { tracks, groups }),
                        ..spec
                    },
                    format!("tracks={tracks},groups={groups},group_size=20"),
                    tier_for(spec, profile),
                ));
            }
            DuplicatesKind::Match { .. } | DuplicatesKind::Views { .. } => {
                for &tracks in profile.duplicates_tracks() {
                    let kind = match kind {
                        DuplicatesKind::Match { .. } => DuplicatesKind::Match { tracks },
                        DuplicatesKind::Views { .. } => DuplicatesKind::Views { tracks },
                        DuplicatesKind::Clear { .. }
                        | DuplicatesKind::ViewsScoped { .. }
                        | DuplicatesKind::ViewsDense { .. } => unreachable!("handled above"),
                    };
                    cases.push(Case::from_spec(
                        CaseSpec {
                            kind: CaseKind::Duplicates(kind),
                            ..spec
                        },
                        format!("tracks={tracks}"),
                        tier_for(spec, profile),
                    ));
                }
            }
        }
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

/// Process-wide resource use for one run. The operating system maintains the
/// peaks, so no sampler thread is needed.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ProcessResources {
    pub wall_ns: u64,
    pub cpu_ns: u64,
    pub peak_working_set_bytes: Option<u64>,
    pub peak_commit_bytes: Option<u64>,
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
    /// On-disk size of the result store for scan cases, or of the store the
    /// case reads for query cases. Absent when the case writes no store.
    #[serde(default)]
    pub result_bytes: Option<u64>,
    /// Blocking candidate pairs proposed by `duplicates.match`; absent for
    /// every other case.
    #[serde(default)]
    pub candidate_pairs: Option<u64>,
    /// Candidate pairs verified and committed by `duplicates.match`; absent
    /// for every other case.
    #[serde(default)]
    pub verified_pairs: Option<u64>,
    /// Store read calls issued by `duplicates.match` (BLOB-free metadata and
    /// edge reads, `ready_fingerprints` pages, and point record reads); absent
    /// for every other case.
    #[serde(default)]
    pub sqlite_reads: Option<u64>,
    /// Peak process working set observed during the `duplicates.match` trial;
    /// absent for every other case.
    #[serde(default)]
    pub peak_rss_bytes: Option<u64>,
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
            result_bytes: None,
            candidate_pairs: None,
            verified_pairs: None,
            sqlite_reads: None,
            peak_rss_bytes: None,
        }
    }

    /// Attach the on-disk result size measured by this case.
    #[must_use]
    pub fn with_result_bytes(mut self, bytes: u64) -> Self {
        self.result_bytes = Some(bytes);
        self
    }

    /// Attach the `duplicates.match` counters and peak RSS measured by this
    /// case.
    #[must_use]
    pub fn with_duplicate_metrics(
        mut self,
        candidate_pairs: u64,
        verified_pairs: u64,
        sqlite_reads: u64,
        peak_rss_bytes: Option<u64>,
    ) -> Self {
        self.candidate_pairs = Some(candidate_pairs);
        self.verified_pairs = Some(verified_pairs);
        self.sqlite_reads = Some(sqlite_reads);
        self.peak_rss_bytes = peak_rss_bytes;
        self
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
    #[serde(default)]
    pub process: ProcessResources,
}

pub fn format_ms(nanoseconds: u64) -> String {
    format!(
        "{}.{:03}",
        nanoseconds / 1_000_000,
        (nanoseconds % 1_000_000) / 1_000
    )
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2}G", value / GIB)
    } else if value >= MIB {
        format!("{:.1}M", value / MIB)
    } else if value >= KIB {
        format!("{:.1}K", value / KIB)
    } else {
        format!("{bytes}B")
    }
}

pub fn print_measurement_table(measurements: &[Measurement]) {
    println!(
        "{:<18} {:<38} {:<34} {:>3} {:>12} {:>12} {:>12} {:>10} {:>6} {:<8}",
        "group",
        "case",
        "dataset",
        "n",
        "median_ms",
        "min_ms",
        "max_ms",
        "result",
        "errors",
        "verified"
    );
    for measurement in measurements {
        let result = measurement
            .result_bytes
            .map_or_else(|| "-".to_string(), format_bytes);
        println!(
            "{:<18} {:<38} {:<34} {:>3} {:>12} {:>12} {:>12} {:>10} {:>6} {:<8}",
            measurement.group,
            measurement.id,
            measurement.dataset,
            measurement.samples_ns.len(),
            format_ms(measurement.median_ns),
            format_ms(measurement.min_ns),
            format_ms(measurement.max_ns),
            result,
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
    fn formats_result_sizes() {
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(1536), "1.5K");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0M");
    }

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
