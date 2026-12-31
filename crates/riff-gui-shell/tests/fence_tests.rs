//! The manifest fence for `riff-gui-shell`: the crate's edges are asserted
//! twice — by strata's `frontend-shell` layer at the architecture gate and by
//! this fence at `cargo test` — so the shell cannot quietly gain a `riff-*`
//! edge its layer does not name, an nsh engine/platform crate, or a profile
//! table.
//!
//! Modeled on the bridge's `tests/fence_tests.rs`: a line-based reader over
//! the committed manifest, failing the build on the first offending line. A
//! second test reads the crate's own sources and fails on any View-surface,
//! platform or app-crate vocabulary — the reverse edges the split forbids,
//! which `rules/shell-names-no-screens.yml` also polices at the architecture
//! gate.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert by unwrap/expect/panic"
)]

/// The five `riff-*` edges the shell may ever name: the backend for the
/// events and domain types the chrome reads, the view vocabulary for the view
/// types the signals carry, the theme crate for the palette and tokens, the
/// presentation primitives for the rows and controls the shell names, and the
/// bridge for the signal bundle, the runtime model and the row-facts builder.
const ALLOWED_RIFF_DEPS: [&str; 5] = [
    "riff-backend",
    "riff-gui-model",
    "riff-gui-theme",
    "riff-gui-components",
    "riff-gui-bridge",
];

/// The external dependencies the shell may name: nsh's core and base crates
/// (signals, the element tree and the reactive locale). No engine, no
/// platform crate, no other third-party crate.
const ALLOWED_EXTERNAL_DEPS: [&str; 2] = ["nsh-core", "nsh-base"];

#[test]
fn the_manifest_keeps_the_shell_crate_off_the_ui_stack() {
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
        let nsh = token.starts_with("nsh-") && !ALLOWED_EXTERNAL_DEPS.contains(&token);
        let third_party = !token.starts_with("riff-")
            && !ALLOWED_EXTERNAL_DEPS.contains(&token)
            && token != "std";
        if riff || nsh || third_party {
            offenders.push(format!("line {}: {line}", num + 1));
        }
    }
    assert!(
        offenders.is_empty(),
        "the shell crate names no riff-* crate but riff-backend, the view \
         vocabulary, riff-gui-theme, riff-gui-components and riff-gui-bridge, \
         no nsh crate but nsh-core and nsh-base, no other third-party \
         dependency, and no profile table:\n{}",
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
        "the shell is a library crate: the `riff` binary stays in `riff-gui`"
    );
    assert!(
        !manifest.contains("[[bin]]"),
        "the shell has no binary target of its own: the `riff` binary stays \
         the workspace's one frontend binary"
    );
    assert!(
        manifest.contains("publish = false"),
        "the shell stays unpublished, like every frontend crate"
    );
}

/// The shell crate names no View surface, no platform path and no app-crate
/// path — the reverse edges the split forbids. A source file that reaches for
/// the app crate's own roots (its `screens` or `platform` modules, the app
/// crate itself) is a violation; the allowed edges are the backend, the view
/// vocabulary, the theme crate, the presentation primitives and the bridge,
/// each named by its `riff_*` root.
#[test]
fn the_sources_name_no_screens_or_platform_vocabulary() {
    const FORBIDDEN: [&str; 5] = [
        "crate::screens",
        "crate::platform",
        "riff_gui::",
        "riff_gui_screens",
        "riff_gui_platform",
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
        "the shell crate must name no screens or platform vocabulary:\n{}",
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
