//! The manifest fence for `riff-cli`: the crate's edges are asserted twice —
//! by strata's `cli` layer at the architecture gate and by this fence at
//! `cargo test` — so the crate cannot quietly gain a `riff-*` edge its layer
//! does not name, an nsh crate, or a profile table.
//!
//! Modeled on the app crate's `tests/scaffold_tests.rs` fence: a line-based
//! reader over the committed manifest, failing the build on the first
//! offending line.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert by unwrap/expect/panic"
)]

/// The two `riff-*` edges the console front end may ever name: the backend
/// for the Composition Root and the Application Store sessions, and the
/// compiled translation dictionaries for the English-only keyed sentences.
const ALLOWED_RIFF_DEPS: [&str; 2] = ["riff-backend", "riff-i18n"];

/// The two external dependencies the console front end may name: `clap` for
/// the noun-verb grammar, `serde_json` for the JSON report. Both belong to
/// this crate alone; the GUI crates name neither.
const ALLOWED_EXTERNAL_DEPS: [&str; 2] = ["clap", "serde_json"];

#[test]
fn the_manifest_keeps_the_console_crate_off_the_ui_stack() {
    let mut offenders = Vec::new();
    let mut in_dependencies = false;
    for (num, line) in include_str!("../Cargo.toml").lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') {
            in_dependencies = line.ends_with("dependencies]");
            if line.starts_with("[profile.") {
                offenders.push(format!("line {}: {line}", num + 1));
            }
            continue;
        }
        if !in_dependencies || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let token = line.split(['.', '=', ' ', '\t']).next().unwrap_or("");
        let riff = token.starts_with("riff-") && !ALLOWED_RIFF_DEPS.contains(&token);
        let nsh = token.starts_with("nsh-") || token == "nsh";
        let third_party = !token.starts_with("riff-")
            && !ALLOWED_EXTERNAL_DEPS.contains(&token)
            && token != "std";
        if riff || nsh || third_party {
            offenders.push(format!("line {}: {line}", num + 1));
        }
    }
    assert!(
        offenders.is_empty(),
        "the console front end names no riff-* crate but riff-backend and \
         riff-i18n, no nsh crate, no third-party dependency but \
         clap and serde_json, and no profile table:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_manifest_declares_the_two_riff_edges() {
    let manifest = include_str!("../Cargo.toml");
    for dep in ALLOWED_RIFF_DEPS {
        assert!(
            manifest.lines().any(|line| {
                let line = line.trim();
                !line.starts_with('#') && line.split(['.', '=', ' ', '\t']).next() == Some(dep)
            }),
            "the manifest declares {dep}"
        );
    }
}

#[test]
fn the_crate_is_a_library_with_no_binary_of_its_own() {
    let manifest = include_str!("../Cargo.toml");
    assert!(
        manifest.contains("[lib]"),
        "the console front end is a library crate: the `riff` binary stays in \
         `riff-gui`"
    );
    assert!(
        !manifest.contains("[[bin]]"),
        "the console front end has no binary target of its own: the `riff` \
         binary stays the workspace's one frontend binary"
    );
    assert!(
        manifest.contains("publish = false"),
        "the console front end stays unpublished, like every frontend crate"
    );
}
