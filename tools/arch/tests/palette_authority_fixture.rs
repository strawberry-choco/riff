//! The `Palette` authority rule's fixture: a miniature workspace where the
//! theme crate owns `Palette` and the app crate may not construct it.
//!
//! `riff-arch check` runs this fixture through `check()`, and the test here
//! pins the expected verdicts directly. It is gated on the `tool` feature
//! because `cargo-strata` is a `tool` dependency of this crate only.

#![cfg(feature = "tool")]

use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/palette-authority")
}

/// Run the fixture and return its authority violations in report order.
pub fn run_fixture() -> Vec<String> {
    let dir = fixture();
    let outcome = cargo_strata::run(Some(&dir.join("Cargo.toml")), None)
        .expect("the fixture workspace must run");
    assert_eq!(outcome.errors, 0, "fixture errors: {:?}", outcome.lines);
    outcome
        .lines
        .iter()
        .filter(|line| line.starts_with("error[authority]"))
        .cloned()
        .collect()
}

#[test]
fn the_authority_rule_fires_on_every_construction_and_is_silent_on_reads() {
    let violations = run_fixture();
    let joined = violations.join("\n");
    // Each construction is reported at the line it is written on, naming the
    // file and the allowed path. The theme crate's own constructors, the
    // module-level `palette::*` calls and the read of a palette are silent.
    let locations: Vec<&str> = violations
        .iter()
        .filter_map(|line| {
            line.strip_prefix("error[authority]: ")
                .and_then(|rest| rest.split(": `").next())
        })
        .collect();
    assert_eq!(
        locations,
        [
            "crates/fixture-app/src/lib.rs:18",
            "crates/fixture-app/src/lib.rs:23",
            "crates/fixture-app/src/lib.rs:28",
            "crates/fixture-app/src/lib.rs:34",
        ],
        "{joined}"
    );
    for line in &violations {
        assert!(
            line.contains("only `crates/fixture-theme/src/**` may construct Palette"),
            "{line}"
        );
    }
    assert!(!joined.contains("read_signal"), "{joined}");
    assert!(
        !joined.contains("error[authority]: crates/fixture-theme/"),
        "{joined}"
    );
}
