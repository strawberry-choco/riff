//! Compiled translation dictionaries and locale plumbing.
//!
//! The flat dictionaries under `locales/<locale>/<namespace>.json` are
//! compiled into the binary with `include_str!` and parsed once into
//! [`nsh_core::i18n::Translations`]. There is no runtime file read: adding a
//! locale or namespace is a file plus one entry in [`DICTIONARY_FILES`].
//!
//! This crate depends on no other `riff-*` crate; only the frontend
//! (`riff-gui`) may import it. The typed key enum lives below it in
//! `riff-persistence` (`messages`), so backend crates can name a key without
//! touching the dictionaries.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Display;
use std::sync::LazyLock;

use icu_locale_core::Locale as IcuLocale;
use icu_plurals::{PluralCategory, PluralRules, PluralRulesOptions};
use nsh_core::i18n::Translations;

/// Every compiled dictionary file as `(locale, namespace, json)`.
///
/// Keep this table and the committed `locales/` tree in lockstep: the
/// dictionary tests fail if a committed file is missing from here (or a
/// compiled locale's keys do not match the code's key set).
const DICTIONARY_FILES: &[(&str, &str, &str)] = &[
    ("en", "common", include_str!("../locales/en/common.json")),
    ("en", "model", include_str!("../locales/en/model.json")),
    (
        "en",
        "components",
        include_str!("../locales/en/components.json"),
    ),
    ("en", "shell", include_str!("../locales/en/shell.json")),
    (
        "en",
        "settings",
        include_str!("../locales/en/settings.json"),
    ),
    (
        "en",
        "fidelity",
        include_str!("../locales/en/fidelity.json"),
    ),
    ("en", "menus", include_str!("../locales/en/menus.json")),
    ("en", "library", include_str!("../locales/en/library.json")),
    ("en", "smart", include_str!("../locales/en/smart.json")),
    ("pl", "common", include_str!("../locales/pl/common.json")),
    ("pl", "model", include_str!("../locales/pl/model.json")),
    (
        "pl",
        "components",
        include_str!("../locales/pl/components.json"),
    ),
    ("pl", "shell", include_str!("../locales/pl/shell.json")),
    (
        "pl",
        "settings",
        include_str!("../locales/pl/settings.json"),
    ),
    (
        "pl",
        "fidelity",
        include_str!("../locales/pl/fidelity.json"),
    ),
    ("pl", "menus", include_str!("../locales/pl/menus.json")),
    ("pl", "library", include_str!("../locales/pl/library.json")),
    ("pl", "smart", include_str!("../locales/pl/smart.json")),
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

/// The key each locale's own dictionary carries its language's name under.
///
/// The Language picker renders a language under its own name, so a Polish
/// dictionary reads "Polski" while the rest of the app is English.
pub const LANGUAGE_NAME_KEY: &str = "common.language.name";

/// One compiled language as the Language picker lists it: the tag the store
/// holds and the language's name in its own dictionary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    pub tag: String,
    pub name: String,
}

/// Every compiled language, sorted by tag, each under its own name.
#[must_use]
pub fn languages() -> Vec<Language> {
    locales()
        .into_iter()
        .map(|tag| {
            let name = DICTIONARIES
                .get(&tag)
                .and_then(|texts| texts.get(LANGUAGE_NAME_KEY))
                .cloned()
                .unwrap_or_else(|| tag.clone());
            Language { tag, name }
        })
        .collect()
}

/// The locale `tag` selects, or `None` for following the system.
///
/// A tag that parses and has a dictionary (itself or a base tag for a
/// regional variant) selects that locale; anything else selects following
/// the system.
#[must_use]
pub fn language_locale(tag: &str) -> Option<nsh_core::platform::Locale> {
    if !dictionary_has(tag) {
        return None;
    }
    nsh_core::platform::Locale::parse(tag)
}

/// Apply `tag` to the running engine: the selected locale, or following the
/// system when the tag is absent, unknown or unparseable.
///
/// **Engine thread only**, like nsh's own locale call.
pub fn apply_language(tag: &str) {
    nsh_core::i18n::set_locale(language_locale(tag));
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

/// The plural-category suffixes a plural-family dictionary key expands to.
const PLURAL_SUFFIXES: [&str; 6] = [".zero", ".one", ".two", ".few", ".many", ".other"];

/// Render a plural family in the app's active locale.
///
/// `key` names a plural family: its dictionary text lives in the six keys
/// `key.zero`, `key.one`, `key.two`, `key.few`, `key.many` and `key.other`.
/// The ICU cardinal category for `count` in the app's active language picks
/// the suffix, and `%{count}` is supplied automatically in addition to
/// `args`. When the chosen category key is missing, `key.other` is used.
///
/// The active language is resolved exactly as [`nsh_core::t!`] resolves it:
/// the first of the user's preferred languages the compiled dictionary has,
/// itself or a shorter tag; else the requested [`nsh_core::element::locale`].
/// The ICU rules follow that same language when the dictionary has one; a
/// language with no translation uses English plural rules, because its text
/// will render from the English fallback.
///
/// **Engine thread only.** This reads nsh's element globals, so the backend
/// never calls it and stays locale-free.
#[must_use]
pub fn plural(key: &str, count: u64, args: &[(&'static str, String)]) -> String {
    let active = active_locale().to_string();
    let category = plural_category(&active, count);
    let translations = translations();
    render_plural(
        category,
        key,
        count,
        args,
        |dictionary_key| translations.lookup(&active, dictionary_key).is_some(),
        |dictionary_key, all_args| {
            let args: Vec<(&str, &dyn Display)> = all_args
                .iter()
                .map(|(name, value)| (*name, value as &dyn Display))
                .collect();
            nsh_core::i18n::translate(dictionary_key, None, &args)
        },
    )
}

/// [`plural`] in an explicit locale from the compiled dictionaries.
///
/// Unlike [`plural`], this never reads the engine's ambient-locale signal, so
/// unit tests without a reactive runtime can assert a locale's plural forms.
/// Production call sites use [`plural`].
#[must_use]
pub fn plural_in(locale: &str, key: &str, count: u64, args: &[(&'static str, String)]) -> String {
    let category = plural_category(locale, count);
    let translations = translations();
    render_plural(
        category,
        key,
        count,
        args,
        |dictionary_key| translations.lookup(locale, dictionary_key).is_some(),
        |dictionary_key, all_args| translations.translate(locale, dictionary_key, all_args),
    )
}

/// The language the app's text shows in, as an ICU locale.
///
/// Mirrors nsh's `shown`: the first preferred language the dictionary has
/// (itself or a shorter tag), else English for plural rules because a
/// language with no translation renders its text from the English fallback.
fn active_locale() -> IcuLocale {
    nsh_core::element::locale_settings()
        .languages
        .iter()
        .find(|language| dictionary_has(language.as_str()))
        .and_then(|language| IcuLocale::try_from_str(language.as_str()).ok())
        .unwrap_or_else(english_locale)
}

/// Whether the compiled dictionary has `tag`, itself or a shorter tag of it.
fn dictionary_has(tag: &str) -> bool {
    let mut candidate = Some(tag);
    while let Some(prefix) = candidate {
        if DICTIONARIES.contains_key(prefix) {
            return true;
        }
        candidate = prefix.rfind('-').map(|index| &prefix[..index]);
    }
    false
}

fn english_locale() -> IcuLocale {
    IcuLocale::try_from_str("en").expect("`en` is a valid ICU locale")
}

thread_local! {
    /// Plural rules by locale tag, built once per thread: the helper runs on
    /// the engine thread only, so a thread-local cache needs no lock.
    static RULES: RefCell<HashMap<String, PluralRules>> = RefCell::new(HashMap::new());
}

/// The ICU cardinal category `count` has in `locale`.
fn plural_category(locale: &str, count: u64) -> PluralCategory {
    RULES.with(|rules| {
        let mut rules = rules.borrow_mut();
        rules
            .entry(locale.to_owned())
            .or_insert_with(|| build_rules(locale))
            .category_for(count)
    })
}

fn build_rules(locale: &str) -> PluralRules {
    let locale = IcuLocale::try_from_str(locale).unwrap_or_else(|_| english_locale());
    PluralRules::try_new(locale.into(), PluralRulesOptions::default()).unwrap_or_else(|_| {
        PluralRules::try_new(english_locale().into(), PluralRulesOptions::default())
            .expect("English plural rules are compiled into icu_plurals")
    })
}

fn category_suffix(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => ".zero",
        PluralCategory::One => ".one",
        PluralCategory::Two => ".two",
        PluralCategory::Few => ".few",
        PluralCategory::Many => ".many",
        PluralCategory::Other => ".other",
    }
}

fn render_plural(
    category: PluralCategory,
    key: &str,
    count: u64,
    args: &[(&'static str, String)],
    has_key: impl Fn(&str) -> bool,
    translate: impl Fn(&str, &[(&'static str, String)]) -> String,
) -> String {
    let mut dictionary_key = String::with_capacity(key.len() + PLURAL_SUFFIXES[0].len());
    dictionary_key.push_str(key);
    dictionary_key.push_str(category_suffix(category));
    if !has_key(&dictionary_key) {
        dictionary_key.truncate(key.len());
        dictionary_key.push_str(".other");
    }
    let mut all_args: Vec<(&'static str, String)> = Vec::with_capacity(args.len() + 1);
    all_args.push(("count", count.to_string()));
    all_args.extend(args.iter().map(|(name, value)| (*name, value.clone())));
    translate(&dictionary_key, &all_args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_plural_categories_pick_the_expected_track_forms() {
        let cases = [
            (0, "0 tracks"),
            (1, "1 track"),
            (2, "2 tracks"),
            (5, "5 tracks"),
            (11, "11 tracks"),
        ];
        for (count, expected) in cases {
            assert_eq!(
                plural_in("en", "common.count.track", count, &[]),
                expected,
                "English count {count}"
            );
        }
    }

    #[test]
    fn polish_plural_categories_pick_one_few_and_many_forms() {
        let cases = [
            (0, "0 utworów"),
            (1, "1 utwór"),
            (2, "2 utwory"),
            (5, "5 utworów"),
            (11, "11 utworów"),
            (22, "22 utwory"),
            (25, "25 utworów"),
        ];
        for (count, expected) in cases {
            assert_eq!(
                plural_in("pl", "common.count.track", count, &[]),
                expected,
                "Polish count {count}"
            );
        }
    }

    #[test]
    fn a_regional_dictionary_tag_still_reads_the_base_category_keys() {
        assert_eq!(
            plural_in("pl-PL", "common.count.track", 1, &[]),
            "1 utwór",
            "pl-PL falls back to the pl dictionary's one form"
        );
        assert_eq!(plural_in("en-GB", "common.count.track", 2, &[]), "2 tracks");
    }

    #[test]
    fn plural_substitutes_the_count_and_caller_arguments() {
        assert_eq!(
            plural_in(
                "en",
                "common.scan.complete_body",
                12,
                &[("path", "music".to_owned())],
            ),
            "12 tracks in music"
        );
        assert_eq!(
            plural_in(
                "pl",
                "common.scan.complete_body",
                1,
                &[("path", "muzyka".to_owned())],
            ),
            "1 utwór w muzyka"
        );
        assert_eq!(
            plural_in(
                "pl",
                "common.scan.complete_body",
                5,
                &[("path", "muzyka".to_owned())],
            ),
            "5 utworów w muzyka"
        );
    }

    #[test]
    fn a_missing_plural_category_falls_back_to_other() {
        assert_eq!(
            plural_in("en", "common.count.not_a_family", 1, &[]),
            "en.common.count.not_a_family.other"
        );
    }

    #[test]
    fn unknown_keys_render_as_the_locale_and_key_fallback() {
        assert_eq!(
            translations().translate("pl", "no.such.key", &[]),
            "pl.no.such.key"
        );
    }

    #[test]
    fn every_compiled_locale_is_a_picker_row_under_its_own_name() {
        let languages = languages();
        assert_eq!(
            languages.iter().map(|l| l.tag.as_str()).collect::<Vec<_>>(),
            locales().iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(
            languages
                .iter()
                .map(|l| (l.tag.as_str(), l.name.as_str()))
                .collect::<Vec<_>>(),
            vec![("en", "English"), ("pl", "Polski")]
        );
    }

    #[test]
    fn a_shipped_tag_selects_its_locale_and_anything_else_follows_the_system() {
        assert_eq!(
            language_locale("pl"),
            nsh_core::platform::Locale::parse("pl")
        );
        assert_eq!(
            language_locale("pl-PL"),
            nsh_core::platform::Locale::parse("pl-PL")
        );
        assert_eq!(language_locale(""), None);
        assert_eq!(language_locale("de"), None);
        assert_eq!(language_locale("not a tag"), None);
    }
}
