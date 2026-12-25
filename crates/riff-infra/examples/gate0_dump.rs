//! Gate 0 measurement harness (kept minimal on purpose).
//!
//! `gate0_dump dump` analyzes every fidelity fixture through the real
//! analyzer and prints one JSON object per fixture with the measured facts
//! and the derived findings, so the Gate 0 record can calibrate thresholds
//! against the whole corpus. `gate0_dump perf <file> [runs]` measures wall
//! time for one file and samples its own peak working set with a PowerShell
//! poller.
//!
//! Not part of the CI suite: run explicitly with
//! `cargo run -p riff-infra --example gate0_dump -- dump`.

use riff_infra::audio::SymphoniaFidelityAnalyzer;
use riff_library::app::fidelity::{FindingInput, finding_mask, finding_sentence, findings};
use riff_library::infra::FidelityAnalyzer;
use riff_persistence::fidelity::FidelityStatus;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fidelity")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("dump") => dump(),
        Some("perf") => {
            let Some(file) = args.get(1) else {
                eprintln!("usage: gate0_dump perf <file> [runs]");
                std::process::exit(2);
            };
            let runs: usize = args
                .get(2)
                .and_then(|value| value.parse().ok())
                .unwrap_or(3);
            perf(Path::new(file), runs);
        }
        _ => {
            eprintln!("usage: gate0_dump dump | gate0_dump perf <file> [runs]");
            std::process::exit(2);
        }
    }
}

fn dump() {
    let manifest_path = corpus_dir().join("manifest.json");
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&manifest_path).expect("manifest.json is readable"),
    )
    .expect("manifest.json is valid JSON");
    let analyzer = SymphoniaFidelityAnalyzer::new();
    for file in manifest["files"].as_array().expect("files array") {
        let id = file["id"].as_str().expect("fixture id");
        let path = corpus_dir().join(file["path"].as_str().expect("fixture path"));
        let row = match analyzer.analyze_track(&path) {
            Ok(analysis) => {
                let input = FindingInput {
                    status: analysis.status,
                    facts: Some(&analysis.facts),
                    error: None,
                };
                let facts = &analysis.facts;
                json!({
                    "id": id,
                    "label": file["label"],
                    "status": analysis.status.as_str(),
                    "codec": facts.codec.stored_name(),
                    "lossless": facts.codec.is_lossless(),
                    "sample_rate": facts.sample_rate,
                    "channels": facts.channels,
                    "bit_depth": facts.bit_depth,
                    "loudness_lufs": facts.loudness_lufs,
                    "true_peak_dbtp": facts.true_peak_dbtp,
                    "sample_peak_dbfs": facts.sample_peak_dbfs,
                    "loudness_range_lu": facts.loudness_range_lu,
                    "plr_lu": facts.plr_lu,
                    "clipped_samples": facts.clipped_samples,
                    "clipped_runs": facts.clipped_runs,
                    "bandwidth_hz": facts.bandwidth_hz,
                    "edge_db_per_octave": facts.edge_db_per_octave,
                    "dead_zone_share": facts.dead_zone_share,
                    "effective_bit_depth": facts.effective_bit_depth,
                    "expected_frames": facts.expected_frames,
                    "decoded_frames": facts.decoded_frames,
                    "integrity": facts.integrity.as_str(),
                    "findings": findings(&input)
                        .iter()
                        .map(|finding| json!({
                            "kind": finding_kind(finding),
                            "sentence": finding_sentence(finding, facts.sample_rate),
                        }))
                        .collect::<Vec<_>>(),
                    "mask": finding_mask(&input),
                })
            }
            Err(error) => {
                let reason = error.to_string();
                let input = FindingInput {
                    status: FidelityStatus::Failed,
                    facts: None,
                    error: Some(&reason),
                };
                json!({
                    "id": id,
                    "label": file["label"],
                    "status": "failed",
                    "error": reason,
                    "findings": findings(&input)
                        .iter()
                        .map(|finding| json!({
                            "kind": finding_kind(finding),
                            "sentence": finding_sentence(finding, 0),
                        }))
                        .collect::<Vec<_>>(),
                    "mask": finding_mask(&input),
                })
            }
        };
        println!("{row}");
    }
}

fn finding_kind(finding: &riff_library::app::fidelity::Finding) -> &'static str {
    use riff_library::app::fidelity::Finding;
    match finding {
        Finding::Clipped { .. } => "Clipped",
        Finding::IntegrityMismatch => "IntegrityMismatch",
        Finding::Truncated { .. } => "Truncated",
        Finding::PossibleTranscode { .. } => "PossibleTranscode",
        Finding::PossibleUpscale { .. } => "PossibleUpscale",
        Finding::PossibleInflatedBitDepth { .. } => "PossibleInflatedBitDepth",
        Finding::Unreadable { .. } => "Unreadable",
    }
}

fn perf(file: &Path, runs: usize) {
    // Peak memory is sampled from OUTSIDE this process: print the pid first
    // so the driving script can poll `Get-Process` while the runs happen.
    // A PowerShell child of this process proved unreliable under this
    // environment (empty output or a hung `HasExited` loop).
    println!("pid={}", std::process::id());
    let analyzer = SymphoniaFidelityAnalyzer::new();
    // One warm-up decode settles allocator growth so the sampled peak is the
    // steady-state decode footprint, not first-touch overhead.
    let _ = analyzer.analyze_track(file);
    let mut walls = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let outcome = analyzer.analyze_track(file);
        walls.push(start.elapsed().as_secs_f64() * 1000.0);
        if let Err(error) = outcome {
            eprintln!("analysis failed: {error}");
            std::process::exit(1);
        }
    }
    println!(
        "perf file={} runs={runs} wall_ms={:?}",
        file.display(),
        walls
    );
}
