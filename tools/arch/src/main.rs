//! riff-arch — one binary for riff's architecture gates.
//!
//! Installed with `cargo install --path tools/arch --locked`; the two tools
//! are dependencies, so one install puts everything on PATH:
//!
//! * `cargo strata` (strata.toml): crate graph, per-crate external dependency
//!   allowlists, and the domain/app/theme module boundaries.
//! * `ast-grep` (sgconfig.yml, rules/, rule-tests/): the source-level bans and
//!   their fixture tests.
//!
//! `riff-arch check` runs the rule fixtures, the source scan, the
//! manifest/module check, and the `Palette` authority fixture in that order.
//! `riff-arch sg ...` and `riff-arch strata check ...` delegate to the
//! embedded tools for debugging.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("check") => check(),
        Some("sg") => run_sg(&args[1..]),
        Some("strata") => run_strata(&args[1..]),
        Some("-h" | "--help" | "help") => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("riff-arch: unknown command `{other}`");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    eprintln!(
        "usage: riff-arch [check | sg <ast-grep args> | strata check [--manifest-path <Cargo.toml>] [--config <strata.toml>] [--strict]]\n\
         \n\
         check (the default) runs, from the workspace root:\n\
         \x20 1. ast-grep test  (the rule fixtures must match their snapshots)\n\
         \x20 2. ast-grep scan  (the source-level rules)\n\
         \x20 3. strata check   (crate graph, allowlists, module boundaries)\n\
         \x20 4. palette fixture (the authority rule fires outside the theme crate)"
    );
}

/// `riff-arch check`: fixtures, source scan, manifest/module check in order;
/// the first failure stops the run with its own exit code.
fn check() -> ExitCode {
    if let Some(root) = find_root()
        && std::env::set_current_dir(&root).is_err()
    {
        eprintln!("riff-arch: cannot enter workspace root {}", root.display());
        return ExitCode::from(2);
    }

    for step in [&["test"][..], &["scan"][..]] {
        let code = run_sg(&step.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
        if code != ExitCode::SUCCESS {
            return code;
        }
    }

    let code = run_strata(&["check".to_string()]);
    if code != ExitCode::SUCCESS {
        return code;
    }

    run_palette_authority_fixture()
}

/// The `Palette` authority fixture under `tools/arch/tests/fixtures/`: a
/// miniature workspace where the theme crate owns `Palette` and the app
/// crate may not construct it.
///
/// The gate must reject the app crate's constructions and stay silent on
/// its reads, so a rule that silently stops firing fails `riff-arch check`
/// here instead of passing a vacuous scan. The expected verdicts are the
/// four construction lines in `fixture-app/src/lib.rs`.
fn run_palette_authority_fixture() -> ExitCode {
    let manifest = PathBuf::from("tools/arch/tests/fixtures/palette-authority/Cargo.toml");
    if !manifest.is_file() {
        eprintln!("riff-arch: missing fixture {}", manifest.display());
        return ExitCode::from(2);
    }
    let outcome = match cargo_strata::run(Some(&manifest), None) {
        Ok(outcome) => outcome,
        Err(message) => {
            for line in message.lines() {
                eprintln!("error: {line}");
            }
            return ExitCode::from(2);
        }
    };
    let violations: Vec<&str> = outcome
        .lines
        .iter()
        .filter(|line| line.starts_with("error[authority]"))
        .map(String::as_str)
        .collect();
    let expected = [
        "crates/fixture-app/src/lib.rs:18",
        "crates/fixture-app/src/lib.rs:23",
        "crates/fixture-app/src/lib.rs:28",
        "crates/fixture-app/src/lib.rs:34",
    ];
    let locations: Vec<&str> = violations
        .iter()
        .filter_map(|line| {
            line.strip_prefix("error[authority]: ")
                .and_then(|rest| rest.split(": `").next())
        })
        .collect();
    let ok = outcome.errors == 0
        && outcome.violations == expected.len()
        && locations == expected
        && violations
            .iter()
            .all(|line| line.contains("only `crates/fixture-theme/src/**` may construct Palette"));
    if !ok {
        eprintln!(
            "riff-arch: palette authority fixture failed: expected {expected:?}, got {locations:?} ({} violations, {} errors)",
            outcome.violations, outcome.errors
        );
        for line in &outcome.lines {
            eprintln!("  {line}");
        }
        return ExitCode::from(1);
    }
    println!(
        "palette fixture: ok ({} authority violation(s) as expected)",
        violations.len()
    );
    ExitCode::SUCCESS
}

/// Walk up from the current directory to the directory holding both
/// architecture configs, so `riff-arch check` works from a subdirectory.
/// None means the caller is not inside the riff workspace; both tools will
/// report the missing config themselves.
fn find_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if dir.join("sgconfig.yml").is_file() && dir.join("strata.toml").is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Run the embedded ast-grep with a synthetic argv (the program name first, as
/// the CLI's clap parser expects). A scan or fixture failure comes back as an
/// error rather than an exit code; report it and fail with the same class of
/// non-zero code.
fn run_sg(args: &[String]) -> ExitCode {
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push("ast-grep".to_string());
    argv.extend_from_slice(args);
    match ast_grep::main_with_args(argv.into_iter()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::from(1)
        }
    }
}

/// Run the embedded cargo-strata check with cargo-strata's own CLI contract
/// (arguments and output format mirror its `check` subcommand).
fn run_strata(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) != Some("check") {
        eprintln!(
            "usage: riff-arch strata check [--manifest-path <Cargo.toml>] [--config <strata.toml>] [--strict]"
        );
        return ExitCode::from(2);
    }
    let mut manifest: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut strict = false;
    let mut it = args.iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--manifest-path" => match it.next() {
                Some(value) => manifest = Some(PathBuf::from(value)),
                None => {
                    eprintln!("--manifest-path needs a value");
                    return ExitCode::from(2);
                }
            },
            "--config" => match it.next() {
                Some(value) => config = Some(PathBuf::from(value)),
                None => {
                    eprintln!("--config needs a value");
                    return ExitCode::from(2);
                }
            },
            "--strict" => strict = true,
            other => {
                eprintln!("unknown argument `{other}`");
                return ExitCode::from(2);
            }
        }
    }

    match cargo_strata::run_with(manifest.as_deref(), config.as_deref(), strict) {
        Ok(outcome) => {
            for warning in &outcome.warnings {
                eprintln!("warning: {warning}");
            }
            for line in &outcome.lines {
                println!("{line}");
            }
            if outcome.violations > 0 {
                eprintln!("{} violation(s)", outcome.violations);
                ExitCode::from(1)
            } else if outcome.errors > 0 {
                ExitCode::from(2)
            } else {
                println!("strata: ok");
                ExitCode::SUCCESS
            }
        }
        Err(message) => {
            for line in message.lines() {
                eprintln!("error: {line}");
            }
            ExitCode::from(2)
        }
    }
}
