//! The manifest fence for `riff-gui-model`: the crate's edges are asserted
//! twice — by strata's `frontend-model` layer at the architecture gate and by
//! this fence at `cargo test` — so the vocabulary crate cannot quietly gain a
//! `riff-*` edge its layer does not name, an nsh engine/platform crate, or a
//! profile table.
//!
//! Modeled on the console front end's `tests/fence_tests.rs`: a line-based
//! reader over the committed manifest, failing the build on the first
//! offending line. A second test reads the crate's own sources and fails on
//! any bridge, shell or screens vocabulary — the reverse edges the split
//! forbids.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert by unwrap/expect/panic"
)]

/// The three `riff-*` edges the vocabulary crate may ever name: the backend
/// for the view types the signals carry, the compiled translation
/// dictionaries for the keyed sentences, and the theme crate for the palette
/// the appearance helpers hand back.
const ALLOWED_RIFF_DEPS: [&str; 3] = ["riff-backend", "riff-i18n", "riff-gui-theme"];

/// The external dependencies the vocabulary crate may name: nsh's core crate
/// (`t!`, the reactive locale), and chrono for the date picker's value type.
/// No engine, no platform crate, no other third-party crate.
const ALLOWED_EXTERNAL_DEPS: [&str; 2] = ["nsh-core", "chrono"];

#[test]
fn the_manifest_keeps_the_vocabulary_crate_off_the_ui_stack() {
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
        let nsh = (token.starts_with("nsh-") || token == "nsh") && token != "nsh-core";
        let third_party = !token.starts_with("riff-")
            && !ALLOWED_EXTERNAL_DEPS.contains(&token)
            && token != "std";
        if riff || nsh || third_party {
            offenders.push(format!("line {}: {line}", num + 1));
        }
    }
    assert!(
        offenders.is_empty(),
        "the vocabulary crate names no riff-* crate but riff-backend, the \
         compiled translation dictionaries and riff-gui-theme, no nsh crate \
         but nsh-core, no third-party dependency but nsh-core and chrono, \
         and no profile table:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_manifest_declares_the_three_riff_edges() {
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
        "the view vocabulary is a library crate: the `riff` binary stays in \
         `riff-gui`"
    );
    assert!(
        !manifest.contains("[[bin]]"),
        "the view vocabulary has no binary target of its own: the `riff` \
         binary stays the workspace's one frontend binary"
    );
    assert!(
        manifest.contains("publish = false"),
        "the view vocabulary stays unpublished, like every frontend crate"
    );
}

/// The vocabulary crate names no bridge, shell or screens vocabulary — the
/// reverse edges the split forbids. A source file that mentions the app
/// crate's own roots (its `bridge`, `shell` or `screens` modules) is a
/// violation; the allowed edges are the backend, the dictionaries and the
/// theme crate, each named by its `riff_*` root.
#[test]
fn the_sources_name_no_bridge_shell_or_screens_vocabulary() {
    const FORBIDDEN: [&str; 4] = [
        "riff_gui::",
        "riff_gui_components::",
        "riff_gui_model::bridge",
        "riff_gui_model::screens",
    ];
    let mut offenders = Vec::new();
    for path in source_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
        let source = std::fs::read_to_string(&path).expect("the source file is readable");
        for token in FORBIDDEN {
            if source.contains(token) {
                offenders.push(format!("{} names {token}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the vocabulary crate must name no bridge, shell or screens \
         vocabulary:\n{}",
        offenders.join("\n")
    );
}

/// Every `.rs` file under `dir`, recursively.
fn source_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(source_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    files
}
