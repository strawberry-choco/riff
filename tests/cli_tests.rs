//! The one-shot CLI's integration suite: the real `riff` binary run as a
//! subprocess against a temporary Application Store.
//!
//! The process boundary is the single seam: every assertion is about what
//! the binary shows the user — its exit code, its stdout, its stderr — so
//! the suite survives a reorganization of the CLI's internal modules.
//!
//! The store is pointed at a temporary file through the store environment
//! override (`RIFF_N3_STORE`), the same override the headless fixture tests
//! use, so a run never touches a real library.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;

use tempfile::TempDir;

/// The compiled `riff` binary, located once per test run.
///
/// The binary belongs to the `riff-gui` package, so cargo does not export
/// `CARGO_BIN_EXE_riff` to this crate. The path is therefore derived from
/// the test binary's own location — cargo puts a package's binaries beside
/// the test binaries, one directory up from `deps/` — and the binary is
/// built on demand when it is not there yet.
static RIFF_BINARY: LazyLock<PathBuf> = LazyLock::new(locate_riff_binary);

/// The compiled `riff` binary's path.
fn riff_binary() -> &'static Path {
    &RIFF_BINARY
}

/// The `riff` binary's path, built fresh for this run.
///
/// The binary is always built, never merely located: a `riff` left over from
/// an earlier build would answer the assertions with the previous version's
/// behaviour, and cargo's own incremental build is a no-op when nothing has
/// changed.
fn locate_riff_binary() -> PathBuf {
    build_riff_binary()
}

/// The workspace root: the parent of this crate's directory.
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the test crate lives in the workspace root")
        .to_path_buf()
}

/// Build the `riff` binary and return the path cargo put it at.
///
/// cargo's `--message-format=json` output carries the artifact's own
/// `executable` path, so the answer does not depend on the target
/// directory's layout, the profile's name or the platform's binary suffix.
fn build_riff_binary() -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "build",
            "-p",
            "riff-gui",
            "--bin",
            "riff",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(workspace_root())
        .output()
        .expect("cargo is available to build the riff binary");
    assert!(
        output.status.success(),
        "building the riff binary failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" {
            continue;
        }
        let is_riff = message["target"]["name"] == "riff"
            && message["target"]["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin"));
        if is_riff && let Some(executable) = message["executable"].as_str() {
            return PathBuf::from(executable);
        }
    }
    panic!("cargo built the riff binary but reported no executable path:\n{stdout}");
}

/// One CLI run's observable outcome.
struct Run {
    /// The process's exit code.
    code: i32,
    /// What the process wrote to stdout.
    stdout: String,
    /// What the process wrote to stderr.
    stderr: String,
}

impl Run {
    /// The exit code, as a process exit status.
    fn code(&self) -> i32 {
        self.code
    }

    /// The stdout parsed as a JSON document.
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}): {}", self.stdout))
    }
}

/// Run the `riff` binary with `args` over the store at `store`.
///
/// The store environment override points the binary at the temporary store;
/// `env` adds further environment entries (the logging level, for instance).
fn run_cli(store: &Path, env: &[(&str, &str)], args: &[&str]) -> Run {
    let output: Output = Command::new(riff_binary())
        .args(args)
        .env("RIFF_N3_STORE", store)
        .envs(env.iter().copied())
        .output()
        .expect("the riff binary runs");
    Run {
        code: output.status.code().expect("the process exited normally"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A temporary directory holding an empty Application Store.
fn temp_store() -> TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

/// The store file inside a temporary directory.
fn store_file(dir: &TempDir) -> PathBuf {
    dir.path().join("riff.sqlite3")
}

/// The path as the CLI argument form.
fn arg(path: &Path) -> &str {
    path.to_str().expect("the path is valid UTF-8")
}

/// The metadata a WAV fixture carries in its RIFF `LIST`/`INFO` chunk.
struct WavTags<'a> {
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    genre: &'a str,
}

/// Write a tiny but fully valid PCM WAV file (0.1 s of mono 8 kHz audio)
/// carrying `tags` in a RIFF `LIST`/`INFO` chunk, so the real scanner and
/// metadata reader have a real audio file with real metadata to work on.
fn write_wav_fixture(path: &Path, tags: &WavTags<'_>) {
    const SAMPLES: u32 = 800; // 0.1 s at 8 kHz
    let data_size = SAMPLES * 2; // 16-bit mono

    let mut body = Vec::new();
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    body.extend_from_slice(&1u16.to_le_bytes()); // PCM
    body.extend_from_slice(&1u16.to_le_bytes()); // mono
    body.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
    body.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
    body.extend_from_slice(&2u16.to_le_bytes()); // block align
    body.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..SAMPLES {
        let sample = ((i % 100) as i16).wrapping_mul(64);
        body.extend_from_slice(&sample.to_le_bytes());
    }

    let mut info = b"INFO".to_vec();
    for (tag, value) in [
        (b"INAM", tags.title),
        (b"IART", tags.artist),
        (b"IPRD", tags.album),
        (b"IGNR", tags.genre),
    ] {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        if bytes.len() % 2 != 0 {
            bytes.push(0);
        }
        info.extend_from_slice(tag);
        info.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        info.extend_from_slice(&bytes);
    }
    body.extend_from_slice(b"LIST");
    body.extend_from_slice(&(info.len() as u32).to_le_bytes());
    body.extend_from_slice(&info);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(&body);
    std::fs::write(path, bytes).expect("the WAV fixture is writable");
}

/// A temporary music folder holding one tagged WAV fixture.
fn music_fixture() -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    write_wav_fixture(
        &music.join("track.wav"),
        &WavTags {
            title: "Fixture Title",
            artist: "Test Artist",
            album: "Test Album",
            genre: "Rock",
        },
    );
    (dir, music)
}

/// A temporary music folder holding two tagged WAV fixtures, for paging
/// tests.
fn two_track_fixture() -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    write_wav_fixture(
        &music.join("alpha.wav"),
        &WavTags {
            title: "Alpha Title",
            artist: "Test Artist",
            album: "Test Album",
            genre: "Rock",
        },
    );
    write_wav_fixture(
        &music.join("beta.wav"),
        &WavTags {
            title: "Beta Title",
            artist: "Test Artist",
            album: "Test Album",
            genre: "Rock",
        },
    );
    (dir, music)
}

/// The canonical plain form of a fixture path, which is how the store
/// indexes it (canonicalize, then the shared verbatim peel).
fn canonical(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).expect("the fixture path exists");
    riff_backend::app::peel_verbatim_prefix(&canonical.to_string_lossy())
}

/// Register `music` and scan it, returning the store the caller keeps.
fn add_and_scan(store: &Path, music: &Path) -> Run {
    let added = run_cli(store, &[], &["path", "add", arg(music)]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    run_cli(store, &[], &["scan", arg(music), "--json"])
}

#[test]
fn the_top_level_help_lists_the_nouns_and_exits_zero() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["--help"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("library"),
        "the help lists the library noun: {}",
        run.stdout
    );
    assert!(
        run.stdout.contains("--json"),
        "the help lists the global --json flag: {}",
        run.stdout
    );
    assert!(
        run.stdout.contains("--store"),
        "the help lists the global --store flag: {}",
        run.stdout
    );
}

#[test]
fn the_noun_help_and_the_command_help_exit_zero() {
    let dir = temp_store();
    let store = store_file(&dir);

    let noun = run_cli(&store, &[], &["library", "--help"]);
    assert_eq!(noun.code(), 0, "stderr: {}", noun.stderr);
    assert!(
        noun.stdout.contains("stats"),
        "the noun help lists the stats verb: {}",
        noun.stdout
    );

    let command = run_cli(&store, &[], &["library", "stats", "--help"]);
    assert_eq!(command.code(), 0, "stderr: {}", command.stderr);
    assert!(
        command.stdout.contains("stats"),
        "the command help names the command: {}",
        command.stdout
    );
}

#[test]
fn a_bare_noun_is_a_usage_error_with_its_help_on_stderr() {
    let dir = temp_store();
    let store = store_file(&dir);

    for noun in ["library", "path"] {
        let run = run_cli(&store, &[], &[noun]);
        assert_eq!(
            run.code(),
            2,
            "a bare noun is a usage error: {} / {}",
            noun,
            run.stderr
        );
        assert!(
            run.stdout.is_empty(),
            "a bare noun writes nothing to stdout: {}",
            run.stdout
        );
        assert!(
            run.stderr.contains("Usage:"),
            "the help reaches stderr for {noun}: {}",
            run.stderr
        );
    }
}

#[test]
fn the_version_prints_the_binary_version_and_exits_zero() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["--version"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.trim().starts_with("riff "),
        "the version names the binary and its version: {}",
        run.stdout
    );
}

#[test]
fn an_unknown_subcommand_is_a_usage_error() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["nonsense"]);
    assert_eq!(run.code(), 2, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("nonsense"),
        "the usage error names the unknown subcommand: {}",
        run.stderr
    );
    assert!(
        run.stdout.is_empty(),
        "a usage error writes nothing to stdout: {}",
        run.stdout
    );
}

#[test]
fn an_unknown_flag_is_a_usage_error() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["library", "stats", "--nonsense"]);
    assert_eq!(run.code(), 2, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("--nonsense"),
        "the usage error names the unknown flag: {}",
        run.stderr
    );
    assert!(
        run.stdout.is_empty(),
        "a usage error writes nothing to stdout: {}",
        run.stdout
    );
}

#[test]
fn library_stats_prints_one_json_document_on_an_empty_store() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["--json", "library", "stats"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);

    let json = run.json();
    assert_eq!(json["tracks"], 0);
    assert_eq!(json["artists"], 0);
    assert_eq!(json["albums"], 0);
    assert_eq!(json["genres"], 0);
    assert_eq!(json["flagged"], 0);
    assert_eq!(json["playlists"], 0);
    assert!(
        json["last_scan"].is_null(),
        "an empty store has no last scan: {json}"
    );
}

#[test]
fn library_stats_prints_human_text_on_an_empty_store() {
    let dir = temp_store();
    let run = run_cli(&store_file(&dir), &[], &["library", "stats"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("Tracks") && run.stdout.contains('0'),
        "the human report names the counts: {}",
        run.stdout
    );
    assert!(
        run.stdout.to_lowercase().contains("last scan"),
        "the human report names the last scan: {}",
        run.stdout
    );
    assert!(
        run.stdout.to_lowercase().contains("never"),
        "an empty store reports no last scan: {}",
        run.stdout
    );
}

#[test]
fn the_json_flag_works_before_and_after_the_subcommand() {
    let dir = temp_store();
    let store = store_file(&dir);

    let before = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(before.code(), 0, "stderr: {}", before.stderr);
    let after = run_cli(&store, &[], &["library", "stats", "--json"]);
    assert_eq!(after.code(), 0, "stderr: {}", after.stderr);

    assert_eq!(
        before.json(),
        after.json(),
        "the global --json flag answers the same document on either side of the subcommand"
    );
}

#[test]
fn stdout_stays_pure_while_logging_is_enabled() {
    let dir = temp_store();
    let run = run_cli(
        &store_file(&dir),
        &[("RUST_LOG", "trace")],
        &["--json", "library", "stats"],
    );
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    // The parse is the assertion: a log line on stdout would break it.
    let _json = run.json();
}

#[test]
fn the_store_flag_points_the_command_at_another_store() {
    let dir = temp_store();
    let store = store_file(&dir);
    let run = run_cli(
        &store,
        &[],
        &[
            "--store",
            store.to_str().unwrap(),
            "library",
            "stats",
            "--json",
        ],
    );
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert_eq!(run.json()["tracks"], 0);
}

#[test]
fn a_store_failure_is_an_english_sentence_on_stderr() {
    // A directory is not a database file: the store cannot open it, and the
    // failure carries a keyed message. The CLI renders that key from the
    // compiled dictionaries, with no UI engine running.
    let dir = temp_store();
    let store = dir.path().join("not-a-database");
    std::fs::create_dir(&store).expect("the path exists as a directory");

    let run = run_cli(&store, &[], &["library", "stats"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stdout.is_empty(),
        "a failure writes nothing to stdout: {}",
        run.stdout
    );
    // The error line is the CLI's own shape, `error: <message>`. The store
    // adapter logs its own diagnostics to stderr as well, so the assertion
    // looks for the error line among them.
    let error_line = run
        .stderr
        .lines()
        .find(|line| line.starts_with("error: "))
        .unwrap_or_else(|| panic!("the failure is reported on stderr: {}", run.stderr));
    assert!(
        error_line.contains("Invalid operation"),
        "the keyed message renders as its English dictionary sentence: {error_line}"
    );
}

// --- `path` noun -----------------------------------------------------------

#[test]
fn path_list_is_empty_on_a_fresh_store() {
    let dir = temp_store();
    let store = store_file(&dir);

    let json = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    assert_eq!(json.json(), serde_json::json!([]));

    let human = run_cli(&store, &[], &["path", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.is_empty(),
        "an empty listing prints nothing: {}",
        human.stdout
    );
}

#[test]
fn path_add_and_list_round_trip() {
    let dir = temp_store();
    let store = store_file(&dir);
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");

    let added = run_cli(&store, &[], &["path", "add", arg(&music), "--json"]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    let record = added.json();
    assert_eq!(record["label"], "music");
    assert_eq!(record["kind"], "local");
    assert_eq!(record["forgotten"], false);
    assert_eq!(record["path"], canonical(&music));

    // Re-adding the same folder is a no-op: one record, the same id.
    let again = run_cli(&store, &[], &["path", "add", arg(&music), "--json"]);
    assert_eq!(again.code(), 0, "stderr: {}", again.stderr);
    assert_eq!(again.json()["id"], record["id"]);

    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(listed.code(), 0, "stderr: {}", listed.stderr);
    let records = listed.json();
    let rows = records.as_array().expect("path list answers an array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], record["id"]);
    assert_eq!(rows[0]["label"], "music");
    assert_eq!(rows[0]["path"], canonical(&music));
    assert_eq!(rows[0]["kind"], "local");
    assert_eq!(rows[0]["watch"], "disabled");
    assert_eq!(rows[0]["forgotten"], false);
    assert!(
        rows[0]["status"].is_string(),
        "the listing carries a readiness: {}",
        rows[0]
    );

    let human = run_cli(&store, &[], &["path", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("music") && human.stdout.contains("local"),
        "the human table names the record: {}",
        human.stdout
    );
}

#[test]
fn path_remove_requires_force() {
    let dir = temp_store();
    let store = store_file(&dir);
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    let added = run_cli(&store, &[], &["path", "add", arg(&music)]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);

    let refused = run_cli(&store, &[], &["path", "remove", arg(&music)]);
    assert_eq!(refused.code(), 1, "stdout: {}", refused.stdout);
    assert!(
        refused.stdout.is_empty(),
        "a refusal writes nothing to stdout: {}",
        refused.stdout
    );
    assert!(
        refused.stderr.contains("--force"),
        "the refusal names the flag: {}",
        refused.stderr
    );

    // The record is still there: a refused removal changed nothing.
    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(listed.json().as_array().unwrap().len(), 1);
}

#[test]
fn path_remove_force_retires_the_path_and_its_rows() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.json()["tracks"], 1, "the scan catalogued one track");

    let removed = run_cli(
        &store,
        &[],
        &["path", "remove", arg(&music), "--force", "--json"],
    );
    assert_eq!(removed.code(), 0, "stderr: {}", removed.stderr);
    assert_eq!(removed.json()["removed"]["label"], "music");

    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(listed.json(), serde_json::json!([]), "the record is gone");
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(
        stats.json()["tracks"],
        0,
        "the catalogued rows went with the record"
    );
}

#[test]
fn path_forget_and_restore_round_trip() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let added = run_cli(&store, &[], &["--json", "path", "list"]);
    let id = added.json()[0]["id"]
        .as_str()
        .expect("the record carries an id")
        .to_string();

    let forgot = run_cli(&store, &[], &["path", "forget", arg(&music), "--json"]);
    assert_eq!(forgot.code(), 0, "stderr: {}", forgot.stderr);
    assert_eq!(forgot.json()["forgotten"], true);

    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(
        listed.json()[0]["forgotten"],
        true,
        "the record stays listed, marked forgotten"
    );
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(
        stats.json()["tracks"],
        1,
        "forgetting keeps the catalogued rows"
    );

    let restored = run_cli(
        &store,
        &[],
        &["path", "restore", &id, arg(&music), "--json"],
    );
    assert_eq!(restored.code(), 0, "stderr: {}", restored.stderr);
    assert_eq!(restored.json()["forgotten"], false);
    assert_eq!(restored.json()["id"], id);
}

#[test]
fn path_kind_and_watch_are_visible_in_list() {
    let dir = temp_store();
    let store = store_file(&dir);
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");

    let added = run_cli(
        &store,
        &[],
        &[
            "path",
            "add",
            arg(&music),
            "--kind",
            "network",
            "--watch",
            "--json",
        ],
    );
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    assert_eq!(added.json()["kind"], "network");
    assert_eq!(added.json()["watch"], "enabled");

    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(listed.json()[0]["kind"], "network");
    assert_eq!(listed.json()[0]["watch"], "enabled");

    let off = run_cli(
        &store,
        &[],
        &["path", "watch", arg(&music), "off", "--json"],
    );
    assert_eq!(off.code(), 0, "stderr: {}", off.stderr);
    assert_eq!(off.json()["watch"], "disabled");

    let on = run_cli(&store, &[], &["path", "watch-all", "on", "--json"]);
    assert_eq!(on.code(), 0, "stderr: {}", on.stderr);
    let listed = run_cli(&store, &[], &["--json", "path", "list"]);
    assert_eq!(
        listed.json()[0]["watch"],
        "enabled",
        "watch-all turned every root on"
    );

    let kind = run_cli(
        &store,
        &[],
        &["path", "kind", arg(&music), "local", "--json"],
    );
    assert_eq!(kind.code(), 0, "stderr: {}", kind.stderr);
    assert_eq!(kind.json()["kind"], "local");
}

#[test]
fn path_network_identity_sets_and_clears() {
    let dir = temp_store();
    let store = store_file(&dir);
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");

    let added = run_cli(
        &store,
        &[],
        &["path", "add", arg(&music), "--kind", "network", "--json"],
    );
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    assert_eq!(added.json()["identity"], serde_json::Value::Null);

    let set = run_cli(
        &store,
        &[],
        &["path", "network-identity", arg(&music), "share-1", "--json"],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    assert_eq!(set.json()["identity"], "share-1");

    let cleared = run_cli(
        &store,
        &[],
        &["path", "network-identity", arg(&music), "--json"],
    );
    assert_eq!(cleared.code(), 0, "stderr: {}", cleared.stderr);
    assert_eq!(
        cleared.json()["identity"],
        serde_json::Value::Null,
        "an absent identity clears the configured value"
    );
}

#[test]
fn path_unknown_paths_and_ids_fail() {
    let dir = temp_store();
    let store = store_file(&dir);
    let missing = dir.path().join("not-registered");

    for args in [
        vec!["path", "kind", arg(&missing), "local"],
        vec!["path", "watch", arg(&missing), "on"],
        vec!["path", "forget", arg(&missing)],
        vec!["path", "network-identity", arg(&missing), "share-1"],
        vec!["path", "remove", arg(&missing), "--force"],
    ] {
        let run = run_cli(&store, &[], &args);
        assert_eq!(run.code(), 1, "{args:?} must fail: stdout {}", run.stdout);
        assert!(
            run.stderr.contains("no Library Path matches"),
            "{args:?} names the unknown path: {}",
            run.stderr
        );
    }

    let restored = run_cli(
        &store,
        &[],
        &["path", "restore", "lp-does-not-exist", arg(&missing)],
    );
    assert_eq!(restored.code(), 1, "stdout: {}", restored.stdout);
    assert!(
        restored.stderr.contains("lp-does-not-exist"),
        "the refusal names the unknown id: {}",
        restored.stderr
    );
}

// --- `scan` noun -----------------------------------------------------------

#[test]
fn scan_reports_a_complete_result_for_a_registered_fixture() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);

    let run = add_and_scan(&store, &music);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let results = run.json();
    let rows = results.as_array().expect("scan answers an array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "complete");
    assert_eq!(rows[0]["file_count"], 1);
    assert!(rows[0]["error"].is_null(), "a complete scan has no error");
    assert_eq!(rows[0]["path"], canonical(&music));

    // The scan committed its batch: the library now reports one track.
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.code(), 0, "stderr: {}", stats.stderr);
    assert_eq!(stats.json()["tracks"], 1);
}

#[test]
fn scan_with_no_arguments_scans_every_active_root() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let added = run_cli(&store, &[], &["path", "add", arg(&music)]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);

    let run = run_cli(&store, &[], &["scan", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let results = run.json();
    let rows = results.as_array().expect("scan answers an array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "complete");
    assert_eq!(rows[0]["file_count"], 1);
}

#[test]
fn scan_with_an_empty_registry_fails() {
    let dir = temp_store();
    let store = store_file(&dir);
    let run = run_cli(&store, &[], &["scan"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("no Library Path"),
        "the refusal names the empty registry: {}",
        run.stderr
    );
}

#[test]
fn scan_of_an_unregistered_path_fails_without_starting() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);

    let run = run_cli(&store, &[], &["scan", arg(&music)]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("no active Library Path matches"),
        "the refusal names the unregistered path: {}",
        run.stderr
    );

    // No scan started: the collection is still empty.
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.json()["tracks"], 0);
}

#[test]
fn scan_reports_a_failed_root_and_exits_one() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    // A Network root whose configured identity matches no volume is not
    // available: the scan refuses it and reports why.
    let added = run_cli(
        &store,
        &[],
        &["path", "add", arg(&music), "--kind", "network", "--json"],
    );
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    let identity = run_cli(
        &store,
        &[],
        &[
            "path",
            "network-identity",
            arg(&music),
            "unmatched-identity",
            "--json",
        ],
    );
    assert_eq!(identity.code(), 0, "stderr: {}", identity.stderr);

    let run = run_cli(&store, &[], &["scan", arg(&music), "--json"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    let results = run.json();
    let rows = results.as_array().expect("scan answers an array");
    assert_eq!(rows.len(), 1, "the full report is still printed");
    assert_eq!(rows[0]["status"], "failed");
    assert!(
        rows[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("unavailable")),
        "the failed root carries its reason: {}",
        rows[0]
    );
}

#[test]
fn scan_human_output_names_the_root_and_its_file_count() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let added = run_cli(&store, &[], &["path", "add", arg(&music)]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);

    let run = run_cli(&store, &[], &["scan", arg(&music)]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("complete") && run.stdout.contains('1'),
        "the human report names the status and the file count: {}",
        run.stdout
    );
}

// --- `library` read commands ----------------------------------------------

#[test]
fn library_tracks_is_empty_on_a_fresh_store() {
    let dir = temp_store();
    let store = store_file(&dir);

    let json = run_cli(&store, &[], &["--json", "library", "tracks"]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    assert_eq!(json.json(), serde_json::json!([]));

    let human = run_cli(&store, &[], &["library", "tracks"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.is_empty(),
        "an empty listing prints nothing: {}",
        human.stdout
    );
}

#[test]
fn library_listings_are_empty_on_a_fresh_store() {
    let dir = temp_store();
    let store = store_file(&dir);
    for noun in ["artists", "albums", "genres", "flagged"] {
        let json = run_cli(&store, &[], &["--json", "library", noun]);
        assert_eq!(json.code(), 0, "{noun} stderr: {}", json.stderr);
        assert_eq!(
            json.json(),
            serde_json::json!([]),
            "{noun} is an empty array"
        );

        let human = run_cli(&store, &[], &["library", noun]);
        assert_eq!(human.code(), 0, "{noun} stderr: {}", human.stderr);
        assert!(
            human.stdout.is_empty(),
            "{noun} prints nothing when empty: {}",
            human.stdout
        );
    }
}

#[test]
fn library_folder_is_empty_for_an_empty_folder() {
    let dir = temp_store();
    let store = store_file(&dir);
    let folder = dir.path().join("empty");
    std::fs::create_dir_all(&folder).expect("the folder is writable");

    let json = run_cli(&store, &[], &["--json", "library", "folder", arg(&folder)]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    let value = json.json();
    assert_eq!(value["folders"], serde_json::json!([]));
    assert_eq!(value["tracks"], serde_json::json!([]));

    let human = run_cli(&store, &[], &["library", "folder", arg(&folder)]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.is_empty(),
        "an empty folder listing prints nothing: {}",
        human.stdout
    );
}

#[test]
fn library_track_and_passport_fail_for_an_unknown_id() {
    let dir = temp_store();
    let store = store_file(&dir);

    let track = run_cli(&store, &[], &["library", "track", "no-such-track"]);
    assert_eq!(track.code(), 1, "stdout: {}", track.stdout);
    assert!(
        track.stderr.contains("no-such-track"),
        "the refusal names the unknown id: {}",
        track.stderr
    );

    let passport = run_cli(&store, &[], &["library", "passport", "no-such-track"]);
    assert_eq!(passport.code(), 1, "stdout: {}", passport.stdout);
    assert!(
        passport.stderr.contains("no-such-track"),
        "the refusal names the unknown id: {}",
        passport.stderr
    );
}

#[test]
fn library_tracks_after_scanning_the_fixture() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let tracks = run_cli(&store, &[], &["--json", "library", "tracks"]);
    assert_eq!(tracks.code(), 0, "stderr: {}", tracks.stderr);
    let rows = tracks.json();
    let array = rows.as_array().expect("tracks answers an array");
    assert_eq!(array.len(), 1);
    let track = &array[0];

    let expected = canonical(&music.join("track.wav"));
    assert_eq!(track["id"], expected, "the id is the full file path");
    assert_eq!(track["path"], expected, "the path is the full file path");
    for field in [
        "title",
        "artist",
        "album",
        "album_artist",
        "genre",
        "year",
        "track_number",
        "disc_number",
        "duration",
        "sample_rate",
        "channels",
        "play_count",
        "favorite",
        "last_played",
        "date_added",
    ] {
        assert!(
            track.get(field).is_some(),
            "the track carries {field}: {track}"
        );
    }
    assert_eq!(track["title"], "Fixture Title");
    assert_eq!(track["artist"], "Test Artist");
    assert_eq!(track["album"], "Test Album");
    assert_eq!(track["genre"], "Rock");
    assert_eq!(track["sample_rate"], 8000);
    assert_eq!(track["channels"], 1);
    assert_eq!(track["play_count"], 0);
    assert_eq!(track["favorite"], false);
    assert!(track["duration"].as_f64().is_some_and(|d| d > 0.0));
    assert!(track["date_added"].as_u64().is_some());

    let human = run_cli(&store, &[], &["library", "tracks"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("Fixture Title") && human.stdout.contains("Test Artist"),
        "the human table names the track: {}",
        human.stdout
    );
}

#[test]
fn library_track_prints_one_tracks_full_metadata() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = canonical(&music.join("track.wav"));

    let json = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    let track = json.json();
    assert_eq!(track["id"], id);
    assert_eq!(track["title"], "Fixture Title");
    assert_eq!(track["sample_rate"], 8000);

    let human = run_cli(&store, &[], &["library", "track", &id]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    for label in [
        "Sample rate",
        "Channels",
        "Duration",
        "Favorite",
        "Date added",
    ] {
        assert!(
            human.stdout.contains(label),
            "the human readout names {label}: {}",
            human.stdout
        );
    }
}

#[test]
fn library_entities_after_scanning_the_fixture() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let artists = run_cli(&store, &[], &["--json", "library", "artists"]);
    assert_eq!(artists.code(), 0, "stderr: {}", artists.stderr);
    assert_eq!(artists.json()[0]["name"], "Test Artist");
    assert_eq!(artists.json()[0]["albums"][0], "Test Artist - Test Album");

    let albums = run_cli(&store, &[], &["--json", "library", "albums"]);
    assert_eq!(albums.code(), 0, "stderr: {}", albums.stderr);
    assert_eq!(albums.json()[0]["title"], "Test Album");
    assert_eq!(albums.json()[0]["artist"], "Test Artist");
    assert_eq!(
        albums.json()[0]["tracks"][0],
        canonical(&music.join("track.wav"))
    );

    let genres = run_cli(&store, &[], &["--json", "library", "genres"]);
    assert_eq!(genres.code(), 0, "stderr: {}", genres.stderr);
    assert_eq!(genres.json()[0]["genre"], "Rock");
    assert_eq!(genres.json()[0]["tracks"], 1);

    for (noun, expected) in [
        ("artists", "Test Artist"),
        ("albums", "Test Album"),
        ("genres", "Rock"),
    ] {
        let human = run_cli(&store, &[], &["library", noun]);
        assert_eq!(human.code(), 0, "{noun} stderr: {}", human.stderr);
        assert!(
            human.stdout.contains(expected),
            "the {noun} table names {expected}: {}",
            human.stdout
        );
    }
}

#[test]
fn library_folder_lists_subfolders_and_tracks() {
    let (dir, music) = music_fixture();
    let sub = music.join("sub");
    std::fs::create_dir_all(&sub).expect("the subfolder is writable");
    write_wav_fixture(
        &sub.join("nested.wav"),
        &WavTags {
            title: "Nested Title",
            artist: "Test Artist",
            album: "Test Album",
            genre: "Rock",
        },
    );
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let json = run_cli(&store, &[], &["--json", "library", "folder", arg(&music)]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    let value = json.json();
    let folders = value["folders"].as_array().expect("folders is an array");
    assert_eq!(folders.len(), 1, "the subfolder holding audio is listed");
    assert_eq!(folders[0], canonical(&sub));
    let tracks = value["tracks"].as_array().expect("tracks is an array");
    assert_eq!(tracks.len(), 1, "only the direct tracks are listed");
    assert_eq!(tracks[0]["id"], canonical(&music.join("track.wav")));

    let human = run_cli(&store, &[], &["library", "folder", arg(&music)]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("folder") && human.stdout.contains("track"),
        "the human listing names both kinds: {}",
        human.stdout
    );
}

#[test]
fn library_flagged_is_empty_without_a_fidelity_pass() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let flagged = run_cli(&store, &[], &["--json", "library", "flagged"]);
    assert_eq!(flagged.code(), 0, "stderr: {}", flagged.stderr);
    assert_eq!(flagged.json(), serde_json::json!([]));
}

#[test]
fn library_passport_fails_before_any_fidelity_pass() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = canonical(&music.join("track.wav"));

    let passport = run_cli(&store, &[], &["library", "passport", &id]);
    assert_eq!(passport.code(), 1, "stdout: {}", passport.stdout);
    assert!(
        passport.stderr.contains("Fidelity Passport"),
        "the refusal names the missing passport: {}",
        passport.stderr
    );
}

#[test]
fn library_tracks_query_sort_limit_and_offset() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    // `--limit 0` means every track; the default cap is 50.
    let all = run_cli(
        &store,
        &[],
        &["--json", "library", "tracks", "--limit", "0"],
    );
    assert_eq!(all.json().as_array().unwrap().len(), 2);

    let limited = run_cli(
        &store,
        &[],
        &["--json", "library", "tracks", "--limit", "1"],
    );
    assert_eq!(limited.json().as_array().unwrap().len(), 1);

    let second = run_cli(
        &store,
        &[],
        &[
            "--json", "library", "tracks", "--offset", "1", "--limit", "1",
        ],
    );
    assert_eq!(second.json().as_array().unwrap().len(), 1);
    assert_ne!(
        second.json()[0]["id"],
        limited.json()[0]["id"],
        "the offset skips the first row"
    );

    let queried = run_cli(
        &store,
        &[],
        &["--json", "library", "tracks", "--query", "Alpha"],
    );
    let rows = queried.json();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["title"], "Alpha Title");

    let missing = run_cli(
        &store,
        &[],
        &["--json", "library", "tracks", "--query", "no-such-query"],
    );
    assert_eq!(missing.json(), serde_json::json!([]));

    let missing_human = run_cli(
        &store,
        &[],
        &["library", "tracks", "--query", "no-such-query"],
    );
    assert!(
        missing_human.stdout.is_empty(),
        "an empty query result prints nothing: {}",
        missing_human.stdout
    );

    let sorted = run_cli(
        &store,
        &[],
        &["--json", "library", "tracks", "--sort", "title-desc"],
    );
    assert_eq!(sorted.json().as_array().unwrap().len(), 2);
    assert_eq!(sorted.json()[0]["title"], "Beta Title");

    // The same paging in human mode: a header row and one data row.
    let human = run_cli(&store, &[], &["library", "tracks", "--limit", "1"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert_eq!(
        human.stdout.lines().count(),
        2,
        "one header plus one row: {}",
        human.stdout
    );
}

#[test]
fn library_tracks_json_stays_pure_while_logging_is_enabled() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let run = run_cli(
        &store,
        &[("RUST_LOG", "trace")],
        &["--json", "library", "tracks"],
    );
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    // The parse is the assertion: a log line on stdout would break it.
    let rows = run.json();
    assert_eq!(rows.as_array().unwrap().len(), 1);
}

/// A temporary music folder holding a copy of a committed FLAC fixture, so
/// the tag tests have a real audio file whose bytes stay unchanged.
fn flac_fixture() -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/duplicate-detection/audio/main.flac");
    std::fs::copy(&source, music.join("main.flac")).expect("the FLAC fixture is copyable");
    (dir, music)
}

/// The track ids a scanned fixture answered with.
fn track_ids(store: &Path) -> Vec<String> {
    let run = run_cli(store, &[], &["--json", "library", "tracks"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    run.json()
        .as_array()
        .expect("tracks answers an array")
        .iter()
        .map(|track| track["id"].as_str().expect("a track id").to_string())
        .collect()
}

/// Create a playlist and answer its id.
fn create_playlist(store: &Path, name: &str, tracks: &[&str]) -> String {
    let mut args = vec!["playlist", "create", name, "--json"];
    for track in tracks {
        args.push("--track");
        args.push(track);
    }
    let run = run_cli(store, &[], &args);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    run.json()["id"].as_str().expect("the new id").to_string()
}

// --- `playlist` noun -------------------------------------------------------

#[test]
fn playlist_list_is_empty_on_a_fresh_store() {
    let dir = temp_store();
    let store = store_file(&dir);

    let json = run_cli(&store, &[], &["--json", "playlist", "list"]);
    assert_eq!(json.code(), 0, "stderr: {}", json.stderr);
    assert_eq!(json.json(), serde_json::json!([]));

    let human = run_cli(&store, &[], &["playlist", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.is_empty(),
        "an empty listing prints nothing: {}",
        human.stdout
    );
}

#[test]
fn playlist_create_list_and_show_round_trip() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let ids = track_ids(&store);
    assert_eq!(ids.len(), 2);

    // With initial tracks.
    let with_tracks = run_cli(
        &store,
        &[],
        &[
            "playlist",
            "create",
            "Road Trip",
            "--track",
            &ids[0],
            "--json",
        ],
    );
    assert_eq!(with_tracks.code(), 0, "stderr: {}", with_tracks.stderr);
    let id = with_tracks.json()["id"]
        .as_str()
        .expect("the new id")
        .to_string();
    assert_eq!(with_tracks.json()["name"], "Road Trip");
    assert_eq!(with_tracks.json()["track_count"], 1);

    // Without initial tracks.
    let empty = run_cli(&store, &[], &["playlist", "create", "Empty", "--json"]);
    assert_eq!(empty.code(), 0, "stderr: {}", empty.stderr);
    assert_eq!(empty.json()["track_count"], 0);

    let listed = run_cli(&store, &[], &["--json", "playlist", "list"]);
    assert_eq!(listed.code(), 0, "stderr: {}", listed.stderr);
    let rows = listed.json();
    let array = rows.as_array().expect("playlist list answers an array");
    assert_eq!(array.len(), 2);
    let row = array
        .iter()
        .find(|row| row["id"] == id.as_str())
        .expect("the created playlist is listed");
    assert_eq!(row["name"], "Road Trip");
    assert_eq!(row["track_count"], 1);
    assert!(
        row["created_at"].as_u64().is_some(),
        "the listing carries the creation time: {row}"
    );

    let shown = run_cli(&store, &[], &["--json", "playlist", "show", &id]);
    assert_eq!(shown.code(), 0, "stderr: {}", shown.stderr);
    let view = shown.json();
    assert_eq!(view["name"], "Road Trip");
    let entries = view["entries"].as_array().expect("entries is an array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], ids[0].as_str());
    assert_eq!(entries[0]["valid"], true);
    assert_eq!(entries[0]["track"]["title"], "Alpha Title");

    let human = run_cli(&store, &[], &["playlist", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("Road Trip"),
        "the human table names the playlist: {}",
        human.stdout
    );
}

#[test]
fn playlist_add_skips_duplicates_and_show_keeps_entry_order() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let ids = track_ids(&store);

    let id = create_playlist(&store, "Mix", &[&ids[0]]);
    let added = run_cli(
        &store,
        &[],
        &["playlist", "add", &id, &ids[1], &ids[1], "--json"],
    );
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    assert_eq!(added.json()["added"], 1, "the new entry was appended");
    assert_eq!(added.json()["skipped"], 1, "the duplicate was skipped");

    let shown = run_cli(&store, &[], &["--json", "playlist", "show", &id]);
    let entries = shown.json();
    let rows = entries["entries"].as_array().expect("entries is an array");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], ids[0].as_str());
    assert_eq!(rows[1]["id"], ids[1].as_str());
    for row in rows {
        assert_eq!(row["valid"], true);
        assert!(
            row["track"]["title"].is_string(),
            "a valid entry carries its track metadata: {row}"
        );
    }
}

#[test]
fn playlist_rename_remove_reorder_and_delete_persist() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let ids = track_ids(&store);

    let id = create_playlist(&store, "Order", &[&ids[0], &ids[1]]);

    let renamed = run_cli(
        &store,
        &[],
        &["playlist", "rename", &id, "Renamed", "--json"],
    );
    assert_eq!(renamed.code(), 0, "stderr: {}", renamed.stderr);
    assert_eq!(renamed.json()["renamed"], true);

    // Reverse the order: a complete permutation of the current entries.
    let reordered = run_cli(
        &store,
        &[],
        &["playlist", "reorder", &id, &ids[1], &ids[0], "--json"],
    );
    assert_eq!(reordered.code(), 0, "stderr: {}", reordered.stderr);
    let shown = run_cli(&store, &[], &["--json", "playlist", "show", &id]);
    let entries = shown.json();
    let rows = entries["entries"].as_array().expect("entries is an array");
    assert_eq!(rows[0]["id"], ids[1].as_str(), "the order was rewritten");
    assert_eq!(rows[1]["id"], ids[0].as_str());

    let removed = run_cli(&store, &[], &["playlist", "remove", &id, &ids[0], "--json"]);
    assert_eq!(removed.code(), 0, "stderr: {}", removed.stderr);
    assert_eq!(removed.json()["removed"], 1);

    let listed = run_cli(&store, &[], &["--json", "playlist", "list"]);
    let row = listed
        .json()
        .as_array()
        .expect("playlist list answers an array")
        .iter()
        .find(|row| row["id"] == id.as_str())
        .cloned()
        .expect("the playlist is listed");
    assert_eq!(row["name"], "Renamed", "the rename persisted");
    assert_eq!(row["track_count"], 1, "the removal persisted");

    let deleted = run_cli(&store, &[], &["playlist", "delete", &id, "--json"]);
    assert_eq!(deleted.code(), 0, "stderr: {}", deleted.stderr);
    assert_eq!(deleted.json()["deleted"], true);

    let listed = run_cli(&store, &[], &["--json", "playlist", "list"]);
    assert_eq!(listed.json(), serde_json::json!([]), "the playlist is gone");
}

#[test]
fn playlist_reorder_rejects_a_non_permutation() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let ids = track_ids(&store);
    let id = create_playlist(&store, "Order", &[&ids[0], &ids[1]]);

    // A missing entry.
    let partial = run_cli(
        &store,
        &[],
        &["playlist", "reorder", &id, &ids[0], "--json"],
    );
    assert_eq!(partial.code(), 1, "stdout: {}", partial.stdout);
    assert!(
        partial.stderr.contains("not a permutation"),
        "the refusal names the problem: {}",
        partial.stderr
    );

    // An extra entry.
    let extra = run_cli(
        &store,
        &[],
        &[
            "playlist", "reorder", &id, &ids[0], &ids[1], &ids[0], "--json",
        ],
    );
    assert_eq!(extra.code(), 1, "stdout: {}", extra.stdout);

    // A duplicate in place of an omission.
    let duplicate = run_cli(
        &store,
        &[],
        &["playlist", "reorder", &id, &ids[0], &ids[0], "--json"],
    );
    assert_eq!(duplicate.code(), 1, "stdout: {}", duplicate.stdout);

    // Nothing was rewritten.
    let shown = run_cli(&store, &[], &["--json", "playlist", "show", &id]);
    let entries = shown.json();
    let rows = entries["entries"].as_array().expect("entries is an array");
    assert_eq!(rows[0]["id"], ids[0].as_str());
    assert_eq!(rows[1]["id"], ids[1].as_str());
}

#[test]
fn playlist_unknown_ids_fail() {
    let dir = temp_store();
    let store = store_file(&dir);

    for args in [
        vec!["playlist", "show", "no-such-id"],
        vec!["playlist", "delete", "no-such-id"],
        vec!["playlist", "rename", "no-such-id", "Name"],
        vec!["playlist", "add", "no-such-id", "some-track"],
        vec!["playlist", "remove", "no-such-id", "some-track"],
        vec!["playlist", "reorder", "no-such-id", "some-track"],
    ] {
        let run = run_cli(&store, &[], &args);
        assert_eq!(run.code(), 1, "{args:?} must fail: stdout {}", run.stdout);
        assert!(
            run.stderr.contains("no playlist has id no-such-id"),
            "{args:?} names the unknown id: {}",
            run.stderr
        );
    }
}

#[test]
fn playlist_show_reports_a_missing_track_as_invalid() {
    let (dir, music) = two_track_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let ids = track_ids(&store);
    let id = create_playlist(&store, "Dangling", &[&ids[0]]);

    // Retiring the Library Path deletes its catalogued rows, so the playlist
    // entry points at a track the Library no longer knows.
    let retired = run_cli(&store, &[], &["path", "remove", arg(&music), "--force"]);
    assert_eq!(retired.code(), 0, "stderr: {}", retired.stderr);

    let shown = run_cli(&store, &[], &["--json", "playlist", "show", &id]);
    assert_eq!(shown.code(), 0, "stderr: {}", shown.stderr);
    let entries = shown.json();
    let rows = entries["entries"].as_array().expect("entries is an array");
    assert_eq!(rows.len(), 1, "a dangling entry stays listed");
    assert_eq!(rows[0]["id"], ids[0].as_str());
    assert_eq!(rows[0]["valid"], false);
    assert!(rows[0]["track"].is_null());
}

#[test]
fn playlist_create_rejects_an_empty_name() {
    let dir = temp_store();
    let store = store_file(&dir);
    let run = run_cli(&store, &[], &["playlist", "create", "   ", "--json"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("cannot be empty"),
        "the refusal names the problem: {}",
        run.stderr
    );
}

// --- `smart` noun ----------------------------------------------------------

#[test]
fn smart_list_reports_the_six_builtins_and_custom_lists() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let rules = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "genre", "op": "is", "value": "Rock" }]
    });
    let saved = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Rock Only",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    assert_eq!(saved.code(), 0, "stderr: {}", saved.stderr);
    let id = saved.json()["id"].as_str().expect("the new id").to_string();

    let listed = run_cli(&store, &[], &["--json", "smart", "list"]);
    assert_eq!(listed.code(), 0, "stderr: {}", listed.stderr);
    let json = listed.json();
    let builtin = json["builtin"].as_array().expect("builtin is an array");
    assert_eq!(builtin.len(), 6, "all six built-in kinds are listed");
    let favorites = builtin
        .iter()
        .find(|kind| kind["kind"] == "favorites")
        .expect("the Favorites kind is listed");
    assert_eq!(favorites["name"], "Favorites");
    assert!(favorites["count"].as_u64().is_some());
    let custom = json["custom"].as_array().expect("custom is an array");
    assert_eq!(custom.len(), 1);
    assert_eq!(custom[0]["id"], id.as_str());
    assert_eq!(custom[0]["name"], "Rock Only");

    let human = run_cli(&store, &[], &["smart", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("Favorites") && human.stdout.contains("Rock Only"),
        "the human table names the built-ins and the custom list: {}",
        human.stdout
    );
}

#[test]
fn smart_save_and_show_round_trip_every_value_type() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    // Nested all/any boxes, negation, and every value type the catalog has:
    // text, number, duration, both date shapes, yes/no, and "is missing".
    let rules = serde_json::json!({
        "match": "any",
        "rules": [
            {
                "match": "all",
                "rules": [
                    { "field": "genre", "op": "is", "value": "Rock" },
                    { "field": "title", "op": "contains", "negate": true, "value": "Beta" }
                ]
            },
            { "field": "year", "op": "greater_than", "value": 2000 },
            { "field": "duration", "op": "less_than", "value": 100000 },
            { "field": "last_played", "op": "in_last", "value": 30 },
            { "field": "date_added", "op": "after", "value": "2020-01-31T12:30:00" },
            { "field": "favorite", "op": "is", "value": true },
            { "field": "comment", "op": "is_missing" }
        ]
    });
    let saved = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "All Types",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    assert_eq!(saved.code(), 0, "stderr: {}", saved.stderr);
    let id = saved.json()["id"].as_str().expect("the new id").to_string();

    let shown = run_cli(&store, &[], &["--json", "smart", "show", &id]);
    assert_eq!(shown.code(), 0, "stderr: {}", shown.stderr);
    let json = shown.json();
    assert_eq!(json["id"], id.as_str());
    assert_eq!(json["name"], "All Types");
    assert_eq!(
        json["rules"], rules,
        "the tree round-trips through the same document shape"
    );
    assert!(
        json["match_count"].as_u64().is_some(),
        "the show report carries the match count: {json}"
    );

    let human = run_cli(&store, &[], &["smart", "show", &id]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(
        human.stdout.contains("Match count") && human.stdout.contains("genre is"),
        "the human report summarises the tree: {}",
        human.stdout
    );
}

#[test]
fn smart_show_counts_the_tracks_a_saved_rule_matches() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let rules = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "genre", "op": "is", "value": "Rock" }]
    });
    let saved = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Rock Only",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    let id = saved.json()["id"].as_str().expect("the new id").to_string();

    let shown = run_cli(&store, &[], &["--json", "smart", "show", &id]);
    assert_eq!(
        shown.json()["match_count"],
        1,
        "the scanned fixture matches the rule"
    );
}

#[test]
fn smart_save_rejects_a_rule_the_catalog_does_not_permit() {
    let dir = temp_store();
    let store = store_file(&dir);

    let rules = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "genre", "op": "greater_than", "value": 5 }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("rules[0]")
            && run.stderr.contains("genre")
            && run.stderr.contains("greater_than"),
        "the refusal names the offending rule: {}",
        run.stderr
    );
}

#[test]
fn smart_save_rejects_an_unknown_field_or_operator() {
    let dir = temp_store();
    let store = store_file(&dir);

    let unknown_field = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "nope", "op": "is", "value": "x" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &unknown_field.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("unknown field") && run.stderr.contains("nope"),
        "the refusal names the unknown field: {}",
        run.stderr
    );

    let unknown_op = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "genre", "op": "nope", "value": "x" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &unknown_op.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("unknown operator") && run.stderr.contains("nope"),
        "the refusal names the unknown operator: {}",
        run.stderr
    );
}

#[test]
fn smart_save_rejects_a_malformed_rule_document() {
    let dir = temp_store();
    let store = store_file(&dir);

    // Not JSON at all.
    let run = run_cli(
        &store,
        &[],
        &["smart", "save", "Bad", "--rules", "{", "--json"],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("not valid JSON"),
        "the refusal names the parse problem: {}",
        run.stderr
    );

    // An empty box.
    let empty = serde_json::json!({ "match": "all", "rules": [] });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &empty.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("at least one rule"),
        "the refusal names the empty box: {}",
        run.stderr
    );

    // A box with an unknown match word.
    let bad_match = serde_json::json!({
        "match": "some",
        "rules": [{ "field": "genre", "op": "is", "value": "Rock" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &bad_match.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("unknown match"),
        "the refusal names the bad match word: {}",
        run.stderr
    );
}

#[test]
fn smart_save_rejects_a_missing_or_extra_value() {
    let dir = temp_store();
    let store = store_file(&dir);

    // A comparison that needs a value, without one.
    let missing = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "year", "op": "greater_than" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &missing.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("needs a value"),
        "the refusal names the missing value: {}",
        run.stderr
    );

    // "is missing" with a value.
    let extra = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "comment", "op": "is_missing", "value": "x" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &extra.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("takes no value"),
        "the refusal names the extra value: {}",
        run.stderr
    );

    // A value of the wrong JSON type.
    let wrong = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "title", "op": "is", "value": 5 }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Bad",
            "--rules",
            &wrong.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("string value"),
        "the refusal names the wrong value type: {}",
        run.stderr
    );
}

#[test]
fn smart_save_rejects_a_builtin_name_collision() {
    let dir = temp_store();
    let store = store_file(&dir);
    let rules = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "title", "op": "is", "value": "x" }]
    });
    let run = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Most Played",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("Most Played") && run.stderr.contains("built-in"),
        "the refusal names the colliding built-in: {}",
        run.stderr
    );
}

#[test]
fn smart_rename_duplicate_and_delete_round_trip() {
    let dir = temp_store();
    let store = store_file(&dir);
    let rules = serde_json::json!({
        "match": "all",
        "rules": [{ "field": "genre", "op": "is", "value": "Rock" }]
    });
    let saved = run_cli(
        &store,
        &[],
        &[
            "smart",
            "save",
            "Original",
            "--rules",
            &rules.to_string(),
            "--json",
        ],
    );
    assert_eq!(saved.code(), 0, "stderr: {}", saved.stderr);
    let id = saved.json()["id"].as_str().expect("the new id").to_string();

    let renamed = run_cli(&store, &[], &["smart", "rename", &id, "Renamed", "--json"]);
    assert_eq!(renamed.code(), 0, "stderr: {}", renamed.stderr);
    assert_eq!(renamed.json()["renamed"], true);

    let listed = run_cli(&store, &[], &["--json", "smart", "list"]);
    let custom = listed.json();
    let rows = custom["custom"].as_array().expect("custom is an array");
    assert_eq!(rows[0]["name"], "Renamed", "the rename persisted");

    let duplicated = run_cli(&store, &[], &["smart", "duplicate", &id, "--json"]);
    assert_eq!(duplicated.code(), 0, "stderr: {}", duplicated.stderr);
    let copy = duplicated.json()["id"]
        .as_str()
        .expect("the copy's id")
        .to_string();
    assert_ne!(copy, id, "the copy is a new list");
    assert_eq!(duplicated.json()["duplicated_from"], id.as_str());

    let listed = run_cli(&store, &[], &["--json", "smart", "list"]);
    let custom = listed.json();
    assert_eq!(
        custom["custom"]
            .as_array()
            .expect("custom is an array")
            .len(),
        2,
        "the copy is listed beside the original"
    );

    let deleted = run_cli(&store, &[], &["smart", "delete", &id, "--json"]);
    assert_eq!(deleted.code(), 0, "stderr: {}", deleted.stderr);
    assert_eq!(deleted.json()["deleted"], true);

    let listed = run_cli(&store, &[], &["--json", "smart", "list"]);
    let custom = listed.json();
    let rows = custom["custom"].as_array().expect("custom is an array");
    assert_eq!(rows.len(), 1, "only the copy remains");
    assert_eq!(rows[0]["id"], copy.as_str());
}

#[test]
fn smart_unknown_ids_fail() {
    let dir = temp_store();
    let store = store_file(&dir);

    for args in [
        vec!["smart", "show", "no-such-id"],
        vec!["smart", "delete", "no-such-id"],
        vec!["smart", "rename", "no-such-id", "Name"],
        vec!["smart", "duplicate", "no-such-id"],
    ] {
        let run = run_cli(&store, &[], &args);
        assert_eq!(run.code(), 1, "{args:?} must fail: stdout {}", run.stdout);
        assert!(
            run.stderr
                .contains("no custom smart playlist has id no-such-id"),
            "{args:?} names the unknown id: {}",
            run.stderr
        );
    }
}

// --- `tag` noun ------------------------------------------------------------

#[test]
fn tag_set_writes_only_the_store() {
    let (dir, music) = flac_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();
    let file = music.join("main.flac");
    let before = std::fs::read(&file).expect("the fixture file is readable");

    let set = run_cli(
        &store,
        &[],
        &[
            "tag",
            "set",
            &id,
            "--title",
            "From The CLI",
            "--artist",
            "CLI Artist",
            "--json",
        ],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    assert_eq!(set.json()["saved"], true);
    assert_eq!(set.json()["track_id"], id.as_str());

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(track.code(), 0, "stderr: {}", track.stderr);
    assert_eq!(track.json()["title"], "From The CLI");
    assert_eq!(track.json()["artist"], "CLI Artist");

    // The edit never touched the file: its bytes are the ones it had.
    assert_eq!(
        std::fs::read(&file).expect("the fixture file is readable"),
        before,
        "a store-only edit never writes the audio file"
    );

    // A store deleted and a rescan of the same folder recovers the file's
    // own tags, not the edited ones.
    std::fs::remove_file(&store).expect("the store file is removable");
    let rescan = add_and_scan(&store, &music);
    assert_eq!(rescan.code(), 0, "stderr: {}", rescan.stderr);
    let tracks = run_cli(&store, &[], &["--json", "library", "tracks"]);
    let rows = tracks.json();
    let track = &rows.as_array().expect("tracks answers an array")[0];
    assert_ne!(
        track["title"], "From The CLI",
        "the rescan reads the file's own title"
    );
}

#[test]
fn tag_set_with_an_empty_value_clears_the_field() {
    let (dir, music) = flac_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();
    let file = music.join("main.flac");
    let before = std::fs::read(&file).expect("the fixture file is readable");

    // Give the track a title in the Store first: the fixture file carries
    // none, and a clear needs a present value to remove.
    let set = run_cli(
        &store,
        &[],
        &["tag", "set", &id, "--title", "Temporary", "--json"],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    let set_track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(set_track.json()["title"], "Temporary");

    let cleared = run_cli(&store, &[], &["tag", "set", &id, "--title", "", "--json"]);
    assert_eq!(cleared.code(), 0, "stderr: {}", cleared.stderr);

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert!(
        track.json()["title"].is_null(),
        "the cleared title is gone from the store: {}",
        track.stdout
    );
    assert_eq!(
        std::fs::read(&file).expect("the fixture file is readable"),
        before,
        "a store-only clear never writes the audio file"
    );
}

#[test]
fn tag_set_refuses_an_empty_edit() {
    let (dir, music) = flac_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();

    let run = run_cli(&store, &[], &["tag", "set", &id, "--json"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("no tag field was named"),
        "the refusal names the problem: {}",
        run.stderr
    );

    // Nothing was written: the track still has no title.
    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert!(track.json()["title"].is_null());
}

#[test]
fn tag_set_refuses_an_unknown_track() {
    let dir = temp_store();
    let store = store_file(&dir);
    let run = run_cli(
        &store,
        &[],
        &["tag", "set", "no-such-track", "--title", "x", "--json"],
    );
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    assert!(
        run.stderr.contains("no track matches no-such-track"),
        "the refusal names the unknown id: {}",
        run.stderr
    );
}

#[test]
fn tag_set_succeeds_when_the_audio_file_is_missing() {
    let (dir, music) = flac_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();

    // The file is gone, but a store-only edit never opens it: the commit
    // lands in the Store regardless.
    std::fs::remove_file(music.join("main.flac")).expect("the fixture file is removable");

    let run = run_cli(&store, &[], &["tag", "set", &id, "--title", "x", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert_eq!(run.json()["saved"], true);

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(track.json()["title"], "x");
}

// --- `replaygain`, `fidelity`, `fingerprint` and `duplicate` nouns ---------

/// Write a tagged 44.1 kHz mono 16-bit sine WAV, long enough for the
/// loudness analyzer, with `tags` in a RIFF `LIST`/`INFO` chunk so the
/// scanner has real metadata to index.
fn write_tagged_sine_wav(path: &Path, seconds: u32, tags: &WavTags<'_>) {
    const SAMPLE_RATE: u32 = 44_100;
    const FREQUENCY: f64 = 997.0;
    let samples = seconds * SAMPLE_RATE;
    let data_size = samples * 2;

    let mut body = Vec::with_capacity(36 + data_size as usize);
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes()); // PCM
    body.extend_from_slice(&1u16.to_le_bytes()); // mono
    body.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    body.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    body.extend_from_slice(&2u16.to_le_bytes()); // block align
    body.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_size.to_le_bytes());
    for index in 0..samples {
        let t = f64::from(index) / f64::from(SAMPLE_RATE);
        let value = 0.5 * (2.0 * std::f64::consts::PI * FREQUENCY * t).sin();
        #[allow(clippy::cast_possible_truncation)]
        let sample = (value * 32_767.0).round() as i16;
        body.extend_from_slice(&sample.to_le_bytes());
    }

    let mut info = b"INFO".to_vec();
    for (tag, value) in [
        (b"INAM", tags.title),
        (b"IART", tags.artist),
        (b"IPRD", tags.album),
        (b"IGNR", tags.genre),
    ] {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        if bytes.len() % 2 != 0 {
            bytes.push(0);
        }
        info.extend_from_slice(tag);
        info.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        info.extend_from_slice(&bytes);
    }
    body.extend_from_slice(b"LIST");
    body.extend_from_slice(&(info.len() as u32).to_le_bytes());
    body.extend_from_slice(&info);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(&body);
    std::fs::write(path, bytes).expect("the WAV fixture is writable");
}

/// A temporary music folder holding one tagged 6-second sine WAV.
fn replaygain_fixture() -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    write_tagged_sine_wav(
        &music.join("track.wav"),
        6,
        &WavTags {
            title: "Fixture Title",
            artist: "Test Artist",
            album: "Test Album",
            genre: "Rock",
        },
    );
    (dir, music)
}

/// A temporary music folder holding two tagged 6-second sine WAVs of the
/// same album.
fn album_fixture() -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    for (name, title) in [("one.wav", "Track One"), ("two.wav", "Track Two")] {
        write_tagged_sine_wav(
            &music.join(name),
            6,
            &WavTags {
                title,
                artist: "Test Artist",
                album: "Test Album",
                genre: "Rock",
            },
        );
    }
    (dir, music)
}

/// A temporary music folder holding the named Fidelity corpus files.
fn fidelity_fixture(files: &[&str]) -> (TempDir, PathBuf) {
    let dir = temp_store();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).expect("the music folder is writable");
    let corpus = workspace_root().join("crates/riff-infra/tests/fixtures/fidelity/audio");
    for name in files {
        std::fs::copy(corpus.join(name), music.join(name))
            .expect("the fidelity fixture is copyable");
    }
    (dir, music)
}

/// A temporary folder holding two roots, each with an identical copy of the
/// committed FLAC fixture.
fn duplicate_fixture() -> (TempDir, PathBuf, PathBuf) {
    let dir = temp_store();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/duplicate-detection/audio/main.flac");
    let mut roots = Vec::new();
    for name in ["one", "two"] {
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).expect("the music folder is writable");
        std::fs::copy(&source, root.join("main.flac")).expect("the FLAC fixture is copyable");
        roots.push(root);
    }
    let two = roots.remove(1);
    (dir, roots.remove(0), two)
}

/// Register both roots and scan every active root.
fn register_and_scan(store: &Path, roots: &[&Path]) -> Run {
    for root in roots {
        let added = run_cli(store, &[], &["path", "add", arg(root)]);
        assert_eq!(added.code(), 0, "stderr: {}", added.stderr);
    }
    run_cli(store, &[], &["scan", "--json"])
}

#[test]
fn replaygain_track_measures_and_stores_the_track_values() {
    let (dir, music) = replaygain_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();

    let run = run_cli(&store, &[], &["replaygain", "track", &id, "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["measured"], 1);
    assert_eq!(report["skipped"], 0);
    assert_eq!(report["failed"], 0);
    assert!(report["first_failure"].is_null());
    assert_eq!(report["cancelled"], false);
    assert!(
        !run.stdout.contains("replaygain:"),
        "progress stays off stdout: {}",
        run.stdout
    );

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(track.code(), 0, "stderr: {}", track.stderr);
    let track = track.json();
    assert!(track["replaygain_track_gain"].is_number(), "gain: {track}");
    assert!(track["replaygain_track_peak"].is_number(), "peak: {track}");
    assert!(
        track["replaygain_album_gain"].is_null(),
        "album gain: {track}"
    );

    let human = run_cli(&store, &[], &["replaygain", "track", &id]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("Measured"), "{}", human.stdout);
}

#[test]
fn replaygain_album_writes_album_values_in_both_modes() {
    // Aggregate mode writes the album pair and leaves the track pair alone.
    let (dir, music) = album_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let aggregate = run_cli(
        &store,
        &[],
        &[
            "replaygain",
            "album",
            "Test Artist",
            "Test Album",
            "--aggregate",
            "--json",
        ],
    );
    assert_eq!(aggregate.code(), 0, "stderr: {}", aggregate.stderr);
    assert_eq!(aggregate.json()["measured"], 2);

    let ids = track_ids(&store);
    let track = run_cli(&store, &[], &["--json", "library", "track", &ids[0]]);
    let track = track.json();
    assert!(
        track["replaygain_album_gain"].is_number(),
        "album gain: {track}"
    );
    assert!(
        track["replaygain_album_peak"].is_number(),
        "album peak: {track}"
    );
    assert!(
        track["replaygain_track_gain"].is_null(),
        "aggregate leaves track values: {track}"
    );

    // Per-track mode writes each member's own pair and leaves the aggregate.
    let (dir, music) = album_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let per_track = run_cli(
        &store,
        &[],
        &["replaygain", "album", "Test Artist", "Test Album", "--json"],
    );
    assert_eq!(per_track.code(), 0, "stderr: {}", per_track.stderr);
    assert_eq!(per_track.json()["measured"], 2);

    let ids = track_ids(&store);
    let track = run_cli(&store, &[], &["--json", "library", "track", &ids[0]]);
    let track = track.json();
    assert!(
        track["replaygain_track_gain"].is_number(),
        "track gain: {track}"
    );
    assert!(
        track["replaygain_track_peak"].is_number(),
        "track peak: {track}"
    );
    assert!(
        track["replaygain_album_gain"].is_null(),
        "per-track leaves album values: {track}"
    );
}

#[test]
fn replaygain_library_reports_counts_and_refuses_an_empty_selection() {
    let (dir, music) = replaygain_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let run = run_cli(
        &store,
        &[],
        &[
            "replaygain",
            "library",
            "--track-values",
            "--album-values",
            "--force",
            "--json",
        ],
    );
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let report = run.json();
    // One track pair and one album pair committed to the member: the pass
    // counts every value write as a measured target.
    assert_eq!(report["measured"], 2);
    assert_eq!(report["skipped"], 0);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["cancelled"], false);

    // A pass that writes nothing is refused, like the Settings gate.
    let empty = run_cli(&store, &[], &["replaygain", "library", "--json"]);
    assert_eq!(empty.code(), 1);
    assert!(
        empty.stderr.contains("--track-values"),
        "stderr: {}",
        empty.stderr
    );
    assert!(empty.stdout.is_empty(), "stdout: {}", empty.stdout);
}

#[test]
fn replaygain_track_rejects_an_unknown_id() {
    let dir = temp_store();
    let store = store_file(&dir);
    let run = run_cli(
        &store,
        &[],
        &["replaygain", "track", "C:\\no\\such\\track.flac", "--json"],
    );
    assert_eq!(run.code(), 1);
    assert!(
        run.stderr.contains("no track matches"),
        "stderr: {}",
        run.stderr
    );
    assert!(run.stdout.is_empty(), "stdout: {}", run.stdout);
}

#[test]
fn replaygain_pass_failure_prints_the_report_and_exits_one() {
    let (dir, music) = replaygain_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();

    // The file is gone, so the pass cannot measure it: the report still
    // prints, marked failed, and the command exits 1.
    std::fs::remove_file(music.join("track.wav")).expect("the fixture file is removable");

    let run = run_cli(&store, &[], &["replaygain", "track", &id, "--json"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    let report = run.json();
    assert_eq!(report["failed"], 1);
    assert!(
        report["first_failure"].is_string(),
        "first failure: {report}"
    );
}

#[test]
fn fidelity_track_analyzes_and_flagged_reflects_findings() {
    let (dir, music) = fidelity_fixture(&["clipped.flac", "genuine_fullband_stereo_44k16.flac"]);
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let clipped = canonical(&music.join("clipped.flac"));
    let genuine = canonical(&music.join("genuine_fullband_stereo_44k16.flac"));

    let run = run_cli(&store, &[], &["fidelity", "track", &clipped, "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["analyzed"], 1);
    assert_eq!(report["flagged"], 1);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["library_wide"], false);
    assert!(
        !run.stdout.contains("fidelity:"),
        "progress stays off stdout: {}",
        run.stdout
    );

    let passport = run_cli(&store, &[], &["--json", "library", "passport", &clipped]);
    assert_eq!(passport.code(), 0, "stderr: {}", passport.stderr);
    let passport = passport.json();
    assert_eq!(passport["status"], "ready");
    assert!(
        passport["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|finding| finding["kind"] == "Clipped"),
        "findings: {passport}"
    );

    let flagged = run_cli(&store, &[], &["--json", "library", "flagged"]);
    assert_eq!(flagged.code(), 0, "stderr: {}", flagged.stderr);
    let flagged = flagged.json();
    let rows = flagged.as_array().expect("flagged answers an array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["track"]["id"], clipped);

    // The clean file stays un-flagged: its pass adds no row to the listing.
    let run = run_cli(&store, &[], &["fidelity", "track", &genuine, "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert_eq!(run.json()["analyzed"], 1);
    assert_eq!(run.json()["flagged"], 0);

    let flagged = run_cli(&store, &[], &["--json", "library", "flagged"]);
    assert_eq!(
        flagged.json().as_array().expect("array").len(),
        1,
        "only the clipped file is flagged"
    );
}

#[test]
fn fidelity_flagged_stays_empty_for_a_clean_fixture() {
    let (dir, music) = fidelity_fixture(&["genuine_fullband_stereo_44k16.flac"]);
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = canonical(&music.join("genuine_fullband_stereo_44k16.flac"));

    let run = run_cli(&store, &[], &["fidelity", "track", &id, "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    assert_eq!(run.json()["flagged"], 0);

    let flagged = run_cli(&store, &[], &["--json", "library", "flagged"]);
    assert_eq!(flagged.code(), 0, "stderr: {}", flagged.stderr);
    assert!(flagged.json().as_array().expect("array").is_empty());
}

#[test]
fn fidelity_library_reports_coverage_counts() {
    let (dir, music) = fidelity_fixture(&["clipped.flac", "genuine_fullband_stereo_44k16.flac"]);
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let run = run_cli(&store, &[], &["fidelity", "library", "--force", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["library_wide"], true);
    assert_eq!(report["analyzed"], 2);
    assert_eq!(report["skipped"], 0);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["flagged"], 1);

    // Without --force a fresh row is skipped.
    let again = run_cli(&store, &[], &["fidelity", "library", "--json"]);
    assert_eq!(again.code(), 0, "stderr: {}", again.stderr);
    assert_eq!(again.json()["analyzed"], 0);
    assert_eq!(again.json()["skipped"], 2);
}

#[test]
fn fidelity_inspect_reports_the_summary_without_the_raw_grid() {
    let (dir, music) = fidelity_fixture(&["genuine_fullband_stereo_44k16.flac"]);
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = canonical(&music.join("genuine_fullband_stereo_44k16.flac"));

    let run = run_cli(&store, &[], &["fidelity", "inspect", &id, "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let inspect = run.json();
    assert_eq!(inspect["track_id"], id);
    let spectrogram = &inspect["spectrogram"];
    assert!(spectrogram["width"].as_u64().expect("width") > 0);
    assert!(spectrogram["height"].as_u64().expect("height") > 0);
    assert!(
        spectrogram["max_frequency_hz"]
            .as_u64()
            .expect("max frequency")
            > 0
    );
    assert!(spectrogram["duration_secs"].as_f64().expect("duration") > 0.0);
    assert!(
        spectrogram.get("values").is_none(),
        "the raw grid is never printed: {spectrogram}"
    );
    let histogram = inspect["loudness_histogram"].as_array().expect("histogram");
    assert_eq!(histogram.len(), 120);

    let human = run_cli(&store, &[], &["fidelity", "inspect", &id]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("Spectrogram"), "{}", human.stdout);
    assert!(human.stdout.contains("Max frequency"), "{}", human.stdout);
    assert!(!human.stdout.contains("values"), "{}", human.stdout);

    let unknown = run_cli(
        &store,
        &[],
        &["fidelity", "inspect", "C:\\no\\such\\track.flac", "--json"],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no track matches"),
        "stderr: {}",
        unknown.stderr
    );
}

#[test]
fn fidelity_pass_failure_prints_the_report_and_exits_one() {
    let (dir, music) = fidelity_fixture(&["genuine_fullband_stereo_44k16.flac"]);
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = canonical(&music.join("genuine_fullband_stereo_44k16.flac"));

    std::fs::remove_file(music.join("genuine_fullband_stereo_44k16.flac"))
        .expect("the fixture file is removable");

    let run = run_cli(&store, &[], &["fidelity", "track", &id, "--json"]);
    assert_eq!(run.code(), 1, "stdout: {}", run.stdout);
    let report = run.json();
    assert_eq!(report["failed"], 1);
    assert_eq!(report["flagged"], 1);
    assert!(
        report["first_failure"].is_string(),
        "first failure: {report}"
    );
}

#[test]
fn fingerprint_run_fingerprints_a_duplicate_pair() {
    let (dir, one, two) = duplicate_fixture();
    let store = store_file(&dir);
    let scan = register_and_scan(&store, &[&one, &two]);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let run = run_cli(&store, &[], &["fingerprint", "run", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["fingerprinted"], 2);
    assert_eq!(report["ready"], 2);
    assert_eq!(report["matched"], 2);
    assert_eq!(report["edges_committed"], 1);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["cancelled"], false);
    assert!(
        !run.stdout.contains("fingerprint:"),
        "progress stays off stdout: {}",
        run.stdout
    );

    let list = run_cli(&store, &[], &["duplicate", "list", "--json"]);
    assert_eq!(list.code(), 0, "stderr: {}", list.stderr);
    let list = list.json();
    assert_eq!(list["coverage"]["total"], 2);
    assert_eq!(list["coverage"]["analyzed"], 2);
    assert_eq!(list["coverage"]["complete"], true);
    let groups = list["groups"].as_array().expect("groups");
    assert_eq!(groups.len(), 1);
    let copies = groups[0]["copies"].as_array().expect("copies");
    assert_eq!(copies.len(), 2);
    let source_len = std::fs::metadata(one.join("main.flac"))
        .expect("the fixture file exists")
        .len();
    assert_eq!(copies[0]["source_len"], source_len);
}

#[test]
fn duplicate_list_scope_limits_the_groups() {
    let (dir, one, two) = duplicate_fixture();
    let store = store_file(&dir);
    let scan = register_and_scan(&store, &[&one, &two]);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let run = run_cli(&store, &[], &["fingerprint", "run", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);

    // The whole library shows the group.
    let all = run_cli(&store, &[], &["duplicate", "list", "--json"]);
    assert_eq!(all.code(), 0, "stderr: {}", all.stderr);
    assert_eq!(all.json()["groups"].as_array().expect("groups").len(), 1);

    // A root scope holding only one copy has no group: a group needs every
    // copy in scope.
    let one_root = run_cli(
        &store,
        &[],
        &["duplicate", "list", "--root", arg(&one), "--json"],
    );
    assert_eq!(one_root.code(), 0, "stderr: {}", one_root.stderr);
    let one_root = one_root.json();
    assert_eq!(one_root["groups"].as_array().expect("groups").len(), 0);
    assert_eq!(one_root["coverage"]["total"], 1);

    // A root that is not a registered Library Path fails naming the path.
    let unknown = run_cli(
        &store,
        &[],
        &[
            "duplicate",
            "list",
            "--root",
            "C:\\no\\such\\root",
            "--json",
        ],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no active Library Path matches"),
        "stderr: {}",
        unknown.stderr
    );
}

#[test]
fn duplicate_ignore_hides_the_group_and_restore_brings_it_back() {
    let (dir, one, two) = duplicate_fixture();
    let store = store_file(&dir);
    let scan = register_and_scan(&store, &[&one, &two]);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let run = run_cli(&store, &[], &["fingerprint", "run", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);

    let ids = track_ids(&store);
    let (a, b) = (&ids[0], &ids[1]);

    let ignore = run_cli(&store, &[], &["duplicate", "ignore", a, b, "--json"]);
    assert_eq!(ignore.code(), 0, "stderr: {}", ignore.stderr);
    assert_eq!(ignore.json()["inserted"], 1);

    let list = run_cli(&store, &[], &["duplicate", "list", "--json"]);
    assert_eq!(list.json()["groups"].as_array().expect("groups").len(), 0);
    let hidden = run_cli(
        &store,
        &[],
        &["duplicate", "list", "--show-ignored", "--json"],
    );
    let hidden = hidden.json();
    let groups = hidden["groups"].as_array().expect("groups");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["ignored"], true);

    let restore = run_cli(&store, &[], &["duplicate", "restore", a, b, "--json"]);
    assert_eq!(restore.code(), 0, "stderr: {}", restore.stderr);
    assert_eq!(restore.json()["deleted"], 1);

    let list = run_cli(&store, &[], &["duplicate", "list", "--json"]);
    assert_eq!(list.json()["groups"].as_array().expect("groups").len(), 1);

    // An unknown track id fails before the store is touched.
    let unknown = run_cli(
        &store,
        &[],
        &[
            "duplicate",
            "ignore",
            a,
            "C:\\no\\such\\track.flac",
            "--json",
        ],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no track matches"),
        "stderr: {}",
        unknown.stderr
    );
}

#[test]
fn fingerprint_clear_reports_the_clear_outcome() {
    let (dir, one, two) = duplicate_fixture();
    let store = store_file(&dir);
    let scan = register_and_scan(&store, &[&one, &two]);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let run = run_cli(&store, &[], &["fingerprint", "run", "--json"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);

    let clear = run_cli(&store, &[], &["fingerprint", "clear", arg(&one), "--json"]);
    assert_eq!(clear.code(), 0, "stderr: {}", clear.stderr);
    let report = clear.json();
    assert_eq!(report["removed_tracks"], 1);
    assert!(report["root"].as_str().expect("root").ends_with("one"));

    // The cleared root's track has no fingerprint left, so its edge is gone
    // and it is pending again.
    let list = run_cli(&store, &[], &["duplicate", "list", "--json"]);
    let list = list.json();
    assert_eq!(list["groups"].as_array().expect("groups").len(), 0);
    assert_eq!(list["coverage"]["pending_fingerprint"], 1);

    let unknown = run_cli(
        &store,
        &[],
        &["fingerprint", "clear", "C:\\no\\such\\root", "--json"],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no Library Path matches"),
        "stderr: {}",
        unknown.stderr
    );
    assert!(unknown.stdout.is_empty(), "stdout: {}", unknown.stdout);
}

#[test]
fn fingerprint_run_scopes_and_accepts_retry_failed() {
    let (dir, one, two) = duplicate_fixture();
    let store = store_file(&dir);
    let scan = register_and_scan(&store, &[&one, &two]);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let scoped = run_cli(
        &store,
        &[],
        &["fingerprint", "run", "--root", arg(&one), "--json"],
    );
    assert_eq!(scoped.code(), 0, "stderr: {}", scoped.stderr);
    assert_eq!(scoped.json()["fingerprinted"], 1);
    assert_eq!(scoped.json()["ready"], 1);

    // A retry with nothing unreadable in scope runs an empty pass.
    let retry = run_cli(
        &store,
        &[],
        &[
            "fingerprint",
            "run",
            "--root",
            arg(&one),
            "--retry-failed",
            "--json",
        ],
    );
    assert_eq!(retry.code(), 0, "stderr: {}", retry.stderr);
    assert_eq!(retry.json()["fingerprinted"], 0);

    let unknown = run_cli(
        &store,
        &[],
        &[
            "fingerprint",
            "run",
            "--root",
            "C:\\no\\such\\root",
            "--json",
        ],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no active Library Path matches"),
        "stderr: {}",
        unknown.stderr
    );
}

// --- `library` maintenance, `cover`, `settings` and `path relocate` --------

/// The Library Path record id a registered root carries.
fn path_id(store: &Path, root: &Path) -> String {
    let run = run_cli(store, &[], &["--json", "path", "list"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let canonical = canonical(root);
    run.json()
        .as_array()
        .expect("path list answers an array")
        .iter()
        .find(|record| record["path"].as_str().expect("a path") == canonical)
        .expect("the registered root is listed")["id"]
        .as_str()
        .expect("a record id")
        .to_string()
}

/// The stored path a Library Path record carries.
fn stored_path(store: &Path, id: &str) -> String {
    let run = run_cli(store, &[], &["--json", "path", "list"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    run.json()
        .as_array()
        .expect("path list answers an array")
        .iter()
        .find(|record| record["id"].as_str().expect("an id") == id)
        .expect("the record is listed")["path"]
        .as_str()
        .expect("a path")
        .to_string()
}

#[test]
fn library_favorite_round_trips_and_rejects_an_unknown_id() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = track_ids(&store)[0].clone();

    let on = run_cli(&store, &[], &["--json", "library", "favorite", &id, "on"]);
    assert_eq!(on.code(), 0, "stderr: {}", on.stderr);
    assert_eq!(on.json()["track_id"], id);
    assert_eq!(on.json()["favorite"], true);

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(track.code(), 0, "stderr: {}", track.stderr);
    assert_eq!(track.json()["favorite"], true);

    let off = run_cli(&store, &[], &["--json", "library", "favorite", &id, "off"]);
    assert_eq!(off.code(), 0, "stderr: {}", off.stderr);
    assert_eq!(off.json()["favorite"], false);

    let track = run_cli(&store, &[], &["--json", "library", "track", &id]);
    assert_eq!(track.json()["favorite"], false);

    let unknown = run_cli(
        &store,
        &[],
        &[
            "--json",
            "library",
            "favorite",
            "C:\\no\\such\\track.wav",
            "on",
        ],
    );
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("no track matches"),
        "stderr: {}",
        unknown.stderr
    );
    assert!(unknown.stdout.is_empty(), "stdout: {}", unknown.stdout);
}

#[test]
fn library_clear_requires_force_and_then_reports_the_removed_count() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let guarded = run_cli(&store, &[], &["--json", "library", "clear"]);
    assert_eq!(guarded.code(), 1);
    assert!(
        guarded.stderr.contains("--force"),
        "the refusal names --force: {}",
        guarded.stderr
    );
    assert!(guarded.stdout.is_empty(), "stdout: {}", guarded.stdout);

    // Nothing was cleared: the collection is still there.
    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.json()["tracks"], 1);

    let cleared = run_cli(&store, &[], &["--json", "library", "clear", "--force"]);
    assert_eq!(cleared.code(), 0, "stderr: {}", cleared.stderr);
    assert_eq!(cleared.json()["removed_tracks"], 1);

    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.code(), 0, "stderr: {}", stats.stderr);
    assert_eq!(stats.json()["tracks"], 0);
}

#[test]
fn library_rebuild_path_keys_reports_the_rebuilt_count() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);

    let rebuilt = run_cli(&store, &[], &["--json", "library", "rebuild-path-keys"]);
    assert_eq!(rebuilt.code(), 0, "stderr: {}", rebuilt.stderr);
    assert!(rebuilt.json()["rebuilt"].is_number(), "{}", rebuilt.stdout);

    let human = run_cli(&store, &[], &["library", "rebuild-path-keys"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("Rebuilt"), "{}", human.stdout);
}

#[test]
fn cover_clear_cache_reports_the_cleared_outcome() {
    let dir = temp_store();
    let store = store_file(&dir);

    let cleared = run_cli(&store, &[], &["--json", "cover", "clear-cache"]);
    assert_eq!(cleared.code(), 0, "stderr: {}", cleared.stderr);
    assert_eq!(cleared.json()["cleared"], true);

    let human = run_cli(&store, &[], &["cover", "clear-cache"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("Cleared"), "{}", human.stdout);
}

#[test]
fn cover_clear_cache_reports_the_failure_reason() {
    let dir = temp_store();
    let store = store_file(&dir);
    // The cache root is a file, so the cache cannot be removed: the clear
    // fails with a reason.
    std::fs::write(dir.path().join("covers"), b"not a directory")
        .expect("the cache root is writable");

    let failed = run_cli(&store, &[], &["--json", "cover", "clear-cache"]);
    assert_eq!(failed.code(), 1, "stdout: {}", failed.stdout);
    assert!(
        failed.stderr.contains("could not clear"),
        "stderr: {}",
        failed.stderr
    );
    assert!(failed.stdout.is_empty(), "stdout: {}", failed.stdout);
}

#[test]
fn settings_list_carries_every_registry_key_and_no_layout_key() {
    let dir = temp_store();
    let store = store_file(&dir);

    let run = run_cli(&store, &[], &["--json", "settings", "list"]);
    assert_eq!(run.code(), 0, "stderr: {}", run.stderr);
    let listed = run.json();
    let object = listed.as_object().expect("settings list answers an object");
    for key in [
        "volume",
        "advanced_mode",
        "smart_lists_collapsed",
        "replaygain_enabled",
        "shuffle",
        "skip_hidden_files",
        "read_embedded_artwork",
        "close_quits_app",
        "replaygain_pass_track",
        "replaygain_pass_album",
        "fidelity_pass_after_scan",
        "fidelity_deep_verify",
        "reduce_motion",
        "system_notifications",
        "appearance",
        "replaygain_mode",
        "repeat_mode",
        "scan_formats",
        "load_profile",
        "language",
    ] {
        assert!(object.contains_key(key), "the registry key {key} is listed");
        assert!(
            object[key].is_string(),
            "the value of {key} is a string: {listed}"
        );
    }
    for layout in [
        "window_x",
        "window_y",
        "window_width",
        "window_height",
        "window_maximized",
        "left_tool_order",
        "left_tool_active",
        "left_tool_open",
        "properties_open",
        "right_tool_active",
    ] {
        assert!(
            !object.contains_key(layout),
            "the layout key {layout} is never listed"
        );
    }

    let human = run_cli(&store, &[], &["settings", "list"]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("volume"), "{}", human.stdout);
    assert!(human.stdout.contains("language"), "{}", human.stdout);
}

#[test]
fn settings_get_rejects_an_unknown_key() {
    let dir = temp_store();
    let store = store_file(&dir);

    let unknown = run_cli(&store, &[], &["--json", "settings", "get", "window_x"]);
    assert_eq!(unknown.code(), 1);
    assert!(
        unknown.stderr.contains("unknown setting"),
        "stderr: {}",
        unknown.stderr
    );
    assert!(unknown.stdout.is_empty(), "stdout: {}", unknown.stdout);
}

#[test]
fn settings_boolean_round_trips_every_accepted_spelling() {
    let dir = temp_store();
    let store = store_file(&dir);

    for (spelling, expected) in [
        ("true", "true"),
        ("on", "true"),
        ("1", "true"),
        ("false", "false"),
        ("off", "false"),
        ("0", "false"),
    ] {
        let set = run_cli(
            &store,
            &[],
            &["--json", "settings", "set", "shuffle", spelling],
        );
        assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
        assert_eq!(set.json()["value"], expected);

        let get = run_cli(&store, &[], &["--json", "settings", "get", "shuffle"]);
        assert_eq!(get.code(), 0, "stderr: {}", get.stderr);
        assert_eq!(get.json()["key"], "shuffle");
        assert_eq!(get.json()["value"], expected);
    }

    let invalid = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "shuffle", "maybe"],
    );
    assert_eq!(invalid.code(), 1);
    assert!(
        invalid.stderr.contains("shuffle"),
        "stderr: {}",
        invalid.stderr
    );

    // The rejected write changed nothing.
    let get = run_cli(&store, &[], &["--json", "settings", "get", "shuffle"]);
    assert_eq!(get.json()["value"], "false");
}

#[test]
fn settings_enumerations_round_trip_and_reject_unknown_names() {
    let dir = temp_store();
    let store = store_file(&dir);

    for (key, value) in [
        ("appearance", "light-high-contrast"),
        ("appearance", "system"),
        ("replaygain_mode", "album"),
        ("repeat_mode", "one"),
        ("load_profile", "full"),
    ] {
        let set = run_cli(&store, &[], &["--json", "settings", "set", key, value]);
        assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
        assert_eq!(set.json()["value"], value);

        let get = run_cli(&store, &[], &["--json", "settings", "get", key]);
        assert_eq!(get.json()["value"], value);
    }

    let invalid = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "appearance", "neon"],
    );
    assert_eq!(invalid.code(), 1);
    assert!(
        invalid.stderr.contains("appearance"),
        "stderr: {}",
        invalid.stderr
    );

    let get = run_cli(&store, &[], &["--json", "settings", "get", "appearance"]);
    assert_eq!(get.json()["value"], "system");
}

#[test]
fn settings_volume_accepts_none_numbers_and_clamps() {
    let dir = temp_store();
    let store = store_file(&dir);

    for (value, expected) in [
        ("none", "none"),
        ("0.5", "0.5"),
        ("2", "1"),
        ("-1", "0"),
        ("0", "0"),
    ] {
        let set = run_cli(&store, &[], &["--json", "settings", "set", "volume", value]);
        assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
        assert_eq!(set.json()["value"], expected);

        let get = run_cli(&store, &[], &["--json", "settings", "get", "volume"]);
        assert_eq!(get.json()["value"], expected);
    }

    for invalid in ["abc", "nan", "inf"] {
        let set = run_cli(
            &store,
            &[],
            &["--json", "settings", "set", "volume", invalid],
        );
        assert_eq!(set.code(), 1, "the value {invalid} is refused");
        assert!(set.stdout.is_empty(), "stdout: {}", set.stdout);
    }

    let get = run_cli(&store, &[], &["--json", "settings", "get", "volume"]);
    assert_eq!(get.json()["value"], "0");
}

#[test]
fn settings_scan_formats_validates_the_extension_list() {
    let dir = temp_store();
    let store = store_file(&dir);

    let set = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "scan_formats", "mp3,flac"],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    assert_eq!(set.json()["value"], "mp3,flac");

    let get = run_cli(&store, &[], &["--json", "settings", "get", "scan_formats"]);
    assert_eq!(get.json()["value"], "mp3,flac");

    for invalid in ["MP3", "xyz", "mp3,mp3", ""] {
        let set = run_cli(
            &store,
            &[],
            &["--json", "settings", "set", "scan_formats", invalid],
        );
        assert_eq!(set.code(), 1, "the value {invalid:?} is refused");
    }

    let get = run_cli(&store, &[], &["--json", "settings", "get", "scan_formats"]);
    assert_eq!(get.json()["value"], "mp3,flac");
}

#[test]
fn settings_language_accepts_a_compiled_tag_and_the_system_choice() {
    let dir = temp_store();
    let store = store_file(&dir);

    let set = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "language", "pl"],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    assert_eq!(set.json()["value"], "pl");

    let get = run_cli(&store, &[], &["--json", "settings", "get", "language"]);
    assert_eq!(get.json()["value"], "pl");

    let set = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "language", "system"],
    );
    assert_eq!(set.code(), 0, "stderr: {}", set.stderr);
    assert_eq!(set.json()["value"], "");

    let get = run_cli(&store, &[], &["--json", "settings", "get", "language"]);
    assert_eq!(get.json()["value"], "");

    let invalid = run_cli(
        &store,
        &[],
        &["--json", "settings", "set", "language", "xx"],
    );
    assert_eq!(invalid.code(), 1);
    assert!(
        invalid.stderr.contains("language"),
        "stderr: {}",
        invalid.stderr
    );
}

#[test]
fn path_relocate_previews_without_changing_the_stored_path() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = path_id(&store, &music);
    let before = stored_path(&store, &id);

    // The folder moved: the stored path no longer exists, and the candidate
    // names where it lives now.
    let moved = dir.path().join("moved");
    std::fs::rename(&music, &moved).expect("the fixture folder is movable");

    let preview = run_cli(
        &store,
        &[],
        &["--json", "path", "relocate", &id, arg(&moved)],
    );
    assert_eq!(preview.code(), 0, "stderr: {}", preview.stderr);
    let preview = preview.json();
    assert_eq!(preview["status"], "previewed");
    assert_eq!(preview["library_path_id"], id);
    assert_eq!(preview["track_count"], 1);
    assert_eq!(preview["playlist_entry_count"], 0);
    assert_eq!(preview["fingerprint_count"], 0);
    assert_eq!(preview["fidelity_count"], 0);
    assert_eq!(preview["duplicate_edge_count"], 0);
    assert_eq!(preview["confirmable"], true);
    assert!(
        preview["collisions"]
            .as_array()
            .expect("collisions")
            .is_empty()
    );
    assert!(preview["label"].is_string(), "{}", preview);
    assert!(preview["old_root"].is_string(), "{}", preview);
    assert!(preview["new_root"].is_string(), "{}", preview);

    // The preview changed nothing: the stored path is where it was.
    assert_eq!(stored_path(&store, &id), before);

    let human = run_cli(&store, &[], &["path", "relocate", &id, arg(&moved)]);
    assert_eq!(human.code(), 0, "stderr: {}", human.stderr);
    assert!(human.stdout.contains("previewed"), "{}", human.stdout);
}

#[test]
fn path_relocate_confirms_and_reports_the_result_counts() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = path_id(&store, &music);
    let before = canonical(&music);

    let moved = dir.path().join("moved");
    std::fs::rename(&music, &moved).expect("the fixture folder is movable");

    let confirmed = run_cli(
        &store,
        &[],
        &["--json", "path", "relocate", &id, arg(&moved), "--confirm"],
    );
    assert_eq!(confirmed.code(), 0, "stderr: {}", confirmed.stderr);
    let confirmed = confirmed.json();
    assert_eq!(confirmed["status"], "confirmed");
    assert_eq!(confirmed["tracks"], 1);
    assert_eq!(confirmed["playlist_entries"], 0);
    assert_eq!(confirmed["fingerprints"], 0);
    assert_eq!(confirmed["fidelity"], 0);
    assert_eq!(confirmed["duplicate_edges"], 0);

    // The stored path moved, and the catalogued track followed it.
    let after = stored_path(&store, &id);
    assert_ne!(after, before, "the stored path moved");
    assert_eq!(
        after,
        confirmed["new_root"].as_str().expect("the new root"),
        "the stored path is the root the preview named"
    );

    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.code(), 0, "stderr: {}", stats.stderr);
    assert_eq!(stats.json()["tracks"], 1);
}

#[test]
fn path_relocate_rejects_an_unknown_id() {
    let dir = temp_store();
    let store = store_file(&dir);

    let unknown = run_cli(
        &store,
        &[],
        &[
            "--json",
            "path",
            "relocate",
            "lp-nosuchid",
            "C:\\no\\such\\root",
        ],
    );
    assert_eq!(unknown.code(), 1);
    assert!(!unknown.stderr.is_empty(), "the failure names the reason");
    assert!(unknown.stdout.is_empty(), "stdout: {}", unknown.stdout);
}

#[test]
fn path_relocate_refuses_a_conflicting_candidate() {
    let (dir, music) = music_fixture();
    let store = store_file(&dir);
    let scan = add_and_scan(&store, &music);
    assert_eq!(scan.code(), 0, "stderr: {}", scan.stderr);
    let id = path_id(&store, &music);

    // Another Library Path already registers the candidate folder itself, so
    // the relocation root overlaps that registration and is not confirmable.
    let overlap = dir.path().join("missing-outer");
    let added = run_cli(&store, &[], &["path", "add", arg(&overlap)]);
    assert_eq!(added.code(), 0, "stderr: {}", added.stderr);

    let preview = run_cli(
        &store,
        &[],
        &["--json", "path", "relocate", &id, arg(&overlap)],
    );
    assert_eq!(preview.code(), 0, "stderr: {}", preview.stderr);
    let preview = preview.json();
    assert_eq!(preview["confirmable"], false);
    assert!(
        !preview["collisions"]
            .as_array()
            .expect("collisions")
            .is_empty(),
        "the overlapping root collides: {preview}"
    );

    // The refusal changes nothing.
    let refused = run_cli(
        &store,
        &[],
        &[
            "--json",
            "path",
            "relocate",
            &id,
            arg(&overlap),
            "--confirm",
        ],
    );
    assert_eq!(refused.code(), 1);
    assert!(
        refused.stderr.contains("collision"),
        "stderr: {}",
        refused.stderr
    );
    assert!(refused.stdout.is_empty(), "stdout: {}", refused.stdout);

    let stats = run_cli(&store, &[], &["--json", "library", "stats"]);
    assert_eq!(stats.json()["tracks"], 1);
}
