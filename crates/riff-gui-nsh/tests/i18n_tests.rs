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

use riff_backend::domain::messages::{
    CommonKey, ComponentsKey, Key, ModelKey, SettingsKey, ShellKey,
};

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
fn english_model_components_shell_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected: [(Key, &str); 23] = [
        (ModelKey::TabLibrary.into(), "Library"),
        (ModelKey::TabSmartLists.into(), "Smart Lists"),
        (ModelKey::TagAlbumArtist.into(), "Album artist"),
        (ModelKey::TagDifferent.into(), "(different)"),
        (ModelKey::SmartListRecentlyAdded.into(), "Recently Added"),
        (ModelKey::FieldAlbumArtist.into(), "Album Artist"),
        (ModelKey::MetadataUnknownArtist.into(), "Unknown Artist"),
        (
            ComponentsKey::SortTrackNumberAsc.into(),
            "Track No. \u{2191}",
        ),
        (ComponentsKey::SortTitleAsc.into(), "Title A\u{2013}Z"),
        (
            ComponentsKey::SortAriaNow.into(),
            "Sort tracks, now %{label}",
        ),
        (ComponentsKey::TrackFavorited.into(), "Favorited"),
        (ComponentsKey::TrackMissingMarker.into(), "(missing)"),
        (ShellKey::ShortcutsTitle.into(), "Keyboard shortcuts"),
        (
            ShellKey::ShortcutsMacNote.into(),
            "On macOS, Ctrl is Command (\u{2318}).",
        ),
        (ShellKey::InspectorProperties.into(), "PROPERTIES"),
        (ShellKey::InspectorKindTrack.into(), "TRACK"),
        (ShellKey::InspectorNoValue.into(), "(none)"),
        (ShellKey::InspectorFlagsNone.into(), "None"),
        (ShellKey::InspectorSelectTrack.into(), "Select track"),
        (ShellKey::ToastsSeverityWarning.into(), "Warning"),
        (ShellKey::SidebarLibraryAllTracks.into(), "All Tracks"),
        (ShellKey::PlayerNothingPlaying.into(), "Nothing playing"),
        (
            ShellKey::TitleBarSearchPlaceholder.into(),
            "Search your library\u{2026}",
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
    let conflict = translations.translate(
        "en",
        ModelKey::NameBuiltinConflict.as_str(),
        &[("name", "Most Played".to_owned())],
    );
    assert_eq!(
        conflict,
        "a Built-in Smart Playlist is already named \"Most Played\""
    );
}

#[test]
fn polish_translations_render_the_new_surfaces() {
    let translations = riff_i18n::translations();
    let expected = [
        (ModelKey::TabLibrary.as_str(), "Biblioteka"),
        (ModelKey::TabSmartLists.as_str(), "Inteligentne listy"),
        (ModelKey::TagAlbumArtist.as_str(), "Wykonawca albumu"),
        (ModelKey::SmartListRecentlyAdded.as_str(), "Ostatnio dodane"),
        (
            ModelKey::NameBuiltinConflict.as_str(),
            "Wbudowana playlista inteligentna ma już nazwę „%{name}”",
        ),
        (
            ComponentsKey::SortTrackNumberAsc.as_str(),
            "Nr utworu \u{2191}",
        ),
        (ComponentsKey::SortTitleAsc.as_str(), "Tytuł A–Z"),
        (ComponentsKey::TrackFavorited.as_str(), "W ulubionych"),
        (ShellKey::ShortcutsTitle.as_str(), "Skróty klawiszowe"),
        (ShellKey::InspectorProperties.as_str(), "WŁAŚCIWOŚCI"),
        (ShellKey::InspectorKindTrack.as_str(), "UTWÓR"),
        (ShellKey::InspectorNoValue.as_str(), "(brak)"),
        (ShellKey::InspectorSelectTrack.as_str(), "Wybierz utwór"),
        (
            ShellKey::PlayerNothingPlaying.as_str(),
            "Nic nie jest odtwarzane",
        ),
        (
            ShellKey::SidebarLibraryAllTracks.as_str(),
            "Wszystkie utwory",
        ),
    ];
    for (key, text) in expected {
        assert_eq!(
            translations.lookup("pl", key).as_deref(),
            Some(text),
            "Polish text for `{key}`"
        );
    }

    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorFlagsCount.as_str(), 1, &[]),
        "1 flaga"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorFlagsCount.as_str(), 2, &[]),
        "2 flagi"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorFlagsCount.as_str(), 5, &[]),
        "5 flag"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorLastPlayedMinutes.as_str(), 1, &[]),
        "1 minutę temu"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorLastPlayedMinutes.as_str(), 5, &[]),
        "5 minut temu"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", ShellKey::InspectorAndMore.as_str(), 2, &[]),
        "i jeszcze 2 więcej"
    );
    assert_eq!(
        translations.translate(
            "pl",
            ShellKey::InspectorMixedAcross.as_str(),
            &[(
                "tracks",
                riff_i18n::plural_in("pl", CommonKey::TrackCount.as_str(), 7, &[]),
            )],
        ),
        "Różne wśród 7 utworów"
    );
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
