//! Durable core performance harness for riff's scan and query paths.
//!
//! Hand-rolled on purpose: the workloads are stateful, seconds-scale
//! macrobenchmarks over real files, real Lofty reads, and the real `SQLite`
//! Application Store. It does not use `AppRuntime::spawn`, so it never touches
//! the user's data directory or starts workers it does not measure.

mod compare;
mod counters;
mod duplicates;
mod fidelity;
mod fingerprint;
mod fixture;
mod metadata;
mod model;
mod notes;
mod queries;
mod resources;
mod scan;

use fixture::{Workspace, workspace_root};
use model::{Case, Profile, RunRecord, Suite};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const TOP_HELP: &str = "\
riff core performance harness

Usage:
  cargo run --release -p riff-backend --example perf -- run [options]
  perf compare [options] [baseline.json] [current.json]
  perf list [--profile smoke|core|full]

Commands:
  run      Run the profile's suites and save one JSON run record
  compare  Compare durable run records by (case id, dataset)
  list     List case ids, groups, datasets, suites, and tiers

The harness refuses debug builds. All timings are wall-clock nanoseconds from
std::time::Instant; the JSON record is the source of truth.
";

const RUN_HELP: &str = "\
Usage: perf run [options]

Options:
  --profile smoke|core|full   workload size and default sample count (default: core)
  --suite scan|queries|metadata|fingerprint|duplicates|fidelity|all
                              suite to run; default uses the profile's suites
  --runs N                    override the profile's samples per case
  --query-tracks N[,N...]     override query dataset sizes (profile sets the rest)
  --filter SUBSTR             keep case ids containing SUBSTR (error if none)
  --work-dir PATH             work directory (default: <workspace>/.scratch/perf)
  --results-dir PATH          results directory (default: <work-dir>/results)
  --no-compare                skip the automatic comparison against a previous run
  --json                      print only the RunRecord JSON on stdout
  -h, --help                  show this help

Profiles:
  smoke  runs=1  scan=1000 files   query=2000 tracks          metadata=50 files  fingerprint=2000 tracks,pass=100 tracks  duplicates=2000 tracks  fidelity=100 tracks
  core   runs=3  scan=100000 files query=100000,500000 tracks metadata=5000 files fingerprint=10000,50000 tracks,pass=500 tracks  duplicates=10000,50000 tracks  fidelity=500 tracks,10000/50000 views+storage
  full   runs=5  scan=100000 files query=100000,500000,1000000 tracks metadata=5000 files fingerprint=10000,50000 tracks,pass=500 tracks  duplicates=10000,50000 tracks  fidelity=500 tracks,10000/50000 views+storage

Suite defaults: smoke/core run scan+queries; full runs scan+queries+metadata.
An explicit suite always runs. The metadata tagged_art_300k fixture writes a
300 KB cover into every file (about 1.5 GB at 5,000 files), so it is generated
only when the metadata suite is requested. The fingerprint and duplicates suites are explicit:
the fingerprint extract fixture builds real FLAC/MP3/AAC Tracks from the
committed Gate 0 corpus, its storage fixture seeds the production fingerprint
table, its extract.long case fingerprints one cached 3-minute WAV three times
per sample (tracks=1,seconds=180,rounds=3), and its pass case runs the
production FingerprintPass over 500 real short audio Tracks (100 at smoke)
with seeded duplicate groups; and the duplicates suite seeds stored
fingerprints with duplicate groups, measures production matching within the
Gate 0 budgets, measures the Duplicate Tracks projection's first read without
reading fingerprint BLOBs, and measures per-path analysis-data clear with
bounded disk reclaim on a two-root store.
The fidelity suite is also explicit: it measures the production Fidelity
analyzer over committed corpus fixtures and a generated 180-second WAV, runs
the library-wide Fidelity Pass over real audio Tracks, measures Fidelity
Passport and flagged-window first reads, inspects the generated long Track,
and measures Fidelity Passport store growth through batch upserts.

Exit status is nonzero when any measured case has errors or fails verification.
";

const COMPARE_HELP: &str = "\
Usage: perf compare [options] [baseline.json] [current.json]

No paths compare the latest two run records. One path compares that baseline
against the latest run. Two paths compare those records directly.

Options:
  --results-dir PATH   where latest runs are found (default: <workspace>/.scratch/perf/results)
  --min-change PCT     percentage change floor (default: 5.0)
  -h, --help           show this help

Rule: delta = (current median - baseline median) / baseline median. A delta
below max(--min-change% of baseline, 0.01 ms = 10,000 ns) is no clear change.
Faster/slower requires non-overlapping min..max ranges; overlapping ranges are
inconclusive. Fewer than 2 samples on either side is inconclusive. errors>0 or
verified=false is invalid. Different profile, fixture schema, OS, arch, logical
CPUs, rustc, or debug build is not comparable. Cases pair by (id, dataset).
";

const LIST_HELP: &str = "\
Usage: perf list [options]

Options:
  --profile smoke|core|full   profile whose datasets are shown (default: core)
  -h, --help                  show this help

Lists every case in the selected profile, including suites the profile does
not run by default (marked tier=explicit). Use the case id with --filter.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuiteChoice {
    All,
    One(Suite),
}

struct RunOptions {
    profile: Profile,
    suite: Option<SuiteChoice>,
    runs: Option<usize>,
    query_tracks: Option<Vec<usize>>,
    filter: Option<String>,
    work_dir: Option<PathBuf>,
    results_dir: Option<PathBuf>,
    no_compare: bool,
    json: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            profile: Profile::Core,
            suite: None,
            runs: None,
            query_tracks: None,
            filter: None,
            work_dir: None,
            results_dir: None,
            no_compare: false,
            json: false,
        }
    }
}

#[derive(Default)]
struct CompareOptions {
    results_dir: Option<PathBuf>,
    min_change_pct: Option<f64>,
}

#[derive(Default)]
struct ListOptions {
    profile: Option<Profile>,
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let code = match dispatch(&arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            2
        }
    };
    if code != 0 {
        std::process::exit(code);
    }
}

fn dispatch(arguments: &[String]) -> Result<i32, String> {
    let Some(command) = arguments.first() else {
        print!("{TOP_HELP}");
        return Ok(0);
    };
    match command.as_str() {
        "run" => execute_run(&arguments[1..]),
        "compare" => execute_compare(&arguments[1..]),
        "list" => execute_list(&arguments[1..]),
        "-h" | "--help" | "help" => {
            print!("{TOP_HELP}");
            Ok(0)
        }
        other => Err(format!(
            "unknown command {other:?}; expected run, compare, or list"
        )),
    }
}

fn wants_help(arguments: &[String]) -> bool {
    arguments
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
}

fn execute_list(arguments: &[String]) -> Result<i32, String> {
    if wants_help(arguments) {
        print!("{LIST_HELP}");
        return Ok(0);
    }
    let mut options = ListOptions::default();
    let mut index = 0usize;
    while index < arguments.len() {
        let argument = arguments[index].clone();
        let (name, inline) = split_option(&argument);
        match name {
            "--profile" => {
                let value = option_value(arguments, &mut index, inline, "--profile")?;
                options.profile = Some(parse_profile(&value)?);
            }
            other => return Err(format!("unknown list option {other:?}")),
        }
        index += 1;
    }
    let profile = options.profile.unwrap_or(Profile::Core);
    model::print_case_list(&model::cases_for(profile), profile);
    Ok(0)
}

fn execute_compare(arguments: &[String]) -> Result<i32, String> {
    if wants_help(arguments) {
        print!("{COMPARE_HELP}");
        return Ok(0);
    }
    let mut options = CompareOptions::default();
    let mut positionals = Vec::new();
    let mut index = 0usize;
    while index < arguments.len() {
        let argument = arguments[index].clone();
        if !argument.starts_with('-') {
            positionals.push(argument);
            index += 1;
            continue;
        }
        let (name, inline) = split_option(&argument);
        match name {
            "--results-dir" => {
                let value = option_value(arguments, &mut index, inline, "--results-dir")?;
                options.results_dir = Some(PathBuf::from(value));
            }
            "--min-change" => {
                let value = option_value(arguments, &mut index, inline, "--min-change")?;
                let percent: f64 = value
                    .parse()
                    .map_err(|_| format!("--min-change expects a number, got {value:?}"))?;
                if !percent.is_finite() || percent < 0.0 {
                    return Err("--min-change must be a finite non-negative percentage".to_string());
                }
                options.min_change_pct = Some(percent);
            }
            other => return Err(format!("unknown compare option {other:?}")),
        }
        index += 1;
    }
    if positionals.len() > 2 {
        return Err("compare takes at most two record paths".to_string());
    }
    let results_dir = match options.results_dir {
        Some(path) => path,
        None => workspace_root()?
            .join(".scratch")
            .join("perf")
            .join("results"),
    };
    let min_change_pct = options.min_change_pct.unwrap_or(5.0);
    let (baseline, current) = match positionals.as_slice() {
        [] => compare::latest_two(&results_dir)?,
        [baseline] => {
            let current = compare::latest_one(&results_dir)?;
            (
                compare::resolve_result_path(&results_dir, baseline),
                current,
            )
        }
        [baseline, current] => (
            compare::resolve_result_path(&results_dir, baseline),
            compare::resolve_result_path(&results_dir, current),
        ),
        _ => unreachable!("positionals length was checked"),
    };
    compare::compare_paths(&baseline, &current, min_change_pct)?;
    Ok(0)
}

#[allow(clippy::too_many_lines)]
fn execute_run(arguments: &[String]) -> Result<i32, String> {
    if wants_help(arguments) {
        print!("{RUN_HELP}");
        return Ok(0);
    }
    if cfg!(debug_assertions) {
        return Err(
            "refusing to run a performance benchmark in a debug build; use \
             cargo run --release -p riff-backend --example perf -- ..."
                .to_string(),
        );
    }
    let options = parse_run_options(arguments)?;
    let run_start = Instant::now();
    let workspace = Workspace::discover(options.work_dir.clone(), options.results_dir.clone())?;
    let query_tracks = options
        .query_tracks
        .as_deref()
        .unwrap_or_else(|| options.profile.query_tracks());
    let (cases, suites) = select_cases(
        options.profile,
        options.suite,
        options.filter.as_deref(),
        query_tracks,
    )?;
    let runs = options.runs.unwrap_or_else(|| options.profile.runs());
    if runs == 0 {
        return Err("--runs must be at least 1".to_string());
    }
    let environment = capture_environment()?;
    let created_unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("system clock predates the Unix epoch: {error}"))?
        .as_secs();

    eprintln!(
        "# {} cases, {} samples each, profile {}",
        cases.len(),
        runs,
        options.profile.as_str()
    );
    let mut measurements = Vec::with_capacity(cases.len());
    for suite in [
        Suite::Scan,
        Suite::Queries,
        Suite::Metadata,
        Suite::Fingerprint,
        Suite::Duplicates,
        Suite::Fidelity,
    ] {
        if !suites.contains(&suite) {
            continue;
        }
        let subset: Vec<Case> = cases
            .iter()
            .filter(|case| case.suite == suite)
            .cloned()
            .collect();
        if subset.is_empty() {
            continue;
        }
        let measured = match suite {
            Suite::Scan => scan::run_scan_suite(options.profile, &subset, runs, &workspace)?,
            Suite::Queries => queries::run_query_suite(query_tracks, &subset, runs, &workspace)?,
            Suite::Metadata => {
                metadata::run_metadata_suite(options.profile, &subset, runs, &workspace)?
            }
            Suite::Fingerprint => {
                fingerprint::run_fingerprint_suite(options.profile, &subset, runs, &workspace)?
            }
            Suite::Duplicates => {
                duplicates::run_duplicates_suite(options.profile, &subset, runs, &workspace)?
            }
            Suite::Fidelity => {
                fidelity::run_fidelity_suite(options.profile, &subset, runs, &workspace)?
            }
        };
        measurements.extend(measured);
    }

    let record = RunRecord {
        schema_version: model::RUN_RECORD_SCHEMA_VERSION,
        harness_version: model::HARNESS_VERSION.to_string(),
        created_unix_secs,
        profile: options.profile.as_str().to_string(),
        suites: suites
            .iter()
            .map(|suite| suite.as_str().to_string())
            .collect(),
        filter: options.filter.clone(),
        environment,
        fixture_schema: model::FIXTURE_SCHEMA_VERSION,
        measurements,
        process: resources::capture(run_start),
    };
    let saved_path = save_run_record(&workspace.results, &record)?;
    eprintln!("# saved {}", saved_path.display());

    if options.json {
        let json = serde_json::to_string_pretty(&record)
            .map_err(|error| format!("cannot serialize the run record: {error}"))?;
        println!("{json}");
    } else {
        print_run_summary(&record, runs, &options);
        if !options.no_compare {
            auto_compare(&workspace.results, &saved_path, &record);
        }
    }

    let invalid = record
        .measurements
        .iter()
        .filter(|measurement| !measurement.is_valid())
        .count();
    if invalid > 0 {
        eprintln!("# {invalid} measurement(s) invalid; exit status 1");
        return Ok(1);
    }
    Ok(0)
}

fn parse_run_options(arguments: &[String]) -> Result<RunOptions, String> {
    let mut options = RunOptions::default();
    let mut index = 0usize;
    while index < arguments.len() {
        let argument = arguments[index].clone();
        let (name, inline) = split_option(&argument);
        match name {
            "--profile" => {
                let value = option_value(arguments, &mut index, inline, "--profile")?;
                options.profile = parse_profile(&value)?;
            }
            "--suite" => {
                let value = option_value(arguments, &mut index, inline, "--suite")?;
                options.suite = Some(parse_suite(&value)?);
            }
            "--runs" => {
                let value = option_value(arguments, &mut index, inline, "--runs")?;
                options.runs = Some(parse_positive_usize(&value, "--runs")?);
            }
            "--query-tracks" => {
                let value = option_value(arguments, &mut index, inline, "--query-tracks")?;
                options.query_tracks = Some(parse_query_tracks(&value)?);
            }
            "--filter" => {
                let value = option_value(arguments, &mut index, inline, "--filter")?;
                if value.is_empty() {
                    return Err("--filter must not be empty".to_string());
                }
                options.filter = Some(value);
            }
            "--work-dir" => {
                let value = option_value(arguments, &mut index, inline, "--work-dir")?;
                options.work_dir = Some(PathBuf::from(value));
            }
            "--results-dir" => {
                let value = option_value(arguments, &mut index, inline, "--results-dir")?;
                options.results_dir = Some(PathBuf::from(value));
            }
            "--no-compare" => {
                if inline.is_some() {
                    return Err("--no-compare takes no value".to_string());
                }
                options.no_compare = true;
            }
            "--json" => {
                if inline.is_some() {
                    return Err("--json takes no value".to_string());
                }
                options.json = true;
            }
            other => return Err(format!("unknown run option {other:?}")),
        }
        index += 1;
    }
    Ok(options)
}

fn split_option(argument: &str) -> (&str, Option<&str>) {
    match argument.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (argument, None),
    }
}

fn option_value(
    arguments: &[String],
    index: &mut usize,
    inline: Option<&str>,
    option: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value.to_string());
    }
    *index += 1;
    arguments
        .get(*index)
        .cloned()
        .ok_or_else(|| format!("{option} needs a value"))
}

fn parse_profile(value: &str) -> Result<Profile, String> {
    Profile::parse(value)
        .ok_or_else(|| format!("unknown profile {value:?}; expected smoke, core, or full"))
}

fn parse_suite(value: &str) -> Result<SuiteChoice, String> {
    if value == "all" {
        return Ok(SuiteChoice::All);
    }
    Suite::parse(value).map(SuiteChoice::One).ok_or_else(|| {
        format!(
            "unknown suite {value:?}; expected scan, queries, metadata, fingerprint, duplicates, fidelity, or all"
        )
    })
}

fn parse_query_tracks(value: &str) -> Result<Vec<usize>, String> {
    let mut tracks = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("--query-tracks expects a comma-separated list of sizes".to_string());
        }
        let count = parse_positive_usize(part, "--query-tracks")?;
        if !tracks.contains(&count) {
            tracks.push(count);
        }
    }
    Ok(tracks)
}

fn parse_positive_usize(value: &str, option: &str) -> Result<usize, String> {
    let parsed: usize = value
        .parse()
        .map_err(|_| format!("{option} expects a positive integer, got {value:?}"))?;
    if parsed == 0 {
        return Err(format!("{option} must be at least 1"));
    }
    Ok(parsed)
}

fn select_cases(
    profile: Profile,
    choice: Option<SuiteChoice>,
    filter: Option<&str>,
    query_tracks: &[usize],
) -> Result<(Vec<Case>, Vec<Suite>), String> {
    let chosen: Vec<Suite> = match choice {
        Some(SuiteChoice::All) => vec![
            Suite::Scan,
            Suite::Queries,
            Suite::Metadata,
            Suite::Fingerprint,
            Suite::Duplicates,
            Suite::Fidelity,
        ],
        Some(SuiteChoice::One(suite)) => vec![suite],
        None => profile.default_suites().to_vec(),
    };
    let mut cases: Vec<Case> = model::cases_for_query_tracks(profile, query_tracks)
        .into_iter()
        .filter(|case| chosen.contains(&case.suite))
        .collect();
    if let Some(filter) = filter {
        cases.retain(|case| case.id.contains(filter));
        if cases.is_empty() {
            return Err(format!(
                "--filter {filter:?} matched no case id in the selected suites"
            ));
        }
    }
    let ordered_suites = [
        Suite::Scan,
        Suite::Queries,
        Suite::Metadata,
        Suite::Fingerprint,
        Suite::Duplicates,
        Suite::Fidelity,
    ]
    .into_iter()
    .filter(|suite| cases.iter().any(|case| case.suite == *suite))
    .collect();
    Ok((cases, ordered_suites))
}

fn print_run_summary(record: &RunRecord, runs: usize, options: &RunOptions) {
    println!(
        "profile {} | suites {} | cases {} | samples/case {}",
        record.profile,
        record.suites.join(","),
        record.measurements.len(),
        runs
    );
    let filter = options.filter.as_deref().unwrap_or("");
    if !filter.is_empty() {
        println!("filter: {filter}");
    }
    let environment = &record.environment;
    println!(
        "process: wall {} ms | cpu {} ms | peak working set {} | peak commit {}",
        model::format_ms(record.process.wall_ns),
        model::format_ms(record.process.cpu_ns),
        record
            .process
            .peak_working_set_bytes
            .map_or_else(|| "unknown".to_string(), model::format_bytes),
        record
            .process
            .peak_commit_bytes
            .map_or_else(|| "unknown".to_string(), model::format_bytes)
    );
    println!(
        "environment: {} {} | {} logical CPUs | rustc {} | git {} | dirty {:?}",
        environment.os,
        environment.arch,
        environment.logical_cpus,
        environment.rustc_version.as_deref().unwrap_or("unknown"),
        environment.git_commit.as_deref().unwrap_or("unknown"),
        environment.git_dirty
    );
    model::print_measurement_table(&record.measurements);
    let valid = record
        .measurements
        .iter()
        .filter(|measurement| measurement.is_valid())
        .count();
    println!("{valid}/{} measurements valid", record.measurements.len());
}

fn auto_compare(results_dir: &Path, saved_path: &Path, record: &RunRecord) {
    let Some(previous) = compare::latest_previous(
        results_dir,
        &record.profile,
        record.fixture_schema,
        saved_path,
    ) else {
        eprintln!(
            "# no previous {} run with fixture schema {} to compare",
            record.profile, record.fixture_schema
        );
        return;
    };
    let baseline = match compare::load_record(&previous) {
        Ok(baseline) => baseline,
        Err(error) => {
            eprintln!("# cannot load the previous run: {error}");
            return;
        }
    };
    println!();
    compare::print_comparison(&previous, saved_path, &baseline, record, 5.0);
}

fn save_run_record(results_dir: &Path, record: &RunRecord) -> Result<PathBuf, String> {
    let json = serde_json::to_vec_pretty(record)
        .map_err(|error| format!("cannot serialize the run record: {error}"))?;
    for attempt in 0..1_000u16 {
        let path = results_dir.join(format!(
            "perf-{}-{}-{}-{attempt}.json",
            record.profile,
            record.created_unix_secs,
            std::process::id()
        ));
        if path.exists() {
            continue;
        }
        std::fs::write(&path, &json)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        return Ok(path);
    }
    Err(format!(
        "cannot find a unique result filename in {}",
        results_dir.display()
    ))
}

fn capture_environment() -> Result<model::Environment, String> {
    let root = workspace_root()?;
    let rustc_version =
        command_stdout("rustc", &["--version"], &root).filter(|value| !value.is_empty());
    let git_commit = command_stdout("git", &["rev-parse", "--short=12", "HEAD"], &root)
        .filter(|value| !value.is_empty());
    let git_dirty =
        command_stdout("git", &["status", "--porcelain"], &root).map(|status| !status.is_empty());
    let target = std::env::var("CARGO_BUILD_TARGET")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| option_env!("TARGET").map(str::to_string));
    Ok(model::Environment {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        logical_cpus: std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        rustc_version,
        git_commit,
        git_dirty,
        debug_build: cfg!(debug_assertions),
        target,
    })
}

fn command_stdout(program: &str, arguments: &[&str], directory: &Path) -> Option<String> {
    let output = Command::new(program)
        .args(arguments)
        .current_dir(directory)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_and_suite_selection_keep_registry_order() {
        let (cases, suites) = select_cases(
            Profile::Smoke,
            Some(SuiteChoice::One(Suite::Queries)),
            Some("store."),
            Profile::Smoke.query_tracks(),
        )
        .expect("selection");
        assert_eq!(suites, vec![Suite::Queries]);
        assert!(cases.iter().all(|case| case.id.starts_with("store.")));
        assert_eq!(
            cases.first().map(|case| case.id),
            Some("store.tracks_page.path_first")
        );
        assert!(
            select_cases(
                Profile::Smoke,
                None,
                Some("metadata."),
                Profile::Smoke.query_tracks()
            )
            .is_err(),
            "a filter matching no case in the selected suites must error"
        );
    }

    #[test]
    fn explicit_suite_and_all_suite_selection() {
        let (_, suites) = select_cases(
            Profile::Smoke,
            Some(SuiteChoice::All),
            None,
            Profile::Smoke.query_tracks(),
        )
        .expect("all suites");
        assert_eq!(
            suites,
            vec![
                Suite::Scan,
                Suite::Queries,
                Suite::Metadata,
                Suite::Fingerprint,
                Suite::Duplicates,
                Suite::Fidelity
            ]
        );
        let (_, defaults) = select_cases(Profile::Core, None, None, Profile::Core.query_tracks())
            .expect("default suites");
        assert_eq!(defaults, vec![Suite::Scan, Suite::Queries]);
        assert_eq!(
            parse_suite("fidelity").expect("--suite fidelity"),
            SuiteChoice::One(Suite::Fidelity)
        );
        let (fidelity_cases, fidelity_suites) = select_cases(
            Profile::Smoke,
            parse_suite("fidelity").ok(),
            None,
            Profile::Smoke.query_tracks(),
        )
        .expect("--suite fidelity selection");
        assert_eq!(fidelity_suites, vec![Suite::Fidelity]);
        assert!(
            fidelity_cases
                .iter()
                .all(|case| case.suite == Suite::Fidelity)
        );
    }

    #[test]
    fn fingerprint_suite_selection_keeps_stable_ids_and_datasets() {
        let (cases, suites) = select_cases(
            Profile::Core,
            Some(SuiteChoice::One(Suite::Fingerprint)),
            None,
            Profile::Core.query_tracks(),
        )
        .expect("fingerprint selection");
        assert_eq!(suites, vec![Suite::Fingerprint]);
        let ids: Vec<&str> = cases.iter().map(|case| case.id).collect();
        assert_eq!(
            ids,
            vec![
                "fingerprint.extract",
                "fingerprint.extract.long",
                "fingerprint.pass",
                "fingerprint.storage",
                "fingerprint.storage"
            ]
        );
        let datasets: Vec<&str> = cases.iter().map(|case| case.dataset.as_str()).collect();
        assert!(datasets[0].starts_with("tracks=3,formats=flac,mp3,aac"));
        assert_eq!(datasets[1], "tracks=1,seconds=180,rounds=3");
        assert_eq!(datasets[2], "tracks=500");
        assert_eq!(datasets[3], "tracks=10000");
        assert_eq!(datasets[4], "tracks=50000");
        assert!(cases.iter().all(|case| case.tier == "explicit"));
        assert!(cases.iter().all(|case| case.suite == Suite::Fingerprint));

        // The long extraction case is fixed across profiles; pass follows the
        // profile (100 at smoke, 500 at core/full), while storage follows the
        // profile's fingerprint_tracks sizes.
        for (profile, pass_tracks, storage_count) in [
            (Profile::Smoke, "tracks=100", 1),
            (Profile::Core, "tracks=500", 2),
            (Profile::Full, "tracks=500", 2),
        ] {
            let (cases, _) = select_cases(
                profile,
                Some(SuiteChoice::One(Suite::Fingerprint)),
                None,
                profile.query_tracks(),
            )
            .expect("fingerprint selection");
            let mut expected_ids = vec![
                "fingerprint.extract",
                "fingerprint.extract.long",
                "fingerprint.pass",
            ];
            expected_ids.extend(std::iter::repeat_n("fingerprint.storage", storage_count));
            let ids: Vec<&str> = cases.iter().map(|case| case.id).collect();
            assert_eq!(ids, expected_ids);
            assert_eq!(cases[1].dataset, "tracks=1,seconds=180,rounds=3");
            assert_eq!(cases[2].dataset, pass_tracks);
            assert_eq!(
                cases[3..]
                    .iter()
                    .map(|case| case.dataset.as_str())
                    .collect::<Vec<_>>(),
                profile
                    .fingerprint_tracks()
                    .iter()
                    .map(|tracks| format!("tracks={tracks}"))
                    .collect::<Vec<_>>()
            );
            assert!(cases.iter().all(|case| case.tier == "explicit"));
            assert!(cases.iter().all(|case| case.suite == Suite::Fingerprint));
        }
    }

    #[test]
    fn duplicates_suite_selection_keeps_stable_ids_and_datasets() {
        for (profile, scope_dataset, dense_dataset) in [
            (
                Profile::Smoke,
                "tracks=2000,roots=2,scope=root",
                "tracks=2000,groups=20,group_size=20",
            ),
            (
                Profile::Core,
                "tracks=50000,roots=2,scope=root",
                "tracks=10000,groups=100,group_size=20",
            ),
            (
                Profile::Full,
                "tracks=50000,roots=2,scope=root",
                "tracks=10000,groups=100,group_size=20",
            ),
        ] {
            let (cases, suites) = select_cases(
                profile,
                Some(SuiteChoice::One(Suite::Duplicates)),
                None,
                profile.query_tracks(),
            )
            .expect("duplicates selection");
            assert_eq!(suites, vec![Suite::Duplicates]);
            let ids: Vec<&str> = cases.iter().map(|case| case.id).collect();
            let mut expected_ids = match profile {
                Profile::Smoke => vec![
                    "duplicates.match",
                    "duplicates.views.first_read",
                    "duplicates.clear",
                ],
                Profile::Core | Profile::Full => vec![
                    "duplicates.match",
                    "duplicates.match",
                    "duplicates.views.first_read",
                    "duplicates.views.first_read",
                    "duplicates.clear",
                ],
            };
            expected_ids.push("duplicates.views.scoped");
            expected_ids.push("duplicates.views.dense_groups");
            assert_eq!(ids, expected_ids);
            let datasets: Vec<&str> = cases.iter().map(|case| case.dataset.as_str()).collect();
            let mut expected_datasets = match profile {
                Profile::Smoke => vec!["tracks=2000", "tracks=2000", "tracks=2000"],
                Profile::Core | Profile::Full => vec![
                    "tracks=10000",
                    "tracks=50000",
                    "tracks=10000",
                    "tracks=50000",
                    "tracks=10000",
                ],
            };
            expected_datasets.push(scope_dataset);
            expected_datasets.push(dense_dataset);
            assert_eq!(datasets, expected_datasets);
            assert!(cases.iter().all(|case| case.tier == "explicit"));
            assert!(cases.iter().all(|case| case.suite == Suite::Duplicates));
        }
    }

    #[test]
    fn fidelity_suite_selection_keeps_stable_ids_and_datasets() {
        let (smoke_cases, smoke_suites) = select_cases(
            Profile::Smoke,
            Some(SuiteChoice::One(Suite::Fidelity)),
            None,
            Profile::Smoke.query_tracks(),
        )
        .expect("smoke fidelity selection");
        assert_eq!(smoke_suites, vec![Suite::Fidelity]);
        assert!(smoke_cases.iter().all(|case| case.tier == "explicit"));
        let smoke_ids: Vec<&str> = smoke_cases.iter().map(|case| case.id).collect();
        assert_eq!(
            smoke_ids,
            vec![
                "fidelity.analyze",
                "fidelity.analyze.long",
                "fidelity.pass",
                "fidelity.views.first_read",
                "fidelity.views.flagged",
                "fidelity.inspect",
                "fidelity.storage"
            ]
        );
        let smoke_datasets: Vec<&str> = smoke_cases
            .iter()
            .map(|case| case.dataset.as_str())
            .collect();
        assert_eq!(
            smoke_datasets,
            vec![
                "tracks=3,formats=flac,alac,rounds=2",
                "tracks=1,seconds=180,rounds=3",
                "tracks=100",
                "tracks=2000",
                "tracks=2000",
                "tracks=1,seconds=180,rounds=3",
                "tracks=2000"
            ]
        );

        let (core_cases, _) = select_cases(
            Profile::Core,
            Some(SuiteChoice::One(Suite::Fidelity)),
            None,
            Profile::Core.query_tracks(),
        )
        .expect("core fidelity selection");
        let core_datasets: Vec<&str> = core_cases
            .iter()
            .map(|case| case.dataset.as_str())
            .collect();
        assert_eq!(
            core_datasets,
            vec![
                "tracks=3,formats=flac,alac,rounds=8",
                "tracks=1,seconds=180,rounds=3",
                "tracks=500",
                "tracks=10000",
                "tracks=50000",
                "tracks=10000",
                "tracks=50000",
                "tracks=1,seconds=180,rounds=3",
                "tracks=10000",
                "tracks=50000"
            ]
        );
        assert!(core_cases.iter().all(|case| case.tier == "explicit"));
        assert!(
            Profile::Smoke
                .default_suites()
                .iter()
                .chain(Profile::Core.default_suites())
                .chain(Profile::Full.default_suites())
                .all(|suite| *suite != Suite::Fidelity),
            "fidelity is never a default suite"
        );

        let (all_cases, all_suites) = select_cases(
            Profile::Core,
            Some(SuiteChoice::All),
            Some("fidelity."),
            Profile::Core.query_tracks(),
        )
        .expect("all-suite fidelity selection");
        assert_eq!(all_suites, vec![Suite::Fidelity]);
        assert_eq!(all_cases.len(), core_cases.len());
    }

    #[test]
    fn scan_suite_selection_keeps_stable_ids_and_datasets() {
        for (profile, dataset_parallel, dataset_refresh) in [
            (Profile::Smoke, "roots=2,files=1000", "files=1000"),
            (Profile::Core, "roots=2,files=50000", "files=50000"),
            (Profile::Full, "roots=2,files=50000", "files=50000"),
        ] {
            let (cases, suites) = select_cases(
                profile,
                Some(SuiteChoice::One(Suite::Scan)),
                None,
                profile.query_tracks(),
            )
            .expect("scan selection");
            assert_eq!(suites, vec![Suite::Scan]);
            assert!(
                cases.iter().all(|case| case.tier == "default"),
                "scan suite is default tier"
            );
            let by_id = |id: &str| {
                cases
                    .iter()
                    .find(|case| case.id == id)
                    .unwrap_or_else(|| panic!("missing scan case {id}"))
            };
            let parallel = by_id("scan.parallel_roots");
            assert_eq!(parallel.group, "scan");
            assert_eq!(parallel.suite, Suite::Scan);
            assert_eq!(parallel.dataset, dataset_parallel);
            let refresh = by_id("scan.metadata_refresh");
            assert_eq!(refresh.group, "scan");
            assert_eq!(refresh.suite, Suite::Scan);
            assert_eq!(refresh.dataset, dataset_refresh);
            let walk_only = by_id("scan.walk_only");
            assert_eq!(
                walk_only.dataset,
                format!("files={}", profile.scan_files()),
                "original scan case keeps its files= dataset"
            );
        }
    }

    #[test]
    fn query_track_override_parses_and_selects() {
        let tracks = parse_query_tracks("100000, 500000,1000000,100000").expect("parse");
        assert_eq!(tracks, vec![100_000, 500_000, 1_000_000]);
        assert!(parse_query_tracks("").is_err());
        assert!(parse_query_tracks("0").is_err());

        let (cases, _) = select_cases(
            Profile::Full,
            Some(SuiteChoice::One(Suite::Queries)),
            None,
            &tracks,
        )
        .expect("selection");
        let mut datasets: Vec<&str> = cases.iter().map(|case| case.dataset.as_str()).collect();
        datasets.dedup();
        assert_eq!(
            datasets,
            vec!["tracks=100000", "tracks=500000", "tracks=1000000"]
        );
    }
}
