//! The manifest fence for `riff-gui-bridge`: the crate's edges are asserted
//! twice — by strata's `frontend-bridge` layer at the architecture gate and by
//! this fence at `cargo test` — so the bridge cannot quietly gain a `riff-*`
//! edge its layer does not name, an nsh engine/platform crate, or a profile
//! table.
//!
//! Modeled on the view vocabulary's `tests/fence_tests.rs`: a line-based
//! reader over the committed manifest, failing the build on the first
//! offending line. A second test reads the crate's own sources and fails on
//! any shell, screens or platform vocabulary — the reverse edges the split
//! forbids, which `rules/bridge-names-no-screens-or-platform.yml` also polices
//! at the architecture gate.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert by unwrap/expect/panic"
)]

/// The five `riff-*` edges the bridge may ever name: the backend for the
/// runtime the pump drives, the view vocabulary for the view types the signals
/// carry, the compiled translation dictionaries for the keyed sentences, the
/// theme crate for the palette and tokens, and the presentation primitives for
/// the row and sort-header builders that resolve the app's state into props.
const ALLOWED_RIFF_DEPS: [&str; 5] = [
    "riff-backend",
    "riff-gui-model",
    "riff-i18n",
    "riff-gui-theme",
    "riff-gui-components",
];

/// The external dependencies the bridge may name: nsh's core crate (signals,
/// the element tree and the reactive locale) and `tracing` for logging. No
/// engine, no platform crate, no other third-party crate.
const ALLOWED_EXTERNAL_DEPS: [&str; 2] = ["nsh-core", "tracing"];

#[test]
fn the_manifest_keeps_the_bridge_crate_off_the_ui_stack() {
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
        "the bridge crate names no riff-* crate but riff-backend, the view \
         vocabulary, the compiled translation dictionaries, riff-gui-theme and \
         riff-gui-components, no nsh crate but nsh-core, no third-party \
         dependency but nsh-core and tracing, and no profile table:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_manifest_declares_the_five_riff_edges() {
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
        "the bridge is a library crate: the `riff` binary stays in `riff-gui`"
    );
    assert!(
        !manifest.contains("[[bin]]"),
        "the bridge has no binary target of its own: the `riff` binary stays \
         the workspace's one frontend binary"
    );
    assert!(
        manifest.contains("publish = false"),
        "the bridge stays unpublished, like every frontend crate"
    );
}

/// The bridge crate names no shell, screens or platform vocabulary — the
/// reverse edges the split forbids. A source file that reaches for the app
/// crate's own roots (its `shell` or `screens` modules, its `platform`
/// adapters, or the app crate itself) is a violation; the allowed edges are
/// the backend, the view vocabulary, the dictionaries, the theme crate and the
/// presentation primitives, each named by its `riff_*` root.
#[test]
fn the_sources_name_no_shell_screens_or_platform_vocabulary() {
    const FORBIDDEN: [&str; 6] = [
        "crate::shell",
        "crate::screens",
        "crate::platform",
        "riff_gui::",
        "riff_gui_shell",
        "riff_gui_screens",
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
        "the bridge crate must name no shell, screens or platform vocabulary:\n{}",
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
