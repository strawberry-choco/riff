// riff-infra — Fidelity Passport storage and the persisted right-tab setting.
//
// Migration 027 adds `track_fidelity` and `app_settings.right_tool_active`;
// migration 028 adds `app_settings.fidelity_pass_after_scan`. These tests pin
// the migrations on a fresh store and as an upgrade from the previous schema,
// the Ready/Silent/Failed row shapes (including unknown codecs and absent
// optional numbers), batch atomicity, the foreign-key cascades, and the
// fidelity generation/change notice isolated from every Library and Playlist
// counter.
//
// Run: cargo test -p riff-infra --test integration fidelity_store_tests

use super::*;
use std::path::{Path, PathBuf};

use riff_infra::store::SqliteStore;
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;
use riff_persistence::fidelity::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
};
use riff_persistence::store::{
    FidelityCoverage, FidelityStamp, FidelityStore, LibraryMutationStore, LibraryQueryStore,
    ListingWindow, PlaylistStore, ScalarSettings, SettingsStore, StoreChanged, StoreGeneration,
};
use riff_persistence::track::{Track, TrackId, TrackMetadata};

type Changes = crossbeam_channel::Receiver<StoreChanged>;

fn open_store() -> (tempfile::TempDir, PathBuf, SqliteStore, Changes) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("riff.sqlite3");
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded();
    let store = SqliteStore::open_and_migrate(&db_path, changes_tx).unwrap();
    (dir, db_path, store, changes_rx)
}

fn reopen(db_path: &Path) -> (SqliteStore, Changes) {
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded();
    let store = SqliteStore::open_and_migrate(db_path, changes_tx).unwrap();
    (store, changes_rx)
}

fn library_track(path: &str) -> Track {
    Track::fresh_scan(
        TrackId::from_path(Path::new(path)),
        PathBuf::from(path),
        TrackMetadata {
            title: Some(path.to_string()),
            ..TrackMetadata::default()
        },
        None,
        None,
        None,
        None,
    )
}

fn seed_tracks(store: &mut SqliteStore, paths: &[&str]) {
    let tracks: Vec<Track> = paths.iter().map(|path| library_track(path)).collect();
    store
        .apply_scan_batch(&tracks)
        .expect("seeding tracks works");
}

fn silent_facts() -> FidelityFacts {
    FidelityFacts {
        codec: AudioCodec::Pcm,
        sample_rate: 44_100,
        channels: 1,
        bit_depth: Some(16),
        bitrate_bps: None,
        loudness_lufs: None,
        true_peak_dbtp: None,
        sample_peak_dbfs: None,
        loudness_range_lu: None,
        plr_lu: None,
        clipped_samples: 0,
        clipped_runs: 0,
        bandwidth_hz: None,
        edge_db_per_octave: None,
        dead_zone_share: None,
        effective_bit_depth: None,
        expected_frames: None,
        decoded_frames: 0,
        integrity: IntegrityOutcome::NoChecksum,
    }
}

fn lossy_facts(codec: AudioCodec) -> FidelityFacts {
    FidelityFacts {
        codec,
        sample_rate: 44_100,
        channels: 2,
        bit_depth: None,
        bitrate_bps: Some(192_000),
        loudness_lufs: Some(-9.75),
        true_peak_dbtp: Some(0.5),
        sample_peak_dbfs: Some(-0.1),
        loudness_range_lu: None,
        plr_lu: Some(10.25),
        clipped_samples: 0,
        clipped_runs: 0,
        bandwidth_hz: Some(19_500.0),
        edge_db_per_octave: None,
        dead_zone_share: Some(1.0),
        effective_bit_depth: None,
        expected_frames: None,
        decoded_frames: 44_100,
        integrity: IntegrityOutcome::NotApplicable,
    }
}

/// The mask the pure rules derive from a stored row's status, facts, and
/// error — the same derivation the pass performs before upserting.
fn expected_mask(row: &TrackFidelity) -> u64 {
    riff_library::app::fidelity::finding_mask(&riff_library::app::fidelity::FindingInput {
        status: row.status,
        facts: row.facts.as_ref(),
        error: row.error.as_deref(),
    })
}

/// A Ready/Silent row carrying the mask its facts derive.
fn masked(mut row: TrackFidelity) -> TrackFidelity {
    row.finding_mask = expected_mask(&row);
    row
}

fn ready_row(path: &str, facts: FidelityFacts) -> TrackFidelity {
    TrackFidelity {
        path: TrackId(path.to_string()),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 10_000_000,
        source_mtime_nanos: 1_700_000_000_000_000_000,
        status: FidelityStatus::Ready,
        error: None,
        facts: Some(facts),
        computed_at_nanos: 1_700_000_001_000_000_000,
        finding_mask: 0,
    }
}

fn silent_row(path: &str) -> TrackFidelity {
    TrackFidelity {
        path: TrackId(path.to_string()),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 4096,
        source_mtime_nanos: 42,
        status: FidelityStatus::Silent,
        error: None,
        facts: Some(silent_facts()),
        computed_at_nanos: 77,
        finding_mask: 0,
    }
}

fn failed_row(path: &str, error: &str, source_len: u64, mtime: i64) -> TrackFidelity {
    TrackFidelity {
        path: TrackId(path.to_string()),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len,
        source_mtime_nanos: mtime,
        status: FidelityStatus::Failed,
        error: Some(error.to_string()),
        facts: None,
        computed_at_nanos: 99,
        finding_mask: 1 << 6,
    }
}

fn migration_rows(store: &SqliteStore) -> Vec<(i64, String)> {
    store
        .with_connection(|conn| {
            let mut stmt =
                conn.prepare("SELECT version, name FROM schema_migrations ORDER BY version")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect()
        })
        .expect("reading schema_migrations works")
}

fn table_columns(store: &SqliteStore, table: &str) -> Vec<String> {
    store
        .with_connection(|conn| {
            let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            rows.collect()
        })
        .expect("reading table info works")
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one test walks the fresh schema, settings defaults and CHECK constraints"
)]
fn migration_027_creates_the_track_fidelity_table_and_right_tool_default() {
    let (_dir, _path, store, _changes) = open_store();

    let migrations = migration_rows(&store);
    assert!(
        migrations.contains(&(27, "027_track_fidelity".to_owned())),
        "migration 027 is recorded"
    );
    let latest = migrations.last().expect("at least one migration");
    assert_eq!(
        latest,
        &(35, "035_track_tag_edits".to_owned()),
        "migration 035 is the newest shipped migration"
    );

    let settings = store.load_settings().expect("loading settings works");
    assert_eq!(
        settings.scalars.right_tool_active, "properties",
        "a fresh store's active right tab defaults to properties"
    );
    assert!(
        !settings.scalars.properties_open,
        "the shared right-pane open flag still defaults folded"
    );
    assert_eq!(settings.scalars.left_tool_active, "library");
    assert_eq!(
        settings.scalars.left_tool_order,
        "library,smart_lists,playlists,duplicates,settings"
    );

    let columns = table_columns(&store, "track_fidelity");
    assert_eq!(
        columns,
        vec![
            "path",
            "analysis_version",
            "source_len",
            "source_mtime_nanos",
            "status",
            "error",
            "codec",
            "codec_lossless",
            "sample_rate",
            "channels",
            "bit_depth",
            "bitrate_bps",
            "loudness_lufs",
            "true_peak_dbtp",
            "sample_peak_dbfs",
            "loudness_range_lu",
            "plr_lu",
            "clipped_samples",
            "clipped_runs",
            "bandwidth_hz",
            "edge_db_per_octave",
            "dead_zone_share",
            "effective_bit_depth",
            "expected_frames",
            "decoded_frames",
            "integrity",
            "computed_at_nanos",
            "finding_mask",
        ],
        "track_fidelity carries exactly the passport columns including the finding mask"
    );

    let settings_columns = table_columns(&store, "app_settings");
    assert!(
        settings_columns.iter().any(|c| c == "right_tool_active"),
        "migration 027 adds right_tool_active"
    );
    assert_eq!(
        settings_columns
            .iter()
            .filter(|column| column.ends_with("_open"))
            .cloned()
            .collect::<Vec<_>>(),
        vec!["left_tool_open".to_owned(), "properties_open".to_owned()],
        "properties_open remains the shared right-pane open flag"
    );

    // The schema CHECKs reject values outside the stored vocabulary.
    let mut store = store;
    seed_tracks(&mut store, &["m:\\mig\\a.flac"]);
    let err = store
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO track_fidelity(
                    path, analysis_version, source_len, source_mtime_nanos,
                    status, computed_at_nanos)
                 VALUES (?1, 1, 1, 1, 'broken', 1)",
                ["m:\\mig\\a.flac"],
            )
        })
        .expect_err("status must be CHECK-constrained");
    assert!(
        err.to_string().contains("CHECK"),
        "the status CHECK rejects an unknown spelling: {err}"
    );
    let err = store
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO track_fidelity(
                    path, analysis_version, source_len, source_mtime_nanos,
                    status, integrity, computed_at_nanos)
                 VALUES (?1, 1, 1, 1, 'ready', 'unknown', 1)",
                ["m:\\mig\\a.flac"],
            )
        })
        .expect_err("integrity must be CHECK-constrained");
    assert!(
        err.to_string().contains("CHECK"),
        "the integrity CHECK rejects an unknown spelling: {err}"
    );
}

/// Migration 028 adds the persisted Fidelity Pass after-scan preference: a
/// fresh store carries the column at its default (off) beside every earlier
/// scalar.
#[test]
fn migration_028_adds_fidelity_pass_after_scan_on_a_fresh_store() {
    let (_dir, _path, store, _changes) = open_store();

    let latest = migration_rows(&store)
        .pop()
        .expect("at least one migration");
    assert_eq!(
        latest,
        (35, "035_track_tag_edits".to_owned()),
        "migration 035 is the newest shipped migration"
    );

    let settings_columns = table_columns(&store, "app_settings");
    assert!(
        settings_columns
            .iter()
            .any(|column| column == "fidelity_pass_after_scan"),
        "migration 028 adds fidelity_pass_after_scan"
    );

    let settings = store.load_settings().expect("loading settings works");
    assert!(
        !settings.scalars.fidelity_pass_after_scan,
        "the after-scan preference defaults off on a fresh store"
    );

    // The 0/1 CHECK rejects values outside the boolean vocabulary.
    let err = store
        .with_connection(|conn| {
            conn.execute(
                "UPDATE app_settings SET fidelity_pass_after_scan = 2 WHERE id = 1",
                [],
            )
        })
        .expect_err("fidelity_pass_after_scan must reject values outside 0/1");
    assert!(
        err.to_string().contains("CHECK"),
        "the rejection is the column's CHECK constraint: {err}"
    );
}

/// Migration 028 upgrades a store that stopped at schema 27: the column
/// arrives at its default (off), every earlier scalar and existing Passport
/// survives, and the setting round-trips through the typed port both ways.
#[test]
fn migration_028_upgrades_a_pre_028_store_and_the_setting_round_trips() {
    let (_dir, db_path, mut store, _changes) = open_store();
    seed_tracks(&mut store, &["m:\\upgrade\\kept.flac"]);
    let row = ready_row("m:\\upgrade\\kept.flac", full_fidelity_facts());
    store
        .upsert_fidelity_batch(std::slice::from_ref(&row))
        .expect("seeding a passport works");
    store
        .save_scalars(&ScalarSettings {
            volume: Some(0.33),
            advanced_mode: true,
            right_tool_active: "fidelity".to_owned(),
            fidelity_pass_after_scan: true,
            ..ScalarSettings::default()
        })
        .expect("saving pre-upgrade scalars works");
    store
        .with_connection(|conn| {
            conn.execute_batch(
                "DELETE FROM schema_migrations WHERE version = 28;
                 ALTER TABLE app_settings DROP COLUMN fidelity_pass_after_scan;",
            )
        })
        .expect("rolling back to the pre-028 schema works");
    drop(store);

    let (mut upgraded, _changes) = reopen(&db_path);
    assert_eq!(
        migration_rows(&upgraded).last(),
        Some(&(35, "035_track_tag_edits".to_owned())),
        "reopening applies the pending migrations beside the re-applied 028"
    );
    let scalars = upgraded
        .load_settings()
        .expect("loading upgraded settings works")
        .scalars;
    assert_eq!(scalars.volume, Some(0.33), "existing scalars survive");
    assert!(scalars.advanced_mode);
    assert_eq!(scalars.right_tool_active, "fidelity");
    assert!(
        !scalars.fidelity_pass_after_scan,
        "the new setting arrives at its default on upgrade"
    );
    assert_eq!(
        upgraded
            .track_fidelity(&TrackId(row.path.0.clone()))
            .expect("reading the passport works"),
        Some(row),
        "existing passports survive the upgrade"
    );

    upgraded
        .save_scalars(&ScalarSettings {
            fidelity_pass_after_scan: true,
            ..scalars
        })
        .expect("saving the setting on works");
    drop(upgraded);
    let (mut reopened, _changes) = reopen(&db_path);
    let on = reopened
        .load_settings()
        .expect("loading settings works")
        .scalars;
    assert!(
        on.fidelity_pass_after_scan,
        "the after-scan setting round-trips as true"
    );
    assert_eq!(on.volume, Some(0.33), "siblings stay untouched");

    reopened
        .save_scalars(&ScalarSettings {
            fidelity_pass_after_scan: false,
            ..on
        })
        .expect("saving the setting off works");
    drop(reopened);
    let (reopened, _changes) = reopen(&db_path);
    assert!(
        !reopened
            .load_settings()
            .expect("loading settings works")
            .scalars
            .fidelity_pass_after_scan,
        "the after-scan setting round-trips as false again"
    );
}

/// Migration 029 adds the finding mask column to `track_fidelity`: a fresh
/// store carries it at its default and an upgraded store keeps every
/// existing Passport with the mask defaulting to 0.
#[test]
fn migration_029_adds_the_finding_mask_on_a_fresh_and_a_pre_029_store() {
    let (_dir, _path, store, _changes) = open_store();

    let latest = migration_rows(&store)
        .pop()
        .expect("at least one migration");
    assert_eq!(
        latest,
        (35, "035_track_tag_edits".to_owned()),
        "migration 035 is the newest shipped migration"
    );
    let columns = table_columns(&store, "track_fidelity");
    assert!(
        columns.iter().any(|column| column == "finding_mask"),
        "migration 029 adds finding_mask"
    );
    drop(store);

    // Upgrade: a store that stopped at schema 28 keeps its Passport; the new
    // column arrives at 0 and a masked row round-trips through the upsert.
    let (_dir, db_path, mut store, _changes) = open_store();
    seed_tracks(&mut store, &["m:\\upgrade\\masked.flac"]);
    let row = ready_row("m:\\upgrade\\masked.flac", full_fidelity_facts());
    store
        .upsert_fidelity_batch(std::slice::from_ref(&row))
        .expect("seeding a pre-029 passport works");
    store
        .with_connection(|conn| {
            conn.execute_batch(
                "DELETE FROM schema_migrations WHERE version = 29;
                 ALTER TABLE track_fidelity DROP COLUMN finding_mask;",
            )
        })
        .expect("rolling back to the pre-029 schema works");
    drop(store);

    let (upgraded, _changes) = reopen(&db_path);
    assert!(
        migration_rows(&upgraded).contains(&(29, "029_track_fidelity_finding_mask".to_owned())),
        "reopening applies migration 029"
    );
    let surviving = upgraded
        .track_fidelity(&TrackId(row.path.0.clone()))
        .expect("reading the passport works")
        .expect("the passport survives the upgrade");
    assert_eq!(
        surviving.finding_mask, 0,
        "the existing row arrives at the column's default"
    );
    assert_eq!(surviving.status, FidelityStatus::Ready);
    assert_eq!(surviving.facts, row.facts, "facts survive untouched");

    // The upgraded table stores a masked row and round-trips the mask.
    let masked_row = masked(ready_row("m:\\upgrade\\masked.flac", full_fidelity_facts()));
    assert_ne!(masked_row.finding_mask, 0);
    upgraded
        .upsert_fidelity_batch(std::slice::from_ref(&masked_row))
        .expect("the upgraded table accepts a masked passport");
    assert_eq!(
        upgraded
            .track_fidelity(&TrackId(row.path.0.clone()))
            .expect("reading the row works")
            .expect("row exists")
            .finding_mask,
        masked_row.finding_mask,
        "the finding mask round-trips through the batch upsert"
    );
}

#[test]
fn migration_027_upgrades_a_pre_027_store_and_preserves_existing_state() {
    let (_dir, db_path, mut store, _changes) = open_store();
    seed_tracks(&mut store, &["m:\\upgrade\\existing.flac"]);
    store
        .save_scalars(&ScalarSettings {
            volume: Some(0.42),
            advanced_mode: true,
            left_tool_order: "playlists,library,smart_lists".to_owned(),
            left_tool_active: "playlists".to_owned(),
            left_tool_open: false,
            properties_open: true,
            ..ScalarSettings::default()
        })
        .expect("saving pre-027 scalars works");
    store
        .with_connection(|conn| {
            conn.execute_batch(
                "DELETE FROM schema_migrations WHERE version IN (27, 28, 29);
                 DROP TABLE track_fidelity;
                 ALTER TABLE app_settings DROP COLUMN right_tool_active;
                 ALTER TABLE app_settings DROP COLUMN fidelity_pass_after_scan;",
            )
        })
        .expect("rolling back to the pre-027 schema works");
    drop(store);

    let (upgraded, _changes) = reopen(&db_path);
    let migrations = migration_rows(&upgraded);
    assert!(
        migrations.contains(&(27, "027_track_fidelity".to_owned())),
        "reopening re-applies migration 027"
    );
    let latest = migrations.last().expect("migrations");
    assert_eq!(
        latest,
        &(35, "035_track_tag_edits".to_owned()),
        "the upgrade lands on the newest migration"
    );

    let scalars = upgraded
        .load_settings()
        .expect("loading upgraded settings works")
        .scalars;
    assert_eq!(scalars.volume, Some(0.42));
    assert!(scalars.advanced_mode);
    assert_eq!(scalars.left_tool_order, "playlists,library,smart_lists");
    assert_eq!(scalars.left_tool_active, "playlists");
    assert!(!scalars.left_tool_open);
    assert!(
        scalars.properties_open,
        "the shared right-pane open flag survives the upgrade"
    );
    assert_eq!(
        scalars.right_tool_active, "properties",
        "the new right-tab setting arrives at its default on upgrade"
    );
    assert!(
        !scalars.fidelity_pass_after_scan,
        "the after-scan preference arrives off on upgrade"
    );

    // Existing tracks survived and their Passports can now be stored.
    let row = ready_row("m:\\upgrade\\existing.flac", full_fidelity_facts());
    upgraded
        .upsert_fidelity_batch(std::slice::from_ref(&row))
        .expect("the upgraded table accepts a passport");
    assert_eq!(
        upgraded
            .track_fidelity(&TrackId(row.path.0.clone()))
            .expect("reading the row works"),
        Some(row)
    );
}

#[test]
fn right_tool_active_round_trips_and_leaves_the_other_layout_columns_untouched() {
    let (_dir, db_path, mut store, _changes) = open_store();
    store
        .save_scalars(&ScalarSettings {
            right_tool_active: "fidelity".to_owned(),
            left_tool_order: "duplicates,playlists,library".to_owned(),
            left_tool_active: "duplicates".to_owned(),
            left_tool_open: false,
            properties_open: true,
            ..ScalarSettings::default()
        })
        .expect("saving the layout works");
    drop(store);

    let (mut reopened, _changes) = reopen(&db_path);
    let scalars = reopened
        .load_settings()
        .expect("loading settings works")
        .scalars;
    assert_eq!(scalars.right_tool_active, "fidelity");
    assert_eq!(scalars.left_tool_order, "duplicates,playlists,library");
    assert_eq!(scalars.left_tool_active, "duplicates");
    assert!(!scalars.left_tool_open);
    assert!(
        scalars.properties_open,
        "the shared right-pane open flag is untouched by the right-tab save"
    );

    // The frontend owns tab ids: the store keeps the opaque string verbatim.
    reopened
        .save_scalars(&ScalarSettings {
            right_tool_active: "some_future_tab".to_owned(),
            ..scalars
        })
        .expect("saving an unknown tab id works");
    drop(reopened);

    let (reopened, _changes) = reopen(&db_path);
    let scalars = reopened
        .load_settings()
        .expect("loading settings works")
        .scalars;
    assert_eq!(scalars.right_tool_active, "some_future_tab");
    assert_eq!(scalars.left_tool_active, "duplicates");
    assert!(scalars.properties_open);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one test walks the Ready, Silent and Failed row shapes with their masks"
)]
fn ready_silent_and_failed_passports_round_trip() {
    let (_dir, _path, mut store, _changes) = open_store();
    let paths = [
        "m:\\passports\\ready.flac",
        "m:\\passports\\silent.wav",
        "m:\\passports\\failed.mp3",
    ];
    seed_tracks(&mut store, &paths);

    // The facts derive a non-zero mask (clipping: 12 samples over 0.999 FS),
    // so the round-trip must carry it rather than lose it to the default 0.
    let ready = masked(TrackFidelity {
        computed_at_nanos: 1_700_000_002_000_000_000,
        ..ready_row(paths[0], full_fidelity_facts())
    });
    let silent = silent_row(paths[1]);
    let failed = failed_row(paths[2], "decode failed: unsupported codec", 0, 0);
    assert_ne!(ready.finding_mask, 0, "the Ready fixture derives a mask");
    assert_eq!(
        failed.finding_mask,
        1 << 6,
        "a Failed row stores the Unreadable bit (6)"
    );
    store
        .upsert_fidelity_batch(&[ready.clone(), silent.clone(), failed.clone()])
        .expect("the batch commits");

    let read_ready = store
        .track_fidelity(&ready.path)
        .expect("reading ready works")
        .expect("ready exists");
    assert_eq!(read_ready, ready, "Ready rows round-trip every fact column");
    assert_eq!(
        read_ready.finding_mask,
        expected_mask(&read_ready),
        "the stored mask is the one the pure rules derive"
    );
    assert!(read_ready.facts.is_some());
    assert!(read_ready.error.is_none());

    let read_silent = store
        .track_fidelity(&silent.path)
        .expect("reading silent works")
        .expect("silent exists");
    assert_eq!(
        read_silent, silent,
        "Silent rows round-trip with no signal numbers"
    );
    assert_eq!(
        read_silent.finding_mask, 0,
        "the silent fixture carries no finding"
    );
    let facts = read_silent.facts.expect("Silent facts are present");
    assert_eq!(facts.loudness_lufs, None);
    assert_eq!(facts.true_peak_dbtp, None);
    assert_eq!(facts.sample_peak_dbfs, None);
    assert_eq!(facts.loudness_range_lu, None);
    assert_eq!(facts.plr_lu, None);
    assert_eq!(facts.bandwidth_hz, None);
    assert_eq!(facts.edge_db_per_octave, None);
    assert_eq!(facts.dead_zone_share, None);
    assert_eq!(facts.effective_bit_depth, None);
    assert_eq!(facts.clipped_samples, 0);
    assert_eq!(facts.clipped_runs, 0);
    assert_eq!(facts.codec, AudioCodec::Pcm);
    assert_eq!(facts.integrity, IntegrityOutcome::NoChecksum);

    let read_failed = store
        .track_fidelity(&failed.path)
        .expect("reading failed works")
        .expect("failed exists");
    assert_eq!(read_failed, failed);
    assert_eq!(
        read_failed.finding_mask,
        1 << 6,
        "Failed rows round-trip the Unreadable bit"
    );
    assert!(read_failed.facts.is_none(), "Failed rows carry no facts");
    assert_eq!(
        read_failed.error.as_deref(),
        Some("decode failed: unsupported codec")
    );

    // The Failed row stores NULL in every fact column, not zeroes or blanks.
    let non_null_fact_columns: i64 = store
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM track_fidelity
                 WHERE path = ?1
                   AND (codec IS NOT NULL OR codec_lossless IS NOT NULL
                     OR sample_rate IS NOT NULL OR channels IS NOT NULL
                     OR bit_depth IS NOT NULL OR bitrate_bps IS NOT NULL
                     OR loudness_lufs IS NOT NULL OR true_peak_dbtp IS NOT NULL
                     OR sample_peak_dbfs IS NOT NULL OR loudness_range_lu IS NOT NULL
                     OR plr_lu IS NOT NULL OR clipped_samples IS NOT NULL
                     OR clipped_runs IS NOT NULL OR bandwidth_hz IS NOT NULL
                     OR edge_db_per_octave IS NOT NULL OR dead_zone_share IS NOT NULL
                     OR effective_bit_depth IS NOT NULL OR expected_frames IS NOT NULL
                     OR decoded_frames IS NOT NULL OR integrity IS NOT NULL)",
                [&failed.path.0],
                |row| row.get(0),
            )
        })
        .expect("counting non-null fact columns works");
    assert_eq!(non_null_fact_columns, 0);

    assert_eq!(
        store
            .track_fidelity(&TrackId("m:\\passports\\absent.flac".to_string()))
            .expect("absent read works"),
        None
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one test walks every optional-number absence and both Other codec flags"
)]
fn unknown_codecs_round_trip_and_absent_numbers_stay_absent() {
    let (_dir, _path, mut store, _changes) = open_store();
    let paths = [
        "m:\\codecs\\wavpack.wv",
        "m:\\codecs\\musepack.mpc",
        "m:\\codecs\\lossy.mp3",
    ];
    seed_tracks(&mut store, &paths);

    let mut other_lossless = full_fidelity_facts();
    other_lossless.codec = AudioCodec::Other {
        name: "WavPack".to_owned(),
        lossless: true,
    };
    // Every optional number absent: the round-trip must not coerce them to 0.
    other_lossless.bit_depth = None;
    other_lossless.bitrate_bps = None;
    other_lossless.loudness_lufs = None;
    other_lossless.true_peak_dbtp = None;
    other_lossless.sample_peak_dbfs = None;
    other_lossless.loudness_range_lu = None;
    other_lossless.plr_lu = None;
    other_lossless.bandwidth_hz = None;
    other_lossless.edge_db_per_octave = None;
    other_lossless.dead_zone_share = None;
    other_lossless.effective_bit_depth = None;
    other_lossless.expected_frames = None;

    let mut other_lossy = lossy_facts(AudioCodec::Other {
        name: "Musepack".to_owned(),
        lossless: false,
    });
    other_lossy.dead_zone_share = Some(0.0);
    other_lossy.loudness_range_lu = None;

    let mp3 = lossy_facts(AudioCodec::Mp3);

    let rows = [
        ready_row(paths[0], other_lossless),
        ready_row(paths[1], other_lossy),
        ready_row(paths[2], mp3),
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("the batch commits");

    let wavpack = store
        .track_fidelity(&rows[0].path)
        .expect("read")
        .expect("row");
    assert_eq!(wavpack, rows[0]);
    let facts = wavpack.facts.expect("facts");
    assert_eq!(
        facts.codec,
        AudioCodec::Other {
            name: "WavPack".to_owned(),
            lossless: true,
        }
    );
    assert!(facts.codec.is_lossless());
    assert_eq!(facts.bit_depth, None);
    assert_eq!(facts.bitrate_bps, None);
    assert_eq!(facts.loudness_lufs, None);
    assert_eq!(facts.true_peak_dbtp, None);
    assert_eq!(facts.sample_peak_dbfs, None);
    assert_eq!(facts.loudness_range_lu, None);
    assert_eq!(facts.plr_lu, None);
    assert_eq!(facts.bandwidth_hz, None);
    assert_eq!(facts.edge_db_per_octave, None);
    assert_eq!(facts.dead_zone_share, None);
    assert_eq!(facts.effective_bit_depth, None);
    assert_eq!(facts.expected_frames, None);
    assert_eq!(facts.clipped_samples, 12);
    assert_eq!(facts.clipped_runs, 2);

    let musepack = store
        .track_fidelity(&rows[1].path)
        .expect("read")
        .expect("row");
    assert_eq!(musepack, rows[1]);
    let facts = musepack.facts.expect("facts");
    assert_eq!(
        facts.codec,
        AudioCodec::Other {
            name: "Musepack".to_owned(),
            lossless: false,
        }
    );
    assert!(!facts.codec.is_lossless());
    assert_eq!(
        facts.dead_zone_share,
        Some(0.0),
        "a measured zero survives as zero, distinct from an absent value"
    );
    assert_eq!(facts.loudness_range_lu, None);
    assert_eq!(facts.bit_depth, None);

    let mp3 = store
        .track_fidelity(&rows[2].path)
        .expect("read")
        .expect("row");
    assert_eq!(mp3, rows[2]);
    let facts = mp3.facts.expect("facts");
    assert_eq!(facts.codec, AudioCodec::Mp3);
    assert!(!facts.codec.is_lossless());
    assert_eq!(facts.integrity, IntegrityOutcome::NotApplicable);
    assert_eq!(facts.bitrate_bps, Some(192_000));
    assert_eq!(facts.bit_depth, None);

    // Known-codec losslessness is fixed by the codec, not the stored flag.
    assert!(AudioCodec::Flac.is_lossless());
    assert!(AudioCodec::Pcm.is_lossless());
    assert!(AudioCodec::Alac.is_lossless());
    assert!(!AudioCodec::Mp3.is_lossless());
    assert!(!AudioCodec::Aac.is_lossless());
    assert!(!AudioCodec::Vorbis.is_lossless());
    assert!(!AudioCodec::Opus.is_lossless());
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one test pins empty no-op, commit, both rollback paths, overwrite and reopen"
)]
fn batch_upsert_is_atomic_and_an_empty_batch_is_a_no_op() {
    let (_dir, db_path, mut store, changes_rx) = open_store();
    let path_a = "m:\\batch\\a.flac";
    let path_b = "m:\\batch\\b.flac";
    let missing = "m:\\batch\\missing.flac";
    seed_tracks(&mut store, &[path_a, path_b]);
    let _ = drain_changes(&changes_rx);
    let generation = store.fidelity_generation();
    assert_eq!(generation.current(), 0);

    // An empty batch commits nothing, bumps nothing, and notices nothing.
    store
        .upsert_fidelity_batch(&[])
        .expect("an empty batch is Ok");
    assert_eq!(generation.current(), 0);
    assert_eq!(
        drain_changes(&changes_rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );

    let first_a = masked(TrackFidelity {
        analysis_version: 1,
        ..ready_row(path_a, full_fidelity_facts())
    });
    store
        .upsert_fidelity_batch(std::slice::from_ref(&first_a))
        .expect("one row commits");
    assert_eq!(generation.current(), 1);
    assert_eq!(
        drain_changes(&changes_rx),
        vec![StoreChanged::Fidelity(1)],
        "one committed batch emits one fidelity notice carrying the new generation"
    );

    // A batch whose second row has no Track rolls the whole batch back.
    let replacement_a = masked(TrackFidelity {
        analysis_version: 2,
        ..ready_row(path_a, silent_facts())
    });
    let err = store
        .upsert_fidelity_batch(&[
            replacement_a.clone(),
            ready_row(missing, full_fidelity_facts()),
        ])
        .expect_err("a missing Track fails the whole batch");
    assert!(
        err.to_string().contains("failed to upsert fidelity batch"),
        "the store error names the operation: {err}"
    );
    assert_eq!(
        generation.current(),
        1,
        "a rolled-back batch does not bump the fidelity generation"
    );
    assert!(
        drain_changes(&changes_rx).is_empty(),
        "a rolled-back batch emits no change notice"
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(path_a.to_string()))
            .expect("read works"),
        Some(first_a.clone()),
        "the rolled-back batch leaves the prior row untouched"
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(missing.to_string()))
            .expect("read works"),
        None
    );

    // A malformed row (Failed carrying facts) is refused before any row in
    // the same batch lands.
    let mut invalid_failed = failed_row(path_a, "reason", 1, 1);
    invalid_failed.facts = Some(full_fidelity_facts());
    let row_b = ready_row(path_b, full_fidelity_facts());
    let err = store
        .upsert_fidelity_batch(&[row_b.clone(), invalid_failed])
        .expect_err("a Failed row with facts is refused");
    assert!(
        err.to_string().contains("failed to upsert fidelity batch"),
        "the refusal is wrapped by the operation context: {err}"
    );
    assert_eq!(generation.current(), 1);
    assert_eq!(
        drain_changes(&changes_rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(path_b.to_string()))
            .expect("read works"),
        None,
        "the batch stopped before the earlier valid row landed"
    );

    // A valid multi-row batch writes every row and bumps once.
    store
        .upsert_fidelity_batch(&[replacement_a.clone(), row_b.clone()])
        .expect("the replacement batch commits");
    assert_eq!(generation.current(), 2);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Fidelity(2)]);
    assert_eq!(
        store
            .track_fidelity(&TrackId(path_a.to_string()))
            .expect("read works"),
        Some(replacement_a.clone())
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(path_b.to_string()))
            .expect("read works"),
        Some(row_b.clone())
    );

    // Rows persist across reopen; the generation is session-local and resets.
    drop(store);
    let (reopened, _changes) = reopen(&db_path);
    assert_eq!(reopened.fidelity_generation().current(), 0);
    assert_eq!(
        reopened
            .track_fidelity(&TrackId(path_a.to_string()))
            .expect("read works"),
        Some(replacement_a)
    );
    assert_eq!(
        reopened
            .track_fidelity(&TrackId(path_b.to_string()))
            .expect("read works"),
        Some(row_b)
    );
}

#[test]
fn deleting_tracks_and_clear_library_cascade_passports() {
    let (_dir, _path, mut store, _changes) = open_store();
    let root_a = "m:\\cascade\\a";
    let paths = [
        "m:\\cascade\\a\\one.flac",
        "m:\\cascade\\a\\two.flac",
        "m:\\cascade\\b\\three.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        ready_row(paths[0], full_fidelity_facts()),
        silent_row(paths[1]),
        failed_row(paths[2], "decode failed", 0, 0),
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");

    let removed = store
        .remove_library_path(Path::new(root_a))
        .expect("removing the library path works");
    assert_eq!(removed, 2);
    assert_eq!(
        store
            .track_fidelity(&TrackId(paths[0].to_string()))
            .expect("read works"),
        None,
        "removing a Track cascades its passport"
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(paths[1].to_string()))
            .expect("read works"),
        None
    );
    assert_eq!(
        store
            .track_fidelity(&TrackId(paths[2].to_string()))
            .expect("read works"),
        Some(rows[2].clone()),
        "a sibling root keeps its passport"
    );

    let cleared = store.clear_library().expect("clearing the library works");
    assert_eq!(cleared, 1);
    for path in &paths {
        assert_eq!(
            store
                .track_fidelity(&TrackId((*path).to_string()))
                .expect("read works"),
            None,
            "Clear Library removes every passport by cascade"
        );
    }
    let remaining: i64 = store
        .with_connection(|conn| {
            conn.query_row("SELECT COUNT(*) FROM track_fidelity", [], |row| row.get(0))
        })
        .expect("counting rows works");
    assert_eq!(remaining, 0);
}

#[test]
fn coverage_counts_current_version_rows_once_and_derives_unanalyzed() {
    let (_dir, _path, mut store, _changes) = open_store();
    let paths = [
        "m:\\coverage\\ready-one.flac",
        "m:\\coverage\\ready-two.flac",
        "m:\\coverage\\silent.flac",
        "m:\\coverage\\failed.flac",
        "m:\\coverage\\missing.flac",
        "m:\\coverage\\stale.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        // A flagged Ready row: its full facts carry clipping evidence.
        masked(ready_row(paths[0], full_fidelity_facts())),
        ready_row(paths[1], full_fidelity_facts()),
        silent_row(paths[2]),
        failed_row(paths[3], "decode failed", 0, 0),
        TrackFidelity {
            analysis_version: FIDELITY_ANALYSIS_VERSION + 1,
            ..masked(ready_row(paths[5], full_fidelity_facts()))
        },
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");

    let coverage = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
        .expect("coverage query works");
    assert_eq!(
        coverage,
        FidelityCoverage {
            total: 6,
            ready: 2,
            silent: 1,
            failed: 1,
            flagged: 2,
            unanalyzed: 2,
        },
        "only the masked Ready row and the Failed row are flagged: the failed \
         row counts in both failed and flagged, the stale-version row in neither"
    );
    assert_eq!(
        coverage.total,
        coverage.ready + coverage.silent + coverage.failed + coverage.unanalyzed
    );

    let other_version = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION + 1)
        .expect("coverage query works at another version");
    assert_eq!(
        other_version,
        FidelityCoverage {
            total: 6,
            ready: 1,
            silent: 0,
            failed: 0,
            flagged: 1,
            unanalyzed: 5,
        },
        "only rows at the requested version count, flagged included"
    );

    let empty = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION + 2)
        .expect("coverage query works when no rows match");
    assert_eq!(
        empty,
        FidelityCoverage {
            total: 6,
            ready: 0,
            silent: 0,
            failed: 0,
            flagged: 0,
            unanalyzed: 6,
        }
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one seeded flagged-page scenario over ordering, summary fields and paging bounds"
)]
fn flagged_page_serves_flagged_rows_in_path_order_honoring_anchor_and_limit() {
    let (_dir, _path, mut store, _changes) = open_store();
    // Insert order scrambles byte order: digits sort before uppercase, and
    // uppercase before lowercase, matching the SQLite BINARY collation the
    // flat listing tests pin.
    let paths = [
        "m:\\flagged\\apple.flac",
        "m:\\flagged\\failed.flac",
        "m:\\flagged\\1nine.flac",
        "m:\\flagged\\Zed.flac",
        "m:\\flagged\\plain.flac",
        "m:\\flagged\\silent.flac",
        "m:\\flagged\\stale-plus.flac",
        "m:\\flagged\\stale-minus.flac",
        "m:\\flagged\\missing.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        // A flagged Ready row: its full facts carry clipping evidence.
        masked(ready_row(paths[0], full_fidelity_facts())),
        failed_row(paths[1], "decode failed", 0, 0),
        masked(ready_row(paths[2], full_fidelity_facts())),
        masked(ready_row(paths[3], full_fidelity_facts())),
        // A Ready row with finding-bearing facts but a zero stored mask: the
        // flagged predicate reads the stored mask, not a re-derivation.
        ready_row(paths[4], full_fidelity_facts()),
        silent_row(paths[5]),
        TrackFidelity {
            analysis_version: FIDELITY_ANALYSIS_VERSION + 1,
            ..masked(ready_row(paths[6], full_fidelity_facts()))
        },
        TrackFidelity {
            analysis_version: FIDELITY_ANALYSIS_VERSION - 1,
            ..masked(ready_row(paths[7], full_fidelity_facts()))
        },
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");

    // digits < uppercase < lowercase: byte order, not insert order.
    let expected = [paths[2], paths[3], paths[0], paths[1]];
    let page = store
        .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 100)
        .expect("page read works");
    let page_paths: Vec<&str> = page.iter().map(|entry| entry.track.id.0.as_str()).collect();
    assert_eq!(
        page_paths, expected,
        "only flagged rows at the requested version, in path order: the \
         plain Ready row, the Silent row, the stale-version rows on both \
         sides, and the rowless Track are out"
    );
    for entry in &page {
        assert_eq!(
            entry.track.metadata.title.as_deref(),
            Some(entry.track.id.0.as_str()),
            "rows map the tracks columns: the seeded title is the path"
        );
    }
    let failed = page
        .iter()
        .find(|entry| entry.track.id.0 == paths[1])
        .expect("the failed row is flagged");
    assert_eq!(
        failed.status,
        FidelityStatus::Failed,
        "a failed row exposes its stored status"
    );
    assert_eq!(
        failed.error.as_deref(),
        Some("decode failed"),
        "a failed row exposes its stored error text"
    );
    assert_eq!(
        failed.finding_mask,
        1 << 6,
        "a failed row carries its stored Unreadable finding bit"
    );
    assert_eq!(
        failed.finding_count(),
        1,
        "a failed analysis counts as one finding"
    );
    for entry in page.iter().filter(|entry| entry.track.id.0 != paths[1]) {
        assert_eq!(
            entry.status,
            FidelityStatus::Ready,
            "the masked rows expose their stored status"
        );
        assert!(entry.error.is_none(), "a Ready row carries no error text");
        assert!(
            entry.finding_mask != 0,
            "a masked row exposes its non-zero finding mask"
        );
        assert_eq!(
            entry.finding_count(),
            entry.finding_mask.count_ones() as usize,
            "a non-failed row counts its set mask bits"
        );
    }

    let middle = store
        .flagged_page(
            FIDELITY_ANALYSIS_VERSION,
            ListingWindow::after(expected[0]),
            2,
        )
        .expect("window read works");
    let middle_paths: Vec<&str> = middle
        .iter()
        .map(|entry| entry.track.id.0.as_str())
        .collect();
    assert_eq!(
        middle_paths,
        &expected[1..3],
        "an `after` anchor and a limit bound the window strictly after the anchor"
    );
    // Backward: the rows strictly before an anchor, in listing order.
    let before = store
        .flagged_page(
            FIDELITY_ANALYSIS_VERSION,
            ListingWindow::before(expected[3]),
            2,
        )
        .expect("window read works");
    let before_paths: Vec<&str> = before
        .iter()
        .map(|entry| entry.track.id.0.as_str())
        .collect();
    assert_eq!(
        before_paths,
        &expected[1..3],
        "a `before` anchor returns the two rows before it in listing order"
    );
    assert!(
        store
            .flagged_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::after(expected[expected.len() - 1]),
                10,
            )
            .expect("after the last row reads an empty page")
            .is_empty(),
        "an `after` anchor at the end of the flagged set is an empty page"
    );
    assert!(
        store
            .flagged_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::before(expected[0]),
                10,
            )
            .expect("before the first row reads an empty page")
            .is_empty(),
        "a `before` anchor at the first flagged row is an empty page"
    );
    assert!(
        store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 0)
            .expect("limit 0 reads an empty page")
            .is_empty(),
        "a zero limit is an empty page (the count read is the listing start with limit zero)"
    );
    assert_eq!(
        store
            .flagged_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::after(expected[2]),
                100,
            )
            .expect("a limit larger than the result returns the rest")
            .len(),
        1,
        "a limit larger than the remaining result returns what is left"
    );
}

#[test]
fn flagged_page_walk_matches_the_coverage_flagged_count() {
    let (_dir, _path, mut store, _changes) = open_store();
    let paths = [
        "m:\\walk\\ready-flagged.flac",
        "m:\\walk\\ready-plain.flac",
        "m:\\walk\\silent.flac",
        "m:\\walk\\failed.flac",
        "m:\\walk\\missing.flac",
        "m:\\walk\\stale.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        masked(ready_row(paths[0], full_fidelity_facts())),
        ready_row(paths[1], full_fidelity_facts()),
        silent_row(paths[2]),
        failed_row(paths[3], "decode failed", 0, 0),
        TrackFidelity {
            analysis_version: FIDELITY_ANALYSIS_VERSION + 1,
            ..masked(ready_row(paths[5], full_fidelity_facts()))
        },
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");

    let coverage = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
        .expect("coverage read works");
    assert_eq!(
        coverage.flagged, 2,
        "the masked Ready row and the Failed row are flagged"
    );

    let whole = store
        .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 100)
        .expect("page read works");
    assert_eq!(
        whole.len(),
        coverage.flagged,
        "one page over everything agrees with the coverage count"
    );

    let mut walked = Vec::new();
    let mut cursor = ListingWindow::Start;
    loop {
        let page = store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, cursor.clone(), 2)
            .expect("window read works");
        let exhausted = page.len() < 2;
        let last = page.last().map(|entry| entry.track.id.0.clone());
        walked.extend(page);
        if exhausted {
            break;
        }
        cursor = ListingWindow::after(last.expect("a full page has a last row"));
    }
    let walked_paths: Vec<&str> = walked
        .iter()
        .map(|entry| entry.track.id.0.as_str())
        .collect();
    let whole_paths: Vec<&str> = whole
        .iter()
        .map(|entry| entry.track.id.0.as_str())
        .collect();
    assert_eq!(
        walked_paths, whole_paths,
        "pages walked to exhaustion rebuild the same rows in the same order"
    );
}

#[test]
fn removing_a_track_removes_it_from_the_flagged_page() {
    let (_dir, _path, mut store, _changes) = open_store();
    let root_a = "m:\\flagged-cascade\\a";
    let paths = [
        "m:\\flagged-cascade\\a\\one.flac",
        "m:\\flagged-cascade\\a\\two.flac",
        "m:\\flagged-cascade\\b\\three.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        masked(ready_row(paths[0], full_fidelity_facts())),
        failed_row(paths[1], "decode failed", 0, 0),
        masked(ready_row(paths[2], full_fidelity_facts())),
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");
    assert_eq!(
        store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 100)
            .expect("page read works")
            .len(),
        3
    );

    let removed = store
        .remove_library_path(Path::new(root_a))
        .expect("removing the library path works");
    assert_eq!(removed, 2);
    let page_paths: Vec<String> = store
        .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 100)
        .expect("page read works")
        .into_iter()
        .map(|entry| entry.track.id.0)
        .collect();
    assert_eq!(
        page_paths,
        [paths[2].to_string()],
        "the removed root's flagged rows cascade away; the sibling root stays"
    );

    store.clear_library().expect("clearing the library works");
    assert!(
        store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 100)
            .expect("page read works")
            .is_empty(),
        "Clear Library empties the flagged page by cascade"
    );
}

#[test]
fn stamps_return_only_current_version_rows_by_track_id() {
    let (_dir, _path, mut store, _changes) = open_store();
    let paths = [
        "m:\\stamps\\ready.flac",
        "m:\\stamps\\silent.flac",
        "m:\\stamps\\failed.flac",
        "m:\\stamps\\stale.flac",
        "m:\\stamps\\missing.flac",
    ];
    seed_tracks(&mut store, &paths);
    let rows = [
        TrackFidelity {
            source_len: 111,
            source_mtime_nanos: 222,
            ..masked(ready_row(paths[0], full_fidelity_facts()))
        },
        TrackFidelity {
            source_len: 333,
            source_mtime_nanos: 444,
            ..silent_row(paths[1])
        },
        TrackFidelity {
            source_len: 555,
            source_mtime_nanos: 666,
            ..failed_row(paths[2], "decode failed", 555, 666)
        },
        TrackFidelity {
            analysis_version: FIDELITY_ANALYSIS_VERSION + 1,
            source_len: 777,
            source_mtime_nanos: 888,
            ..masked(ready_row(paths[3], full_fidelity_facts()))
        },
    ];
    store
        .upsert_fidelity_batch(&rows)
        .expect("seeding passports works");

    let stamps = store
        .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
        .expect("stamps query works");
    assert_eq!(stamps.len(), 3, "only rows at the requested version");
    assert_eq!(
        stamps.get(&TrackId(paths[0].to_string())),
        Some(&FidelityStamp {
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 111,
            source_mtime_nanos: 222,
        })
    );
    assert_eq!(
        stamps.get(&TrackId(paths[1].to_string())),
        Some(&FidelityStamp {
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 333,
            source_mtime_nanos: 444,
        })
    );
    assert_eq!(
        stamps.get(&TrackId(paths[2].to_string())),
        Some(&FidelityStamp {
            analysis_version: FIDELITY_ANALYSIS_VERSION,
            source_len: 555,
            source_mtime_nanos: 666,
        }),
        "failed rows carry their stamp for freshness planning"
    );
    assert!(!stamps.contains_key(&TrackId(paths[3].to_string())));
    assert!(!stamps.contains_key(&TrackId(paths[4].to_string())));

    let other = store
        .fidelity_stamps(FIDELITY_ANALYSIS_VERSION + 1)
        .expect("stamps query works at another version");
    assert_eq!(other.len(), 1);
    assert_eq!(
        other.get(&TrackId(paths[3].to_string())),
        Some(&FidelityStamp {
            analysis_version: FIDELITY_ANALYSIS_VERSION + 1,
            source_len: 777,
            source_mtime_nanos: 888,
        })
    );
}

#[test]
fn coverage_follows_cascade_removal_and_clear_library() {
    let (_dir, _path, mut store, _changes) = open_store();
    let root_a = "m:\\coverage\\gone";
    let paths = [
        "m:\\coverage\\gone\\ready.flac",
        "m:\\coverage\\gone\\silent.flac",
        "m:\\coverage\\kept\\failed.flac",
        "m:\\coverage\\kept\\missing.flac",
    ];
    seed_tracks(&mut store, &paths);
    store
        .upsert_fidelity_batch(&[
            masked(ready_row(paths[0], full_fidelity_facts())),
            silent_row(paths[1]),
            failed_row(paths[2], "decode failed", 0, 0),
        ])
        .expect("seeding passports works");
    assert_eq!(
        store
            .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
            .expect("coverage query works"),
        FidelityCoverage {
            total: 4,
            ready: 1,
            silent: 1,
            failed: 1,
            flagged: 2,
            unanalyzed: 1,
        }
    );

    assert_eq!(
        store
            .remove_library_path(Path::new(root_a))
            .expect("removing the library path works"),
        2
    );
    assert_eq!(
        store
            .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
            .expect("coverage query works"),
        FidelityCoverage {
            total: 2,
            ready: 0,
            silent: 0,
            failed: 1,
            flagged: 1,
            unanalyzed: 1,
        },
        "removing a Track drops its flagged contribution through the cascade"
    );

    assert_eq!(
        store.clear_library().expect("clearing the library works"),
        2
    );
    assert_eq!(
        store
            .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
            .expect("coverage query works"),
        FidelityCoverage::default(),
        "an empty library has no tracks to count"
    );
}

#[test]
fn fidelity_generation_and_notice_are_isolated_from_library_and_playlist_mutations() {
    let (_dir, _path, mut store, changes_rx) = open_store();
    let kept = "m:\\isolate\\keep.flac";
    let removed = "m:\\isolate\\gone\\track.flac";
    seed_tracks(&mut store, &[kept, removed]);

    let library_gen: StoreGeneration = store.library_generation();
    let playlist_gen: StoreGeneration = store.playlist_generation();
    let fidelity_gen: StoreGeneration = store.fidelity_generation();
    assert_eq!(library_gen.current(), 1, "the seeding scan bumped Library");
    assert_eq!(playlist_gen.current(), 0);
    assert_eq!(fidelity_gen.current(), 0);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Library(1)]);

    // A committed fidelity batch bumps only fidelity and emits only Fidelity.
    let row_kept = ready_row(kept, full_fidelity_facts());
    store
        .upsert_fidelity_batch(std::slice::from_ref(&row_kept))
        .expect("fidelity batch commits");
    assert_eq!(fidelity_gen.current(), 1);
    assert_eq!(
        library_gen.current(),
        1,
        "fidelity writes never bump Library"
    );
    assert_eq!(playlist_gen.current(), 0);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Fidelity(1)]);

    // Library mutations never bump fidelity or emit a fidelity notice.
    assert!(
        store
            .set_track_favorite(&TrackId(kept.to_string()), true)
            .expect("favorite toggle works")
    );
    assert_eq!(library_gen.current(), 2);
    assert_eq!(fidelity_gen.current(), 1);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Library(2)]);

    let playlist = store
        .create_playlist("Isolation session", &[])
        .expect("playlist creation works");
    assert_eq!(playlist_gen.current(), 1);
    assert_eq!(fidelity_gen.current(), 1);
    assert_eq!(
        drain_changes(&changes_rx),
        [] as [riff_library::domain::StoreChanged; 0]
    );

    assert_eq!(
        store
            .remove_library_path(Path::new("m:\\isolate\\gone"))
            .expect("removing a root works"),
        1
    );
    assert_eq!(library_gen.current(), 3);
    assert_eq!(fidelity_gen.current(), 1);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Library(3)]);

    assert_eq!(store.clear_library().expect("clear library works"), 1);
    assert_eq!(library_gen.current(), 4);
    assert_eq!(
        fidelity_gen.current(),
        1,
        "clear_library is a Library mutation and leaves fidelity alone"
    );
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Library(4)]);

    // A later fidelity write (after the Track is gone the row is simply new)
    // bumps only fidelity and leaves the Library counter where it was.
    seed_tracks(&mut store, &[kept]);
    assert_eq!(library_gen.current(), 5);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Library(5)]);
    let second = masked(TrackFidelity {
        analysis_version: 2,
        ..ready_row(kept, full_fidelity_facts())
    });
    store
        .upsert_fidelity_batch(std::slice::from_ref(&second))
        .expect("second fidelity batch commits");
    assert_eq!(fidelity_gen.current(), 2);
    assert_eq!(library_gen.current(), 5);
    assert_eq!(drain_changes(&changes_rx), vec![StoreChanged::Fidelity(2)]);
    assert_ne!(playlist.0, "");
}

/// Seed `count` Tracks and flagged Passport rows through raw inserts, so the
/// large walk-parity fixture (10k / 50k rows) is built quickly instead of
/// through 50,000 individual port calls. Every other row is flagged: a Ready
/// row with one finding bit; the interleaved rows are plain Ready rows with a
/// zero mask (never flagged) so the walk must skip them.
fn seed_large_flagged_fixture(store: &SqliteStore, count: usize) {
    store
        .with_connection(|conn| {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "INSERT OR IGNORE INTO artists (name) VALUES ('artist');
                 INSERT OR IGNORE INTO albums (album_artist, title) VALUES ('artist', 'album');",
            )?;
            let mut track_stmt = tx.prepare(
                "INSERT INTO tracks (
                    path, title, artist, album, album_artist, search_text,
                    album_artist_key, album_title_key)
                 VALUES (?1, ?1, 'Artist', 'Album', 'Artist', ?1, 'artist', 'album')",
            )?;
            let mut fidelity_stmt = tx.prepare(
                "INSERT INTO track_fidelity (
                    path, analysis_version, source_len, source_mtime_nanos,
                    status, error, computed_at_nanos, finding_mask)
                 VALUES (?1, ?2, 4096, 42, ?3, NULL, 77, ?4)",
            )?;
            for index in 0..count {
                let path = format!("m:\\bulk\\{index:06}.flac");
                track_stmt.execute([&path])?;
                let flagged = index % 2 == 0;
                let (status, mask) = if flagged {
                    ("ready", 1_i64)
                } else {
                    ("ready", 0_i64)
                };
                fidelity_stmt.execute(rusqlite::params![
                    &path,
                    i64::from(FIDELITY_ANALYSIS_VERSION),
                    status,
                    mask
                ])?;
            }
            drop(track_stmt);
            drop(fidelity_stmt);
            tx.commit()
        })
        .expect("seeding the large flagged fixture works");
}

/// Every flagged path in listing order, from one `Start` read of everything.
fn flagged_whole(store: &SqliteStore, limit: usize) -> Vec<String> {
    store
        .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, limit)
        .expect("whole read works")
        .into_iter()
        .map(|entry| entry.track.id.0)
        .collect()
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one fixture-size walk over forward, backward, key-page and plan shapes"
)]
fn flagged_walks_forward_and_backward_match_the_complete_ordered_set_at_10k() {
    flagged_walk_parity(10_000);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one fixture-size walk over forward, backward, key-page and plan shapes"
)]
fn flagged_walks_forward_and_backward_match_the_complete_ordered_set_at_50k() {
    flagged_walk_parity(50_000);
}

/// The walk-parity body shared by the 10k and 50k cases: the complete ordered
/// flagged set read from `Start` is rebuilt exactly by a forward walk (window
/// by window, `after` each window's last row), by a backward walk (window by
/// window, `before` each window's first row, returned in listing order), and
/// by the identity-only key-page walk; a limit larger than the remainder and a
/// window past the end behave as today.
const WALK_PARITY_LIMIT: usize = 50;
#[allow(
    clippy::too_many_lines,
    reason = "one fixture-size walk over forward, backward, key-page and boundary shapes"
)]
fn flagged_walk_parity(count: usize) {
    let (_dir, _path, store, _changes) = open_store();
    seed_large_flagged_fixture(&store, count);

    let flagged_total = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
        .expect("coverage read works")
        .flagged;
    assert_eq!(
        flagged_total,
        count.div_ceil(2),
        "half the fixture is flagged"
    );

    // The complete ordered set, read from the listing start.
    let whole = flagged_whole(&store, flagged_total);
    assert_eq!(whole.len(), flagged_total);
    assert!(
        whole.windows(2).all(|pair| pair[0] < pair[1]),
        "the listing is strictly path-ascending"
    );

    // Forward walk: `after` each window's last row until the listing ends.
    let mut forward = Vec::new();
    let mut cursor = ListingWindow::Start;
    loop {
        let page = store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, cursor.clone(), WALK_PARITY_LIMIT)
            .expect("forward window read works");
        let exhausted = page.len() < WALK_PARITY_LIMIT;
        let last = page.last().map(|entry| entry.track.id.0.clone());
        forward.extend(page.into_iter().map(|entry| entry.track.id.0));
        if exhausted {
            break;
        }
        cursor = ListingWindow::after(last.expect("a full window has a last row"));
    }
    assert_eq!(forward, whole, "the forward walk rebuilds the ordered set");

    // Backward walk: start at the last window (read `after` the row just
    // before it), then repeatedly read the window `before` the first row of
    // what is already held. Each `before` window comes back in listing
    // order, so prepending rebuilds the ordered set.
    let last_window_start = (flagged_total - 1) / WALK_PARITY_LIMIT * WALK_PARITY_LIMIT;
    let mut backward: Vec<String> = store
        .flagged_page(
            FIDELITY_ANALYSIS_VERSION,
            ListingWindow::after(whole[last_window_start - 1].clone()),
            WALK_PARITY_LIMIT,
        )
        .expect("the last window read works")
        .into_iter()
        .map(|entry| entry.track.id.0)
        .collect();
    assert_eq!(
        backward,
        &whole[last_window_start..],
        "the last window is the tail of the listing"
    );
    while backward.len() < whole.len() {
        let first = backward
            .first()
            .cloned()
            .expect("a non-empty backward walk has a first row");
        let page = store
            .flagged_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::before(first),
                WALK_PARITY_LIMIT,
            )
            .expect("backward window read works");
        let mut combined: Vec<String> = page.into_iter().map(|entry| entry.track.id.0).collect();
        combined.extend(backward);
        backward = combined;
    }
    assert_eq!(
        backward, whole,
        "the backward walk rebuilds the ordered set"
    );

    // Identity-only key pages walk the same listing and stay in lockstep with
    // the full rows.
    let mut key_walked = Vec::new();
    let mut cursor = ListingWindow::Start;
    loop {
        let page = store
            .flagged_keys_page(FIDELITY_ANALYSIS_VERSION, cursor.clone(), WALK_PARITY_LIMIT)
            .expect("key page read works");
        let exhausted = page.len() < WALK_PARITY_LIMIT;
        let last = page.last().cloned();
        key_walked.extend(page);
        if exhausted {
            break;
        }
        cursor = ListingWindow::after(last.expect("a full key page has a last identity"));
    }
    assert_eq!(
        key_walked, whole,
        "the key-page walk matches the ordered set"
    );

    // Backward key-page walk: start at the tail's window (read `after` the
    // row just before it), then read the nearest `before` chunk repeatedly.
    // Each `before` key page is the nearest rows before the cursor, in
    // listing order, so prepending rebuilds the ordered set.
    let mut backward_keys: Vec<String> = store
        .flagged_keys_page(
            FIDELITY_ANALYSIS_VERSION,
            ListingWindow::after(whole[last_window_start - 1].clone()),
            WALK_PARITY_LIMIT,
        )
        .expect("the tail key page reads")
        .into_iter()
        .collect();
    while backward_keys.len() < whole.len() {
        let first = backward_keys
            .first()
            .cloned()
            .expect("a non-empty backward key walk has a first identity");
        let page = store
            .flagged_keys_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::before(first),
                WALK_PARITY_LIMIT,
            )
            .expect("backward key page reads");
        let mut combined: Vec<String> = page;
        combined.extend(backward_keys);
        backward_keys = combined;
    }
    assert_eq!(
        backward_keys, whole,
        "the backward key-page walk rebuilds the ordered set"
    );

    // A limit larger than the remainder returns what is left.
    let tail = store
        .flagged_page(
            FIDELITY_ANALYSIS_VERSION,
            ListingWindow::after(whole[whole.len() - 3].clone()),
            1_000_000,
        )
        .expect("an oversized limit read works");
    assert_eq!(
        tail.len(),
        2,
        "the oversized limit returns the two remaining rows"
    );

    // Past the end is empty; the count read is the listing start with limit
    // zero, never a window.
    assert!(
        store
            .flagged_page(
                FIDELITY_ANALYSIS_VERSION,
                ListingWindow::after(whole[whole.len() - 1].clone()),
                WALK_PARITY_LIMIT,
            )
            .expect("past the end reads")
            .is_empty(),
        "an `after` anchor at the end is empty"
    );
    assert!(
        store
            .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, 0)
            .expect("zero limit reads")
            .is_empty(),
        "a zero limit is the count read and returns no rows"
    );
}

#[test]
fn the_flagged_window_read_is_a_range_seek_not_an_offset_rescan() {
    use riff_infra::store::fidelity::{
        FlaggedWindowShape, flagged_keys_page_sql, flagged_page_sql,
    };

    let (_dir, _path, store, _changes) = open_store();
    let plan = |sql: String, params: &[&dyn rusqlite::ToSql]| -> Vec<String> {
        store
            .with_connection(|conn| {
                let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let rows = stmt.query_map(params, |row| row.get::<_, String>(3))?;
                rows.collect()
            })
            .expect("plan reads")
    };

    // The `after` window read range-seeks the `tracks.path` primary key
    // index — a SEARCH, not a whole-table SCAN of tracks.
    let after_plan = plan(
        flagged_page_sql(FlaggedWindowShape::After),
        &[&1_i64, &50_i64, &"m:\\bulk\\000100.flac"],
    );
    assert!(
        after_plan
            .iter()
            .any(|line| line.contains("SEARCH t USING INDEX") && line.contains("path>")),
        "the after window range-seeks tracks.path: {}",
        after_plan.join("\n")
    );
    assert!(
        !after_plan.iter().any(|line| line.contains("SCAN t")),
        "the after window never scans tracks: {}",
        after_plan.join("\n")
    );

    // The `before` window read also range-seeks, through the subquery.
    let before_plan = plan(
        flagged_page_sql(FlaggedWindowShape::Before),
        &[&1_i64, &50_i64, &"m:\\bulk\\000100.flac"],
    );
    assert!(
        before_plan
            .iter()
            .any(|line| line.contains("SEARCH") && line.contains("path<")),
        "the before window range-seeks tracks.path: {}",
        before_plan.join("\n")
    );

    // The key-page walk is a path-ordered range seek over the same predicate.
    let keys_plan = plan(
        flagged_keys_page_sql(FlaggedWindowShape::After),
        &[&1_i64, &256_i64, &"m:\\bulk\\000100.flac"],
    );
    assert!(
        keys_plan
            .iter()
            .any(|line| line.contains("SEARCH") && line.contains("path>")),
        "the key-page walk range-seeks tracks.path: {}",
        keys_plan.join("\n")
    );

    // The backward key-page read is a `path<` range seek too.
    let before_keys_plan = plan(
        flagged_keys_page_sql(FlaggedWindowShape::Before),
        &[&1_i64, &256_i64, &"m:\\bulk\\000100.flac"],
    );
    assert!(
        before_keys_plan
            .iter()
            .any(|line| line.contains("SEARCH") && line.contains("path<")),
        "the backward key-page walk range-seeks tracks.path: {}",
        before_keys_plan.join("\n")
    );
}
