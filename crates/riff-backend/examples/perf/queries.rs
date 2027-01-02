//! The query suite: real `SessionViews` over the real `SQLite` Application
//! Store, plus the store-level reads behind them.

use crate::fixture::{
    ALBUMS_PER_ARTIST, LIBRARY_ROOT, TRACKS_PER_ALBUM, Workspace, database_bytes, expected_albums,
    expected_artists, expected_genres, open_store,
};
use crate::model::{Case, CaseKind, Measurement, QueryKind, measure_case};
use riff_backend::app::state::TrackSort;
use riff_backend::app::views::{SessionViews, SidebarCounts};
use riff_infra::store::SqliteStore;
use riff_persistence::store::{
    LibraryCounts, LibraryQueryStore, ListingWindow, Page, PlaylistStore, SortDirection,
    TrackListOrder,
};
use riff_persistence::track::{Album, GenreCount, SmartPlaylistKind, TrackId};
use std::path::PathBuf;

const SEARCH_QUERY: &str = "artist 0000";
const SEARCH_HITS: usize = 200;
const WARM_ROWS: usize = 300;
const WARM_SIDEBAR_CALLS: usize = 1_000;
const FIRST_READ_NOTES: &str =
    "fresh SessionViews per sample; SQLite and OS page caches are warm, not cold";
const WARM_NOTES: &str = "one SessionViews warmed before samples; the first sample may fill remaining projection windows";

struct Expectations {
    tracks: usize,
    artists: usize,
    albums: usize,
    genres: usize,
    root: PathBuf,
}

impl Expectations {
    fn new(tracks: usize) -> Self {
        Self {
            tracks,
            artists: expected_artists(tracks),
            albums: expected_albums(tracks),
            genres: expected_genres(),
            root: PathBuf::from(LIBRARY_ROOT),
        }
    }
}

fn new_views(store: &SqliteStore) -> SessionViews {
    SessionViews::new(
        Box::new(store.clone()) as Box<dyn LibraryQueryStore>,
        Box::new(store.clone()) as Box<dyn PlaylistStore>,
        Box::new(store.clone()) as Box<dyn riff_backend::app::store::FingerprintQueryStore>,
        Box::new(store.clone()) as Box<dyn riff_backend::app::store::FidelityStore>,
    )
}

fn check_total(total: usize, expected: usize, label: &str) -> Result<(), String> {
    if total == expected {
        Ok(())
    } else {
        Err(format!(
            "{label} returned total {total}, expected {expected}"
        ))
    }
}

fn check_rows(rows: usize, expected: usize, label: &str) -> Result<(), String> {
    if rows == expected {
        Ok(())
    } else {
        Err(format!("{label} returned {rows} rows, expected {expected}"))
    }
}

fn check_sidebar(counts: &SidebarCounts, expectations: &Expectations) -> Result<(), String> {
    if counts.tracks != expectations.tracks
        || counts.artists != expectations.artists
        || counts.albums != expectations.albums
        || counts.genres != expectations.genres
        || counts.folder_roots != 1
        || counts.smart_lists.len() != SmartPlaylistKind::ALL.len()
        || !counts.playlists.is_empty()
    {
        return Err(format!(
            "sidebar counts disagree: tracks={} artists={} albums={} genres={} roots={} smart={} playlists={}",
            counts.tracks,
            counts.artists,
            counts.albums,
            counts.genres,
            counts.folder_roots,
            counts.smart_lists.len(),
            counts.playlists.len()
        ));
    }
    Ok(())
}

fn check_library_counts(counts: &LibraryCounts, expectations: &Expectations) -> Result<(), String> {
    if counts.tracks != expectations.tracks
        || counts.artists != expectations.artists
        || counts.albums != expectations.albums
        || counts.genres != expectations.genres
    {
        return Err(format!(
            "library counts disagree: tracks={} artists={} albums={} genres={}",
            counts.tracks, counts.artists, counts.albums, counts.genres
        ));
    }
    Ok(())
}

fn first_read_trial(
    kind: QueryKind,
    store: &SqliteStore,
    expectations: &Expectations,
) -> Result<(), String> {
    let mut views = new_views(store);
    match kind {
        QueryKind::FirstReadSidebarCounts => {
            let counts = views.sidebar_counts(1);
            check_sidebar(&counts, expectations)
        }
        QueryKind::FirstReadFlatListing => {
            let total = views.track_count("", TrackSort::NumberAsc);
            check_total(total, expectations.tracks, "flat track_count")?;
            views
                .track_row("", TrackSort::NumberAsc, 0)
                .map(|_| ())
                .ok_or_else(|| "flat track_row(0) was None".to_string())
        }
        QueryKind::FirstReadTitleListing => {
            let total = views.track_count("", TrackSort::TitleAsc);
            check_total(total, expectations.tracks, "title track_count")?;
            views
                .track_row("", TrackSort::TitleAsc, 0)
                .map(|_| ())
                .ok_or_else(|| "title track_row(0) was None".to_string())
        }
        QueryKind::FirstReadSearchListing => {
            let total = views.track_count(SEARCH_QUERY, TrackSort::TitleAsc);
            check_total(total, SEARCH_HITS, "search track_count")?;
            views
                .track_row(SEARCH_QUERY, TrackSort::TitleAsc, 0)
                .map(|_| ())
                .ok_or_else(|| "search track_row(0) was None".to_string())
        }
        QueryKind::FirstReadAlbumListing => {
            let total = views.album_count(SortDirection::Ascending);
            check_total(total, expectations.albums, "album_count")?;
            views
                .album_row(SortDirection::Ascending, 0)
                .map(|_| ())
                .ok_or_else(|| "album_row(0) was None".to_string())
        }
        QueryKind::FirstReadGenreListing => {
            let total = views.genre_count(SortDirection::Ascending);
            check_total(total, expectations.genres, "genre_count")?;
            views
                .genre_row(SortDirection::Ascending, 0)
                .map(|_| ())
                .ok_or_else(|| "genre_row(0) was None".to_string())
        }
        QueryKind::FirstReadFolderRoot => {
            let children = views.folder_children(&expectations.root);
            check_rows(
                children.len(),
                expectations.artists,
                "folder_children(root)",
            )?;
            if children
                .iter()
                .any(|path| !path.starts_with(&expectations.root))
            {
                return Err("folder_children(root) produced a path outside the root".to_string());
            }
            Ok(())
        }
        QueryKind::FirstReadSmartListMostPlayed => {
            let tracks = views.smart_list(SmartPlaylistKind::MostPlayed, 50);
            if tracks.len() > 50 {
                return Err(format!(
                    "MostPlayed returned {} tracks, limit 50",
                    tracks.len()
                ));
            }
            if tracks.iter().any(|track| track.play_count == 0) {
                return Err("MostPlayed returned an unplayed track".to_string());
            }
            Ok(())
        }
        QueryKind::WarmTrackRows300
        | QueryKind::WarmSidebarCounts
        | QueryKind::StoreTracksPagePathFirst
        | QueryKind::StoreTracksPageTitleFirst
        | QueryKind::StoreTracksPageArtistMid
        | QueryKind::StoreSearchPageCommon
        | QueryKind::StoreLibraryCounts
        | QueryKind::StoreSmartListCounts
        | QueryKind::StoreAllTrackIds
        | QueryKind::StoreArtistAlbums
        | QueryKind::StoreAlbumTracks
        | QueryKind::StoreAlbumsPage
        | QueryKind::StoreGenresPage
        | QueryKind::StoreSubdirsWithAudioRoot => Err(format!("{kind:?} is not a first-read case")),
    }
}

#[allow(clippy::too_many_lines)]
fn store_trial(
    kind: QueryKind,
    store: &SqliteStore,
    expectations: &Expectations,
    mid_anchor: Option<&TrackId>,
) -> Result<(), String> {
    match kind {
        QueryKind::StoreTracksPagePathFirst => {
            let page = store
                .tracks_anchor_page(TrackListOrder::PathAsc, ListingWindow::Start, 50)
                .map_err(|error| format!("tracks_anchor_page(path) failed: {error}"))?;
            check_total(
                page.total(),
                expectations.tracks,
                "tracks_anchor_page(path)",
            )?;
            check_rows(page.rows().len(), 50, "tracks_anchor_page(path)")
        }
        QueryKind::StoreTracksPageTitleFirst => {
            let page = store
                .tracks_anchor_page(TrackListOrder::TitleAsc, ListingWindow::Start, 50)
                .map_err(|error| format!("tracks_anchor_page(title) failed: {error}"))?;
            check_total(
                page.total(),
                expectations.tracks,
                "tracks_anchor_page(title)",
            )?;
            check_rows(page.rows().len(), 50, "tracks_anchor_page(title)")
        }
        QueryKind::StoreTracksPageArtistMid => {
            let offset = expectations.tracks / 2;
            let anchor =
                mid_anchor.ok_or_else(|| "artist-mid anchor was not resolved".to_string())?;
            let page = store
                .tracks_anchor_page(
                    TrackListOrder::ArtistAsc,
                    ListingWindow::after(anchor.0.clone()),
                    50,
                )
                .map_err(|error| format!("tracks_anchor_page(artist, mid) failed: {error}"))?;
            check_total(
                page.total(),
                expectations.tracks,
                "tracks_anchor_page(artist, mid)",
            )?;
            check_rows(
                page.rows().len(),
                (expectations.tracks - offset).min(50),
                "tracks_anchor_page(artist, mid)",
            )
        }
        QueryKind::StoreSearchPageCommon => {
            // The search page case is on the keyset anchor protocol: the
            // listing start, one anchored window read.
            let page = store
                .search_anchor_page(
                    SEARCH_QUERY,
                    TrackListOrder::PathAsc,
                    ListingWindow::Start,
                    50,
                )
                .map_err(|error| format!("search_anchor_page(common) failed: {error}"))?;
            check_total(page.total(), SEARCH_HITS, "search_anchor_page(common)")?;
            check_rows(page.rows().len(), 50, "search_anchor_page(common)")
        }
        QueryKind::StoreLibraryCounts => {
            let counts = store
                .library_counts()
                .map_err(|error| format!("library_counts failed: {error}"))?;
            check_library_counts(&counts, expectations)
        }
        QueryKind::StoreSmartListCounts => {
            let counts = store
                .smart_list_counts()
                .map_err(|error| format!("smart_list_counts failed: {error}"))?;
            if counts.len() != SmartPlaylistKind::ALL.len() {
                return Err(format!(
                    "smart_list_counts returned {} rows, expected {}",
                    counts.len(),
                    SmartPlaylistKind::ALL.len()
                ));
            }
            let most_played = counts
                .iter()
                .find(|(kind, _)| *kind == SmartPlaylistKind::MostPlayed)
                .map(|(_, count)| *count)
                .ok_or_else(|| "smart_list_counts omitted MostPlayed".to_string())?;
            if most_played != 0 {
                return Err(format!(
                    "MostPlayed count is {most_played}, expected 0 for zero-play fixtures"
                ));
            }
            if counts.iter().any(|(_, count)| *count > expectations.tracks) {
                return Err("a smart-list count exceeds the track total".to_string());
            }
            Ok(())
        }
        QueryKind::StoreAllTrackIds => {
            let ids = store
                .all_track_ids()
                .map_err(|error| format!("all_track_ids failed: {error}"))?;
            check_rows(ids.len(), expectations.tracks, "all_track_ids")
        }
        QueryKind::StoreArtistAlbums => {
            let albums = store
                .artist_albums("Artist 0000")
                .map_err(|error| format!("artist_albums failed: {error}"))?;
            check_rows(albums.len(), ALBUMS_PER_ARTIST, "artist_albums")
        }
        QueryKind::StoreAlbumTracks => {
            let tracks = store
                .album_tracks("Artist 0000", "Album 00")
                .map_err(|error| format!("album_tracks failed: {error}"))?;
            check_rows(tracks.len(), TRACKS_PER_ALBUM, "album_tracks")
        }
        QueryKind::StoreAlbumsPage => {
            let page: Page<Album> = store
                .albums_anchor_page(SortDirection::Ascending, ListingWindow::Start, 50)
                .map_err(|error| format!("albums_anchor_page failed: {error}"))?;
            check_total(page.total(), expectations.albums, "albums_anchor_page")?;
            check_rows(
                page.rows().len(),
                expectations.albums.min(50),
                "albums_anchor_page",
            )
        }
        QueryKind::StoreGenresPage => {
            let page: Page<GenreCount> = store
                .genres_anchor_page(SortDirection::Ascending, ListingWindow::Start, 50)
                .map_err(|error| format!("genres_anchor_page failed: {error}"))?;
            check_total(page.total(), expectations.genres, "genres_anchor_page")?;
            check_rows(
                page.rows().len(),
                expectations.genres.min(50),
                "genres_anchor_page",
            )
        }
        QueryKind::StoreSubdirsWithAudioRoot => {
            let children = store
                .subdirs_with_audio(&expectations.root)
                .map_err(|error| format!("subdirs_with_audio(root) failed: {error}"))?;
            check_rows(
                children.len(),
                expectations.artists,
                "subdirs_with_audio(root)",
            )?;
            if children
                .iter()
                .any(|path| !path.starts_with(&expectations.root))
            {
                return Err("subdirs_with_audio(root) produced a path outside the root".to_string());
            }
            Ok(())
        }
        QueryKind::FirstReadSidebarCounts
        | QueryKind::FirstReadFlatListing
        | QueryKind::FirstReadTitleListing
        | QueryKind::FirstReadSearchListing
        | QueryKind::FirstReadAlbumListing
        | QueryKind::FirstReadGenreListing
        | QueryKind::FirstReadFolderRoot
        | QueryKind::FirstReadSmartListMostPlayed
        | QueryKind::WarmTrackRows300
        | QueryKind::WarmSidebarCounts => Err(format!("{kind:?} is not a store-level case")),
    }
}

fn first_read_work(expectations: &Expectations) -> (Option<u64>, Option<&'static str>) {
    (
        Some(u64::try_from(expectations.tracks).unwrap_or(u64::MAX)),
        Some("tracks"),
    )
}

fn store_work(kind: QueryKind, expectations: &Expectations) -> (Option<u64>, Option<&'static str>) {
    let (work, unit) = match kind {
        QueryKind::StoreTracksPagePathFirst
        | QueryKind::StoreTracksPageTitleFirst
        | QueryKind::StoreTracksPageArtistMid
        | QueryKind::StoreSearchPageCommon => (50, "rows"),
        QueryKind::StoreLibraryCounts
        | QueryKind::StoreSmartListCounts
        | QueryKind::StoreAllTrackIds => (expectations.tracks, "tracks"),
        QueryKind::StoreArtistAlbums => (ALBUMS_PER_ARTIST, "albums"),
        QueryKind::StoreAlbumTracks => (TRACKS_PER_ALBUM, "tracks"),
        QueryKind::StoreAlbumsPage => (expectations.albums.min(50), "albums"),
        QueryKind::StoreGenresPage => (expectations.genres.min(50), "genres"),
        QueryKind::StoreSubdirsWithAudioRoot => (expectations.artists, "folders"),
        _ => (0, "calls"),
    };
    (Some(u64::try_from(work).unwrap_or(u64::MAX)), Some(unit))
}

fn measure_warm_rows(
    case: &Case,
    runs: usize,
    store: &SqliteStore,
    expectations: &Expectations,
) -> Measurement {
    if expectations.tracks < WARM_ROWS {
        return Measurement::from_samples(
            case,
            Vec::new(),
            1,
            runs,
            Some(u64::try_from(WARM_ROWS).unwrap_or(u64::MAX)),
            Some("rows"),
            "fixture has fewer than 300 tracks",
        );
    }
    let mut views = new_views(store);
    let _ = views.track_count("", TrackSort::NumberAsc);
    let _ = views.track_row("", TrackSort::NumberAsc, 0);
    measure_case(
        case,
        runs,
        Some(u64::try_from(WARM_ROWS).unwrap_or(u64::MAX)),
        Some("rows"),
        WARM_NOTES,
        || {
            for index in 0..WARM_ROWS {
                if views.track_row("", TrackSort::NumberAsc, index).is_none() {
                    return Err(format!("warm track_row({index}) was None"));
                }
            }
            Ok(())
        },
    )
}

fn measure_warm_sidebar(
    case: &Case,
    runs: usize,
    store: &SqliteStore,
    expectations: &Expectations,
) -> Measurement {
    let mut views = new_views(store);
    let _ = views.sidebar_counts(1);
    measure_case(
        case,
        runs,
        Some(u64::try_from(WARM_SIDEBAR_CALLS).unwrap_or(u64::MAX)),
        Some("calls"),
        WARM_NOTES,
        || {
            // Keep the field reads out of the 1000-call timed loop: one final
            // check proves the cached answer survived without charging each
            // call for the full expectation comparison.
            let mut last = views.sidebar_counts(1);
            for _ in 1..WARM_SIDEBAR_CALLS {
                last = std::hint::black_box(views.sidebar_counts(1));
            }
            check_sidebar(&last, expectations)
        },
    )
}

pub fn run_query_suite(
    query_tracks: &[usize],
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let mut measurements = Vec::with_capacity(cases.len());
    for &tracks in query_tracks {
        let dataset = format!("tracks={tracks}");
        let subset: Vec<&Case> = cases
            .iter()
            .filter(|case| case.dataset == dataset)
            .collect();
        if subset.is_empty() {
            continue;
        }
        let fixture = workspace.ensure_query_fixture(tracks)?;
        let db_bytes = database_bytes(&fixture.db_path);
        let store = open_store(&fixture.db_path)?;
        let stored = store
            .tracks_anchor_page(TrackListOrder::PathAsc, ListingWindow::Start, 0)
            .map_err(|error| format!("cannot count the query fixture: {error}"))?
            .total();
        if stored != fixture.count {
            return Err(format!(
                "query fixture holds {stored} tracks, expected {}",
                fixture.count
            ));
        }
        let expectations = Expectations::new(tracks);
        for case in subset {
            let CaseKind::Query(kind) = case.kind else {
                return Err(format!("{} does not belong to the query suite", case.id));
            };
            let mut measurement = if kind.is_first_read() {
                let (work, work_unit) = first_read_work(&expectations);
                measure_case(case, runs, work, work_unit, FIRST_READ_NOTES, || {
                    first_read_trial(kind, &store, &expectations)
                })
            } else if kind.is_store() {
                let (work, work_unit) = store_work(kind, &expectations);
                // The artist-mid page case resolves its anchor row once,
                // untimed: the timed work is the cursor window read anchored
                // at that row.
                let mid_anchor = if matches!(kind, QueryKind::StoreTracksPageArtistMid) {
                    let offset = expectations.tracks / 2;
                    let anchor = store
                        .tracks_anchor_page(TrackListOrder::ArtistAsc, ListingWindow::Start, offset)
                        .map_err(|error| {
                            format!("cannot resolve the artist-mid anchor row: {error}")
                        })?
                        .rows()
                        .last()
                        .map(|track| track.id.clone())
                        .ok_or_else(|| "the artist-mid listing has no anchor row".to_string())?;
                    Some(anchor)
                } else {
                    None
                };
                let mid_anchor = mid_anchor.as_ref();
                let run = || store_trial(kind, &store, &expectations, mid_anchor);
                // One untimed read shares the live connection before samples.
                run()?;
                measure_case(
                    case,
                    runs,
                    work,
                    work_unit,
                    "one untimed warmup read on the live store and connection; SQLite page cache is warm",
                    run,
                )
            } else {
                match kind {
                    QueryKind::WarmTrackRows300 => {
                        measure_warm_rows(case, runs, &store, &expectations)
                    }
                    QueryKind::WarmSidebarCounts => {
                        measure_warm_sidebar(case, runs, &store, &expectations)
                    }
                    _ => {
                        return Err(format!("{} has no query execution path", case.id));
                    }
                }
            };
            if db_bytes > 0 {
                measurement.result_bytes = Some(db_bytes);
            }
            measurements.push(measurement);
        }
    }
    Ok(measurements)
}
