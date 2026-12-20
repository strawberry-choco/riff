//! Comparison rules for durable run records.
//!
//! Every verdict is computed from the JSON record alone: medians, sample
//! counts, min/max ranges, errors, and the record's environment.

use crate::model::{Measurement, RunRecord, format_ms};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ABSOLUTE_NOISE_FLOOR_NS: f64 = 10_000.0;

/// Runtimes are far below `f64`'s exact integer range; the comparison math
/// only needs a few significant digits.
#[allow(clippy::cast_precision_loss)]
fn ns_as_f64(nanoseconds: u64) -> f64 {
    nanoseconds as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    NotComparable,
    Invalid,
    SingleSample,
    NoClearChange,
    RangesOverlap,
    Faster,
    Slower,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotComparable => "not comparable",
            Self::Invalid => "invalid",
            Self::SingleSample => "inconclusive (single sample)",
            Self::NoClearChange => "no clear change",
            Self::RangesOverlap => "inconclusive (ranges overlap)",
            Self::Faster => "faster",
            Self::Slower => "slower",
        }
    }
}

/// Why two records cannot be compared, or `None` when they share every
/// comparability input the contract names.
pub fn incompatibility(baseline: &RunRecord, current: &RunRecord) -> Option<String> {
    let mut reasons = Vec::new();
    if baseline.profile != current.profile {
        reasons.push(format!(
            "profile {} vs {}",
            baseline.profile, current.profile
        ));
    }
    if baseline.fixture_schema != current.fixture_schema {
        reasons.push(format!(
            "fixture schema {} vs {}",
            baseline.fixture_schema, current.fixture_schema
        ));
    }
    if baseline.environment.os != current.environment.os {
        reasons.push(format!(
            "OS {} vs {}",
            baseline.environment.os, current.environment.os
        ));
    }
    if baseline.environment.arch != current.environment.arch {
        reasons.push(format!(
            "arch {} vs {}",
            baseline.environment.arch, current.environment.arch
        ));
    }
    if baseline.environment.logical_cpus != current.environment.logical_cpus {
        reasons.push(format!(
            "logical CPUs {} vs {}",
            baseline.environment.logical_cpus, current.environment.logical_cpus
        ));
    }
    if baseline.environment.rustc_version != current.environment.rustc_version {
        reasons.push(format!(
            "rustc {:?} vs {:?}",
            baseline.environment.rustc_version, current.environment.rustc_version
        ));
    }
    if baseline.environment.debug_build != current.environment.debug_build {
        reasons.push(format!(
            "debug build {} vs {}",
            baseline.environment.debug_build, current.environment.debug_build
        ));
    }
    if reasons.is_empty() {
        None
    } else {
        Some(reasons.join("; "))
    }
}

/// The comparison rule, in one place for printing and for the tests.
pub fn verdict(
    baseline: &Measurement,
    current: &Measurement,
    min_change_pct: f64,
    comparable: bool,
) -> Verdict {
    if !comparable {
        return Verdict::NotComparable;
    }
    if !baseline.is_valid() || !current.is_valid() {
        return Verdict::Invalid;
    }
    if baseline.samples_ns.len() < 2 || current.samples_ns.len() < 2 {
        return Verdict::SingleSample;
    }
    let threshold_ns =
        (ns_as_f64(baseline.median_ns) * min_change_pct / 100.0).max(ABSOLUTE_NOISE_FLOOR_NS);
    let median_delta_ns = ns_as_f64(current.median_ns) - ns_as_f64(baseline.median_ns);
    if median_delta_ns.abs() < threshold_ns {
        return Verdict::NoClearChange;
    }
    let ranges_overlap = current.min_ns <= baseline.max_ns && baseline.min_ns <= current.max_ns;
    if ranges_overlap {
        return Verdict::RangesOverlap;
    }
    if current.median_ns < baseline.median_ns {
        Verdict::Faster
    } else {
        Verdict::Slower
    }
}

fn delta_percent(baseline: &Measurement, current: &Measurement) -> Option<f64> {
    if baseline.median_ns == 0 {
        return None;
    }
    Some(
        (ns_as_f64(current.median_ns) - ns_as_f64(baseline.median_ns))
            / ns_as_f64(baseline.median_ns)
            * 100.0,
    )
}

fn format_delta(delta: Option<f64>) -> String {
    match delta {
        Some(value) => format!("{value:+.2}%"),
        None => "n/a".to_string(),
    }
}

pub fn load_record(path: &Path) -> Result<RunRecord, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {} as a run record: {error}", path.display()))
}

pub fn load_results(results_dir: &Path) -> Vec<(PathBuf, RunRecord)> {
    let entries = match std::fs::read_dir(results_dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!(
                "# cannot read results dir {}: {error}",
                results_dir.display()
            );
            return Vec::new();
        }
    };
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        match load_record(&path) {
            Ok(record) => results.push((path, record)),
            Err(error) => eprintln!("# skipping unreadable result: {error}"),
        }
    }
    results.sort_by(|(left_path, left), (right_path, right)| {
        left.created_unix_secs
            .cmp(&right.created_unix_secs)
            .then_with(|| left_path.cmp(right_path))
    });
    results
}

pub fn latest_previous(
    results_dir: &Path,
    profile: &str,
    fixture_schema: u32,
    exclude: &Path,
) -> Option<PathBuf> {
    load_results(results_dir)
        .into_iter()
        .rev()
        .find(|(path, record)| {
            path != exclude && record.profile == profile && record.fixture_schema == fixture_schema
        })
        .map(|(path, _)| path)
}

pub fn latest_one(results_dir: &Path) -> Result<PathBuf, String> {
    load_results(results_dir)
        .into_iter()
        .last()
        .map(|(path, _)| path)
        .ok_or_else(|| format!("no run records found in {}", results_dir.display()))
}

pub fn latest_two(results_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let results = load_results(results_dir);
    if results.len() < 2 {
        return Err(format!(
            "need at least two run records in {}, found {}",
            results_dir.display(),
            results.len()
        ));
    }
    let mut paths = results.into_iter().map(|(path, _)| path).rev();
    let current = paths.next().ok_or("no latest result")?;
    let baseline = paths.next().ok_or("no previous result")?;
    Ok((baseline, current))
}

pub fn resolve_result_path(results_dir: &Path, argument: &str) -> PathBuf {
    let as_path = PathBuf::from(argument);
    if as_path.is_file() {
        as_path
    } else {
        results_dir.join(argument)
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map_or_else(|| path.display().to_string(), str::to_string)
}

pub fn print_comparison(
    baseline_path: &Path,
    current_path: &Path,
    baseline: &RunRecord,
    current: &RunRecord,
    min_change_pct: f64,
) {
    println!(
        "baseline: {} (profile {}, created {})",
        display_name(baseline_path),
        baseline.profile,
        baseline.created_unix_secs
    );
    println!(
        "current:  {} (profile {}, created {})",
        display_name(current_path),
        current.profile,
        current.created_unix_secs
    );
    let incompatible = incompatibility(baseline, current);
    if let Some(reason) = incompatible.as_ref() {
        println!("records are not comparable: {reason}");
    }
    println!(
        "{:<38} {:<34} {:>5} {:>12} {:>5} {:>12} {:>10} {:<30}",
        "case", "dataset", "base_n", "base_med_ms", "cur_n", "cur_med_ms", "delta", "verdict"
    );

    let baseline_map: BTreeMap<(&str, &str), &Measurement> = baseline
        .measurements
        .iter()
        .map(|measurement| {
            (
                (measurement.id.as_str(), measurement.dataset.as_str()),
                measurement,
            )
        })
        .collect();
    let current_map: BTreeMap<(&str, &str), &Measurement> = current
        .measurements
        .iter()
        .map(|measurement| {
            (
                (measurement.id.as_str(), measurement.dataset.as_str()),
                measurement,
            )
        })
        .collect();

    for (key, base) in &baseline_map {
        match current_map.get(key) {
            Some(cur) => {
                let result = verdict(base, cur, min_change_pct, incompatible.is_none());
                println!(
                    "{:<38} {:<34} {:>5} {:>12} {:>5} {:>12} {:>10} {:<30}",
                    base.id,
                    base.dataset,
                    base.samples_ns.len(),
                    format_ms(base.median_ns),
                    cur.samples_ns.len(),
                    format_ms(cur.median_ns),
                    format_delta(delta_percent(base, cur)),
                    result.label()
                );
            }
            None => {
                println!("{:<38} {:<34} missing in current", base.id, base.dataset);
            }
        }
    }
    for (key, cur) in &current_map {
        if !baseline_map.contains_key(key) {
            println!("{:<38} {:<34} missing in baseline", cur.id, cur.dataset);
        }
    }

    println!(
        "rule: delta = (current median - baseline median) / baseline median. \
         |delta| below max(--min-change% of baseline, {:.2} ms) is no clear change. \
         Faster/slower needs non-overlapping min..max ranges; overlapping ranges are inconclusive. \
         Fewer than 2 samples is inconclusive. errors>0 or verified=false is invalid. \
         Different profile, fixture schema, OS, arch, logical CPUs, rustc, or debug build is not comparable.",
        ABSOLUTE_NOISE_FLOOR_NS / 1_000_000.0
    );
}

pub fn compare_paths(
    baseline_path: &Path,
    current_path: &Path,
    min_change_pct: f64,
) -> Result<(), String> {
    let baseline = load_record(baseline_path)?;
    let current = load_record(current_path)?;
    print_comparison(
        baseline_path,
        current_path,
        &baseline,
        &current,
        min_change_pct,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Environment, Measurement, ProcessResources};

    fn measurement(
        median_ns: u64,
        min_ns: u64,
        max_ns: u64,
        samples: usize,
        errors: usize,
        verified: bool,
    ) -> Measurement {
        Measurement {
            id: "case.one".to_string(),
            group: "group".to_string(),
            dataset: "files=1".to_string(),
            samples_ns: vec![median_ns; samples],
            median_ns,
            min_ns,
            max_ns,
            mean_ns: median_ns,
            errors,
            verified,
            work: Some(1),
            work_unit: Some("files".to_string()),
            notes: String::new(),
            result_bytes: None,
            candidate_pairs: None,
            verified_pairs: None,
            sqlite_reads: None,
            peak_rss_bytes: None,
        }
    }

    fn record(profile: &str, os: &str) -> RunRecord {
        RunRecord {
            schema_version: 3,
            harness_version: "3".to_string(),
            created_unix_secs: 1,
            profile: profile.to_string(),
            suites: vec!["scan".to_string()],
            filter: None,
            environment: Environment {
                os: os.to_string(),
                arch: "x86_64".to_string(),
                logical_cpus: 8,
                rustc_version: Some("rustc 1.97.0".to_string()),
                git_commit: None,
                git_dirty: None,
                debug_build: false,
                target: None,
            },
            fixture_schema: 1,
            measurements: Vec::new(),
            process: ProcessResources::default(),
        }
    }

    #[test]
    fn invalid_errors_or_unverified_lose_the_comparison() {
        let baseline = measurement(1_000_000, 900_000, 1_100_000, 3, 0, true);
        let errored = measurement(2_000_000, 1_900_000, 2_100_000, 3, 1, false);
        assert_eq!(verdict(&baseline, &errored, 5.0, true), Verdict::Invalid);
        let unverified = measurement(2_000_000, 1_900_000, 2_100_000, 3, 0, false);
        assert_eq!(verdict(&baseline, &unverified, 5.0, true), Verdict::Invalid);
    }

    #[test]
    fn one_sample_is_inconclusive() {
        let baseline = measurement(1_000_000, 900_000, 1_100_000, 1, 0, true);
        let current = measurement(2_000_000, 1_900_000, 2_100_000, 1, 0, true);
        assert_eq!(
            verdict(&baseline, &current, 5.0, true),
            Verdict::SingleSample
        );
    }

    #[test]
    fn percentage_floor_and_absolute_floor_both_suppress_noise() {
        let baseline = measurement(1_000_000, 900_000, 1_100_000, 3, 0, true);
        let within_five_percent = measurement(1_030_000, 1_020_000, 1_040_000, 3, 0, true);
        assert_eq!(
            verdict(&baseline, &within_five_percent, 5.0, true),
            Verdict::NoClearChange
        );

        let tiny = measurement(100_000, 90_000, 110_000, 3, 0, true);
        let eight_percent_but_under_ten_thousand =
            measurement(108_000, 107_000, 109_000, 3, 0, true);
        assert_eq!(
            verdict(&tiny, &eight_percent_but_under_ten_thousand, 5.0, true),
            Verdict::NoClearChange
        );
    }

    #[test]
    fn overlapping_ranges_are_inconclusive() {
        let baseline = measurement(1_000_000, 900_000, 1_100_000, 3, 0, true);
        let current = measurement(2_000_000, 1_050_000, 3_000_000, 3, 0, true);
        assert_eq!(
            verdict(&baseline, &current, 5.0, true),
            Verdict::RangesOverlap
        );
    }

    #[test]
    fn disjoint_ranges_are_faster_or_slower() {
        let baseline = measurement(1_100_000, 1_000_000, 1_200_000, 3, 0, true);
        let faster = measurement(600_000, 500_000, 700_000, 3, 0, true);
        assert_eq!(verdict(&baseline, &faster, 5.0, true), Verdict::Faster);
        assert_eq!(verdict(&faster, &baseline, 5.0, true), Verdict::Slower);
    }

    #[test]
    fn environment_mismatch_is_not_comparable() {
        assert_eq!(
            verdict(
                &measurement(1_000_000, 900_000, 1_100_000, 3, 0, true),
                &measurement(2_000_000, 1_900_000, 2_100_000, 3, 0, true),
                5.0,
                false
            ),
            Verdict::NotComparable
        );
        assert!(incompatibility(&record("smoke", "windows"), &record("core", "windows")).is_some());
        assert!(incompatibility(&record("smoke", "windows"), &record("smoke", "linux")).is_some());
        let mut fewer_cores = record("smoke", "windows");
        fewer_cores.environment.logical_cpus = 4;
        assert!(incompatibility(&record("smoke", "windows"), &fewer_cores).is_some());
        assert!(
            incompatibility(&record("smoke", "windows"), &record("smoke", "windows")).is_none()
        );
    }
}
