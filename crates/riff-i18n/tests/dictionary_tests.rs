//! The compiled dictionary table versus the committed `locales/` tree: a
//! locale file added without a table entry (or a table entry without its
//! keys) fails here, so locale discovery can never silently skip a file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[test]
fn every_committed_locale_file_is_compiled_in() {
    let locales_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
    let mut committed_locales = BTreeSet::new();
    let mut committed_files = 0_usize;
    let mut problems = Vec::new();

    let locale_dirs = fs::read_dir(&locales_root).unwrap_or_else(|error| {
        panic!(
            "the committed locale directory {} must be readable: {error}",
            locales_root.display()
        )
    });
    for entry in locale_dirs {
        let entry = entry.expect("locale directory entry");
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let locale = entry.file_name().to_string_lossy().into_owned();
        committed_locales.insert(locale.clone());

        let Some(compiled_keys) = riff_i18n::locale_keys(&locale) else {
            problems.push(format!(
                "committed locale `{locale}` is not in the compiled table"
            ));
            continue;
        };

        let files = fs::read_dir(&dir)
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", dir.display()));
        for file in files {
            let content = file.expect("locale file entry");
            let path = content.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            committed_files += 1;
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
            let parsed: BTreeMap<String, String> = serde_json::from_str(&raw)
                .unwrap_or_else(|error| panic!("{} must be flat JSON: {error}", path.display()));
            for key in parsed.keys() {
                if !compiled_keys.contains(key) {
                    problems.push(format!(
                        "{} carries `{key}`, which the compiled table does not include",
                        path.display()
                    ));
                }
            }
        }
    }

    assert!(
        committed_files > 0,
        "the locale walk read no committed JSON files; the check would pass vacuously"
    );
    assert!(
        problems.is_empty(),
        "committed locale files and the compiled table disagree:\n{}",
        problems.join("\n")
    );

    let compiled_locales: BTreeSet<String> = riff_i18n::locales().into_iter().collect();
    assert_eq!(
        compiled_locales, committed_locales,
        "the compiled locale list must equal the committed locale directories"
    );
}
