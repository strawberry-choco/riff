//! The manifest fence for `riff-gui-screens`: the crate's edges are asserted
//! twice — by strata's `frontend-screens` layer at the architecture gate and
//! by this fence at `cargo test` — so the View surfaces cannot quietly gain a
//! `riff-*` edge their layer does not name, an nsh engine/platform crate, or
//! a profile table.
//!
//! Modeled on the shell crate's `tests/fence_tests.rs`: a line-based reader
//! over the committed manifest, failing the build on the first offending
//! line. A second test reads the crate's own sources and fails on any
//! app-crate or platform vocabulary — the reverse edges the split forbids.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests assert by unwrap/expect/panic"
)]

/// The six `riff-*` edges the View surfaces may ever name: the backend for
/// the domain types the surfaces read, the view vocabulary for the view
/// types the signals carry, the theme crate for the palette and tokens, the
/// presentation primitives for the rows and controls, the bridge for the
/// signal bundle and the row-facts builder, and the shell for the traversal
/// and the pane-shell chrome the surfaces render inside.
const ALLOWED_RIFF_DEPS: [&str; 6] = [
    "riff-backend",
    "riff-gui-model",
    "riff-gui-theme",
    "riff-gui-components",
    "riff-gui-bridge",
    "riff-gui-shell",
];

/// The external dependencies the surfaces may name: nsh's core and base
/// crates (signals, the element tree, the reactive locale and the input
/// vocabulary the Inline Tag Editor's field reads) and `tracing` for logging.
/// No engine, no platform crate, no other third-party crate.
const ALLOWED_EXTERNAL_DEPS: [&str; 3] = ["nsh-core", "nsh-base", "tracing"];

#[test]
fn the_manifest_keeps_the_screens_crate_off_the_ui_stack() {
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
        "the screens crate names no riff-* crate but riff-backend, the view \
         vocabulary, riff-gui-theme, riff-gui-components, riff-gui-bridge and \
         riff-gui-shell, no nsh crate but nsh-core and nsh-base, no other \
         third-party dependency but tracing, and no profile table:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_manifest_declares_the_six_riff_edges() {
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
        "the screens crate is a library crate: the `riff` binary stays in `riff-gui`"
    );
    assert!(
        !manifest.contains("[[bin]]"),
        "the screens crate has no binary target of its own: the `riff` binary \
         stays the workspace's one frontend binary"
    );
    assert!(
        manifest.contains("publish = false"),
        "the screens crate stays unpublished, like every frontend crate"
    );
}

/// The View surfaces name no app-crate path and no platform path — the
/// reverse edges the split forbids. A source file that reaches for the app
/// crate's own roots (its `platform` module, the app crate itself) is a
/// violation; the allowed edges are the backend, the view vocabulary, the
/// theme crate, the presentation primitives, the bridge and the shell, each
/// named by its `riff_*` root.
#[test]
fn the_sources_name_no_app_crate_or_platform_vocabulary() {
    const FORBIDDEN: [&str; 4] = [
        "crate::platform",
        "riff_gui::",
        "riff_gui_platform",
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
        "the screens crate must name no app-crate or platform vocabulary:\n{}",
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
