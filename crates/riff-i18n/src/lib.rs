//! Compiled translation dictionaries and locale plumbing.
//!
//! The flat dictionaries under `locales/<locale>/<namespace>.json` are
//! compiled into the binary with `include_str!` and parsed once into
//! [`nsh_core::i18n::Translations`]. There is no runtime file read: adding a
//! locale or namespace is a file plus one entry in [`DICTIONARY_FILES`].
//!
//! This crate depends on no other `riff-*` crate; only the frontend
//! (`riff-gui-nsh`) may import it. The typed key enum lives below it in
//! `riff-persistence` (`messages`), so backend crates can name a key without
//! touching the dictionaries.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use nsh_core::i18n::Translations;

/// Every compiled dictionary file as `(locale, namespace, json)`.
///
/// Keep this table and the committed `locales/` tree in lockstep: the
/// dictionary tests fail if a committed file is missing from here (or a
/// compiled locale's keys do not match the code's key set).
const DICTIONARY_FILES: &[(&str, &str, &str)] = &[
    ("en", "common", include_str!("../locales/en/common.json")),
    (
        "en",
        "settings",
        include_str!("../locales/en/settings.json"),
    ),
];

/// Parse every compiled dictionary file and merge by locale.
fn load_dictionaries() -> HashMap<String, HashMap<String, String>> {
    let mut dictionaries: HashMap<String, HashMap<String, String>> = HashMap::new();
    for &(locale, namespace, json) in DICTIONARY_FILES {
        let texts: HashMap<String, String> = serde_json::from_str(json).unwrap_or_else(|error| {
            panic!(
                "committed dictionary {locale}/{namespace}.json must be a flat JSON object: {error}"
            )
        });
        dictionaries
            .entry(locale.to_owned())
            .or_default()
            .extend(texts);
    }
    dictionaries
}

/// The parsed dictionaries, built once for the process.
static DICTIONARIES: LazyLock<HashMap<String, HashMap<String, String>>> =
    LazyLock::new(load_dictionaries);

/// The app's translations, built from the compiled dictionaries.
///
/// Cheap to clone (`nsh_core::i18n::Translations` is an `Arc` inside).
static TRANSLATIONS: LazyLock<Translations> =
    LazyLock::new(|| Translations::from_map(DICTIONARIES.clone()));

/// The app's compiled translations.
#[must_use]
pub fn translations() -> Translations {
    TRANSLATIONS.clone()
}

/// The locales the compiled dictionary table carries, sorted.
#[must_use]
pub fn locales() -> Vec<String> {
    let mut locales: Vec<String> = DICTIONARIES.keys().cloned().collect();
    locales.sort();
    locales
}

/// Every key in one locale's compiled dictionaries, without the fallback
/// chain [`nsh_core::i18n::Translations::lookup`] applies.
///
/// `None` when no dictionary carries `locale`. Tests use this to compare a
/// locale's key set exactly against the code's typed keys.
#[must_use]
pub fn locale_keys(locale: &str) -> Option<BTreeSet<String>> {
    DICTIONARIES
        .get(locale)
        .map(|texts| texts.keys().cloned().collect())
}
