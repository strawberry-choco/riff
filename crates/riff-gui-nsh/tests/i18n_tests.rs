//! The dictionary guard: every locale in the compiled table has exactly the
//! keys the typed `Key` enum knows — no missing key, no stray key — and the
//! compiled English translations actually resolve every key.
//!
//! Mirrors the repo's sweep tests: read the committed subject and fail loudly
//! when the sweep itself read nothing, so a broken walk can never pass.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests assert by unwrap/expect/panic"
)]

use std::collections::BTreeSet;

use riff_backend::domain::messages::{Key, SettingsKey};

/// Every dictionary key the code knows: plain keys as themselves, plural
/// families expanded to their six category entries, in enum order.
fn all_dictionary_keys() -> Vec<String> {
    Key::all()
        .flat_map(Key::dictionary_keys)
        .collect::<Vec<String>>()
}

/// Every typed key variant, in `Key::all()` order.
fn all_keys() -> Vec<Key> {
    Key::all().collect()
}

#[test]
fn every_locale_has_exactly_the_known_keys() {
    let locales = riff_i18n::locales();
    assert!(
        !locales.is_empty(),
        "locale discovery read no locales; the compiled dictionary table is empty"
    );
    assert!(
        locales.iter().any(|locale| locale == "en"),
        "locale discovery must include `en`, got {locales:?}"
    );

    let keys = all_keys();
    assert!(
        !keys.is_empty(),
        "`Key::all()` yielded no keys; the dictionary sweep would pass vacuously"
    );
    assert!(
        keys.iter().any(|key| key.is_plural()),
        "`Key::all()` carries no plural family; the expansion would pass vacuously"
    );

    let mut expected = BTreeSet::new();
    for key in &keys {
        for dictionary_key in key.dictionary_keys() {
            assert!(
                expected.insert(dictionary_key.clone()),
                "duplicate dictionary key `{dictionary_key}` across `Key::all()`"
            );
        }
    }

    for locale in &locales {
        let actual = riff_i18n::locale_keys(locale).unwrap_or_else(|| {
            panic!("locale `{locale}` is listed by `locales()` but no dictionary was read")
        });
        assert!(
            !actual.is_empty(),
            "locale `{locale}` read no keys; the key-set check would pass vacuously"
        );

        let missing: Vec<&String> = expected.difference(&actual).collect();
        assert!(
            missing.is_empty(),
            "locale `{locale}` is missing keys the code knows: {missing:?}"
        );

        let stray: Vec<&String> = actual.difference(&expected).collect();
        assert!(
            stray.is_empty(),
            "locale `{locale}` carries keys the code does not know: {stray:?}"
        );
    }
}

#[test]
fn compiled_translations_contain_every_key_in_every_locale() {
    let translations = riff_i18n::translations();
    let keys = all_dictionary_keys();
    assert!(!keys.is_empty(), "`Key::all()` yielded no keys");

    let locales = translations.locales();
    assert!(
        locales.iter().any(|locale| locale == "en"),
        "the compiled translations must include `en`, got {locales:?}"
    );

    let mut holes = Vec::new();
    for locale in locales {
        for key in &keys {
            if translations.lookup(locale, key).is_none() {
                holes.push(format!("{locale}: {key}"));
            }
        }
    }
    assert!(
        holes.is_empty(),
        "compiled translations are missing keys: {holes:?}"
    );
}

#[test]
fn english_plural_text_keeps_the_existing_wording() {
    let cases = [
        ("common.count.track", 1, "1 track"),
        ("common.count.track", 5, "5 tracks"),
        ("common.scan.complete_body", 1, "1 track in music"),
        ("common.scan.complete_body", 12, "12 tracks in music"),
    ];
    for (key, count, expected) in cases {
        let args = [("path", "music".to_owned())];
        assert_eq!(riff_i18n::plural_in("en", key, count, &args), expected);
    }
}

#[test]
fn english_about_screen_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected = [
        (SettingsKey::AboutThisBuild, "This build"),
        (SettingsKey::AboutVersion, "Version"),
        (SettingsKey::AboutLicense, "License"),
        (SettingsKey::AboutLicenseName, "Apache-2.0"),
        (SettingsKey::AboutOpenLicense, "Open the Apache-2.0 license"),
        (SettingsKey::AboutBundled, "Bundled"),
        (SettingsKey::AboutBundledValue, "Inter, Lucide icons, nsh"),
        (SettingsKey::AboutHelp, "Help"),
        (SettingsKey::AboutKeyboardShortcuts, "Keyboard shortcuts"),
        (
            SettingsKey::AboutShortcutsHint,
            "The same reference opens with F1 or ? from anywhere in riff.",
        ),
        (SettingsKey::AboutPrivacy, "Privacy"),
        (
            SettingsKey::AboutOffline,
            "riff works offline. Nothing about your listening leaves this computer.",
        ),
        (
            SettingsKey::AboutLocalFirst,
            "A local-first music player: your library, playlists and settings stay on this machine.",
        ),
    ];
    for (key, text) in expected {
        assert_eq!(
            translations.lookup("en", key.as_str()).as_deref(),
            Some(text),
            "English text for `{}` changed",
            key.as_str()
        );
    }
}
