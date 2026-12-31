//! The N1 scaffold's guards: the brand mark ships, `nsh.json` agrees with
//! the bootstrap, the manifest keeps the nsh frontend out of egui, and the
//! root carries the theme file. Every assertion is over committed files and
//! pure registry metadata — no engine, no window.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests assert by unwrap/expect/panic"
)]

use std::path::Path;

use nsh_core::JsonValue;
use nsh_core::element::{AssetKind, Root};

#[test]
fn the_registry_ships_the_brand_mark() {
    let registry = riff_gui::registry();
    let mark = registry
        .asset_files()
        .find(|file| file.uri == "asset:/@riff-gui/brand/riff-1024.png")
        .expect("the registry ships the brand mark");
    assert_eq!(mark.kind, AssetKind::Image);
    let source = mark.source.expect("the brand mark carries a file source");
    assert!(
        Path::new(source).is_file(),
        "the mark's source must be a file: {source}"
    );
}

/// Every vendored license file rides the packaged asset registry, with a real
/// file behind it — a release that dropped the notices would fail here.
#[test]
fn the_registry_ships_the_license_files() {
    const EXPECTED: [&str; 5] = [
        "asset:/@riff-gui/licenses/chromaprint-next/LICENSE-MIT",
        "asset:/@riff-gui/licenses/chromaprint-next/LICENSE-LGPL-2.1",
        "asset:/@riff-gui/licenses/chromaprint-next/NOTICE.txt",
        "asset:/@riff-gui-theme/fonts/IBMPlexSans-LICENSE-OFL.txt",
        "asset:/@riff-gui-theme/icons/LICENSE-Lucide.txt",
    ];
    let registry = riff_gui::registry();
    for uri in EXPECTED {
        let file = registry
            .asset_files()
            .find(|file| file.uri == uri)
            .unwrap_or_else(|| panic!("the registry ships {uri}"));
        assert_eq!(file.kind, AssetKind::File, "{uri} is a plain file");
        let source = file
            .source
            .unwrap_or_else(|| panic!("{uri} carries a file source"));
        assert!(
            Path::new(source).is_file(),
            "{uri} must point at a real file (source: {source})"
        );
    }
}

/// The vendored attribution notice names the engine, its version, the pinned
/// commit and both copyright holders (original C/C++ and the Rust port).
#[test]
fn the_chromaprint_notice_names_the_engine() {
    let notice = include_str!("../assets/licenses/chromaprint-next/NOTICE.txt");
    for needle in [
        "chromaprint-next 0.1.0",
        "MIT AND LGPL-2.1-or-later",
        "8a952942731aad8751aff27356ad0924e8565162",
        "Lukas Lalinsky",
        "Attila Györffy",
    ] {
        assert!(notice.contains(needle), "NOTICE.txt must carry {needle:?}");
    }
}

/// The vendored license texts keep their upstream markers: a truncated or
/// edited copy would fail here.
#[test]
fn the_vendored_license_texts_carry_the_upstream_markers() {
    let mit = include_str!("../assets/licenses/chromaprint-next/LICENSE-MIT");
    for needle in [
        "Copyright (c) 2010-2016 Lukas Lalinsky",
        "Copyright (c) 2026 Attila Györffy",
    ] {
        assert!(mit.contains(needle), "LICENSE-MIT must carry {needle:?}");
    }
    let lgpl = include_str!("../assets/licenses/chromaprint-next/LICENSE-LGPL-2.1");
    for needle in [
        "GNU LESSER GENERAL PUBLIC LICENSE",
        "Version 2.1, February 1999",
    ] {
        assert!(
            lgpl.contains(needle),
            "LICENSE-LGPL-2.1 must carry {needle:?}"
        );
    }
}

#[test]
fn nsh_json_agrees_with_the_bootstrap() {
    let json: JsonValue = include_str!("../nsh.json")
        .parse()
        .expect("nsh.json parses");
    assert_eq!(json["name"].as_str(), Some(riff_gui::APP_NAME));
    assert_eq!(json["id"].as_str(), Some(riff_gui::APP_ID));
    assert_eq!(json["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(json["root"].as_str(), Some("App"));
    assert_eq!(json["rust"].as_str(), Some("."));
    assert!(json["build"].as_u64().is_some_and(|build| build > 0));

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let icon = json["icon"].as_str().expect("nsh.json declares an icon");
    assert!(
        dir.join(icon).is_file(),
        "the declared icon must exist: {icon}"
    );
    if let Some(theme) = json["theme"].as_str() {
        // `theme.json` lives in the theme crate (a leaf of the frontend), so
        // the declared path is relative to the app crate's manifest dir and
        // points across into the sibling crate.
        assert!(
            dir.join(theme).is_file(),
            "the declared theme must exist: {theme}"
        );
    }
}

#[test]
fn the_manifest_keeps_the_nsh_frontend_out_of_egui() {
    // The seven `riff-*` edges this frontend may ever name: `riff-backend` for
    // the runtime the bridge drives, `riff-gui-model` for the view vocabulary
    // and the translation helpers, `riff-gui-theme` for the ported design
    // system, `riff-gui-bridge` for the signal bundle, the pump and the menus,
    // `riff-gui-shell` for the window chrome and the traversal,
    // `riff-gui-screens` for the View surfaces, and `riff-cli` for the
    // one-shot console front end the `riff` binary dispatches to.
    const ALLOWED_RIFF_DEPS: [&str; 7] = [
        "riff-backend",
        "riff-gui-model",
        "riff-gui-theme",
        "riff-gui-bridge",
        "riff-gui-shell",
        "riff-gui-screens",
        "riff-cli",
    ];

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
        let egui = token == "egui" || token.starts_with("egui_") || token.starts_with("egui-");
        let riff = token.starts_with("riff-") && !ALLOWED_RIFF_DEPS.contains(&token);
        if egui || riff {
            offenders.push(format!("line {}: {line}", num + 1));
        }
    }
    assert!(
        offenders.is_empty(),
        "the nsh frontend names no egui crate, no riff-* crate but riff-backend, \
         riff-gui-model, riff-gui-theme, riff-gui-bridge, riff-gui-shell, \
         riff-gui-screens and riff-cli, and no profile table:\n{}",
        offenders.join("\n")
    );
}

/// The console front end's two external dependencies (`clap`, `serde_json`)
/// belong to `riff-cli`'s manifest alone.
///
/// The console front end is a library crate of its own, so no GUI crate's
/// manifest declares `clap` or `serde_json` and no GUI source reaches for
/// them. The sweep covers the app crate and every frontend sibling, so the
/// console's dependencies cannot leak back into the GUI crates.
#[test]
fn the_cli_dependencies_are_the_cli_crates_own() {
    const CLI_ONLY_DEPS: [&str; 2] = ["clap", "serde_json"];
    const GUI_CRATES: [&str; 7] = [
        "riff-gui",
        "riff-gui-model",
        "riff-gui-bridge",
        "riff-gui-shell",
        "riff-gui-screens",
        "riff-gui-components",
        "riff-gui-theme",
    ];

    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut offenders = Vec::new();
    for crate_name in GUI_CRATES {
        let dir = crates_dir.join(crate_name);
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))
            .expect("the GUI crate manifest is readable");
        for dep in CLI_ONLY_DEPS {
            if manifest.lines().any(|line| {
                let line = line.trim();
                !line.starts_with('#') && line.split(['.', '=', ' ', '\t']).next() == Some(dep)
            }) {
                offenders.push(format!("{crate_name}/Cargo.toml declares {dep}"));
            }
        }
        for path in source_files(&dir.join("src")) {
            let source = std::fs::read_to_string(&path).expect("the source file is readable");
            for dep in CLI_ONLY_DEPS {
                if source.contains(&format!("use {dep}")) || source.contains(&format!("{dep}::")) {
                    offenders.push(format!("{} names {dep}", path.display()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the CLI's external dependencies belong to `riff-cli`, not a GUI crate:\n{}",
        offenders.join("\n")
    );
}

/// Every `.rs` file under `dir`, recursively.
fn source_files(dir: &Path) -> Vec<std::path::PathBuf> {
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

#[test]
fn the_root_carries_the_theme_file() {
    let root = Root::of::<riff_gui::App>().tokens(riff_gui_theme::theme_tokens());
    assert!(
        root.tokens_ref().is_some(),
        "the root must carry the theme file's tokens"
    );
}

#[test]
fn the_store_path_is_not_anchored_to_the_build_tree_in_release() {
    // A development build keeps its store under the workspace's `.tmp` on
    // purpose (see `dev_env`), so this invariant is about the release build's
    // path: the platform's data-local directory, never the build tree.
    if cfg!(debug_assertions) || std::env::var_os("RIFF_N3_STORE").is_some() {
        return;
    }
    let path = riff_gui::store_path().expect("the platform exposes a data-local directory");
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("riff.sqlite3")
    );
    assert!(
        !path.starts_with(env!("CARGO_MANIFEST_DIR")),
        "a packaged binary must not resolve its store under the build tree: {}",
        path.display()
    );
}

#[test]
fn a_development_build_keeps_its_data_under_the_workspace_tmp() {
    if std::env::var_os("RIFF_N3_STORE").is_some() {
        return;
    }
    let Some(root) = riff_gui::dev_env::dev_workspace_root() else {
        return;
    };
    let store = riff_gui::store_path().expect("a development build resolves its store");
    let production = riff_backend::composition::default_store_path()
        .expect("the platform exposes a data-local directory");
    if riff_gui::dev_env::env_file_value(riff_gui::dev_env::DATA_DIR_KEY).is_none() {
        assert_eq!(store, root.join(".tmp").join("riff.sqlite3"));
    }
    assert_ne!(
        store, production,
        "a development build must not open the production store"
    );
    assert!(
        store.starts_with(&root),
        "a development build keeps its store inside the workspace: {}",
        store.display()
    );
}
