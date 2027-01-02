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
    CommonKey, ComponentsKey, FidelityKey, Key, LibraryKey, MenusKey, ModelKey, SettingsKey,
    ShellKey, SmartKey,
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

/// The wave's new surfaces keep the exact English text their literals had:
/// menus, tray, platform toasts, and the Fidelity pane's rows.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's English text pins every key in one place"
)]
fn english_menus_and_fidelity_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected: [(Key, &str); 26] = [
        (MenusKey::ItemPlay.into(), "Play"),
        (MenusKey::ItemPlayNext.into(), "Play Next"),
        (MenusKey::ItemAddToQueue.into(), "Add to Queue"),
        (MenusKey::ItemShuffle.into(), "Shuffle"),
        (MenusKey::ItemAddToPlaylist.into(), "Add to Playlist"),
        (MenusKey::ItemAddToFavorites.into(), "Add to Favorites"),
        (
            MenusKey::ItemRemoveFromFavorites.into(),
            "Remove from Favorites",
        ),
        (MenusKey::ItemEditTags.into(), "Edit Tags"),
        (MenusKey::ItemMeasureReplayGain.into(), "Measure ReplayGain"),
        (MenusKey::ItemAnalyzeFidelity.into(), "Analyze Fidelity"),
        (MenusKey::ItemInspectFidelity.into(), "Inspect Fidelity"),
        (MenusKey::ItemMoveUp.into(), "Move Up"),
        (MenusKey::ItemMoveDown.into(), "Move Down"),
        (
            MenusKey::ItemRemoveFromPlaylist.into(),
            "Remove from Playlist",
        ),
        (MenusKey::ItemPlayNow.into(), "Play now"),
        (MenusKey::ItemPlayNextQueue.into(), "Play next"),
        (MenusKey::ItemRemoveFromQueue.into(), "Remove from queue"),
        (MenusKey::ItemNoPlaylistsYet.into(), "No playlists yet"),
        (MenusKey::TrayShow.into(), "Show riff"),
        (MenusKey::TrayPlayPause.into(), "Play/Pause"),
        (MenusKey::TrayNext.into(), "Next"),
        (MenusKey::TrayPrevious.into(), "Previous"),
        (MenusKey::TrayQuit.into(), "Quit"),
        (MenusKey::ToastFolderAddedTitle.into(), "Folder added"),
        (
            MenusKey::ToastPickerFailedTitle.into(),
            "Folder picker failed",
        ),
        (MenusKey::DialogAddFolders.into(), "Add music folders"),
    ];
    for (key, text) in expected {
        assert_eq!(
            translations.lookup("en", key.as_str()).as_deref(),
            Some(text),
            "English text for `{}` changed",
            key.as_str()
        );
    }

    let path = "/muzyka".to_owned();
    let picker = translations.translate(
        "en",
        MenusKey::ToastPickerFailedBody.as_str(),
        &[("detail", "no display".to_owned())],
    );
    assert_eq!(
        picker,
        "The folder picker could not open (no display). Type the path in Settings \u{2192} Library."
    );
    let favorite = translations.translate(
        "en",
        MenusKey::ToastFavoriteBody.as_str(),
        &[("detail", "sqlite is busy".to_owned())],
    );
    assert_eq!(favorite, "Could not update the favorite: sqlite is busy");
    let scanning = translations.translate(
        "en",
        MenusKey::ToastFolderAddedBody.as_str(),
        &[("path", path)],
    );
    assert_eq!(scanning, "/muzyka \u{b7} scanning");
    let folders = riff_i18n::plural_in("en", MenusKey::StatusFoldersAdded.as_str(), 2, &[]);
    assert_eq!(folders, "Added 2 folders");

    let rows: [(Key, &str); 22] = [
        (FidelityKey::RemovedTitle.into(), "Track removed"),
        (
            FidelityKey::RemovedHint.into(),
            "Track is no longer in the library.",
        ),
        (ShellKey::InspectorFormat.into(), "Format"),
        (ShellKey::InspectorLoudness.into(), "Volume"),
        (FidelityKey::RowTruePeak.into(), "Peak level"),
        (FidelityKey::RowLoudnessRange.into(), "Loudness variation"),
        (FidelityKey::RowPeakToLoudness.into(), "Peak headroom"),
        (FidelityKey::RowClipping.into(), "Clipped samples"),
        (
            ShellKey::InspectorBandwidth.into(),
            "Highest audible frequency",
        ),
        (FidelityKey::RowEffectiveBitDepth.into(), "Actual bit depth"),
        (ShellKey::InspectorIntegrity.into(), "Integrity"),
        (FidelityKey::RowFile.into(), "File size and duration"),
        (
            FidelityKey::DefinitionFormat.into(),
            "Codec, declared bit depth, lossy bitrate, sample rate and channels.",
        ),
        (
            FidelityKey::DefinitionLoudness.into(),
            "Integrated loudness (BS.1770-4 gated) in LUFS.",
        ),
        (
            FidelityKey::DefinitionTruePeak.into(),
            "Maximum true peak across channels in dBTP.",
        ),
        (
            FidelityKey::DefinitionLoudnessRange.into(),
            "Loudness range in LU; not dynamic range or crest factor.",
        ),
        (
            FidelityKey::DefinitionPeakToLoudness.into(),
            "True peak minus integrated loudness, in LU.",
        ),
        (
            FidelityKey::DefinitionClipping.into(),
            "Samples at or above full scale and runs of three or more clipped samples; lossless codecs only.",
        ),
        (
            FidelityKey::DefinitionBandwidth.into(),
            "Highest frequency within 60 dB of the average spectrum peak.",
        ),
        (
            FidelityKey::DefinitionEffectiveBitDepth.into(),
            "Bit depth the decoded samples actually use.",
        ),
        (
            FidelityKey::DefinitionIntegrity.into(),
            "Container checksum result for the decoded audio.",
        ),
        (
            FidelityKey::DefinitionFile.into(),
            "Source file size and decoded audio length.",
        ),
    ];
    for (key, text) in rows {
        assert_eq!(
            translations.lookup("en", key.as_str()).as_deref(),
            Some(text),
            "English text for `{}` changed",
            key.as_str()
        );
    }

    let states: [(Key, &str); 19] = [
        (ShellKey::InspectorNotMeasured.into(), "Not measured"),
        (FidelityKey::ValueNotApplicable.into(), "Not applicable"),
        (
            FidelityKey::FailedNoFacts.into(),
            "Analysis did not return facts",
        ),
        (
            FidelityKey::UnanalyzedNote.into(),
            "No Fidelity Passport has been recorded for this track.",
        ),
        (FidelityKey::FlagsNone.into(), "No flags found"),
        (
            ShellKey::InspectorNoFlagsNote.into(),
            "A clean spectrum is not a certificate of lossless provenance.",
        ),
        (FidelityKey::StateAnalyzing.into(), "Analyzing\u{2026}"),
        (
            FidelityKey::StateAnalyzingNote.into(),
            "Measuring this track's audio for its Fidelity report.",
        ),
        (
            FidelityKey::VisualLoading.into(),
            "Loading spectrogram\u{2026}",
        ),
        (
            FidelityKey::VisualLoadingNote.into(),
            "The measured facts stay readable while the visual parts load.",
        ),
        (
            FidelityKey::VisualUnavailable.into(),
            "Visual parts unavailable",
        ),
        (
            FidelityKey::VisualHistogramCaption.into(),
            "3 s short-term loudness, 100 ms grid; values below -60 LUFS in the first bin",
        ),
        (FidelityKey::ChannelsMono.into(), "mono"),
        (FidelityKey::SummaryWhyFlags.into(), "Why these flags?"),
        (FidelityKey::MeasurementsTitle.into(), "Measurements"),
        (FidelityKey::MeasurementsFile.into(), "File"),
        (FidelityKey::MeasurementsAudio.into(), "Audio"),
        (
            FidelityKey::MeasurementsCalibration.into(),
            "Finding thresholds were calibrated against a small corpus of synthetic reference files, which contains no real-world transcodes.",
        ),
        (
            FidelityKey::VisualLegendAria.into(),
            "Spectrogram level legend from -90 dBFS to 0 dBFS.",
        ),
    ];
    for (key, text) in states {
        assert_eq!(
            translations.lookup("en", key.as_str()).as_deref(),
            Some(text),
            "English text for `{}` changed",
            key.as_str()
        );
    }
    assert_eq!(
        translations
            .lookup("en", FidelityKey::ChannelsStereo.as_str())
            .as_deref(),
        Some("stereo")
    );
    let samples = riff_i18n::plural_in("en", FidelityKey::CountSamples.as_str(), 1, &[]);
    assert_eq!(samples, "1 sample");
    let samples = riff_i18n::plural_in("en", FidelityKey::CountSamples.as_str(), 12, &[]);
    assert_eq!(samples, "12 samples");
    let runs = riff_i18n::plural_in("en", FidelityKey::CountRuns.as_str(), 2, &[]);
    assert_eq!(runs, "2 runs");
    let channels = riff_i18n::plural_in("en", FidelityKey::CountChannels.as_str(), 6, &[]);
    assert_eq!(channels, "6 channels");
    let values = riff_i18n::plural_in("en", FidelityKey::MeasurementsValues.as_str(), 10, &[]);
    assert_eq!(values, "10 values");
    let values = riff_i18n::plural_in("en", FidelityKey::MeasurementsValues.as_str(), 1, &[]);
    assert_eq!(values, "1 value");
    let bitrate = translations.translate(
        "en",
        FidelityKey::ValueKbps.as_str(),
        &[("kbps", "192".to_owned())],
    );
    assert_eq!(bitrate, "192 kbps");
    let bits = translations.translate(
        "en",
        FidelityKey::ValueBitDepth.as_str(),
        &[("bits", "24".to_owned())],
    );
    assert_eq!(bits, "24-bit");
    let lu = translations.translate(
        "en",
        FidelityKey::ValueLu.as_str(),
        &[("value", "6.1".to_owned())],
    );
    assert_eq!(lu, "6.1 LU");
    let diagnostics = [
        (
            FidelityKey::ErrorDifferentTrack,
            "Inspector answered for a different Track",
        ),
        (
            FidelityKey::ErrorEmptySpectrogram,
            "Inspector returned an empty spectrogram",
        ),
        (
            FidelityKey::ErrorGridBeyondBound,
            "Inspector returned a 2048x256 grid beyond the 1024x256 bound",
        ),
        (
            FidelityKey::ErrorValueCount,
            "Inspector returned 15 values for a 4x4 grid",
        ),
        (
            FidelityKey::ErrorHistogramBins,
            "Inspector returned 119 loudness bins, expected 120",
        ),
        (
            FidelityKey::ErrorFrameMemory,
            "Spectrogram frame exceeds its memory bound",
        ),
    ];
    for (key, text) in diagnostics {
        let rendered = match key {
            FidelityKey::ErrorGridBeyondBound => translations.translate(
                "en",
                key.as_str(),
                &[("width", "2048".to_owned()), ("height", "256".to_owned())],
            ),
            FidelityKey::ErrorValueCount => translations.translate(
                "en",
                key.as_str(),
                &[
                    ("count", "15".to_owned()),
                    ("width", "4".to_owned()),
                    ("height", "4".to_owned()),
                ],
            ),
            FidelityKey::ErrorHistogramBins => translations.translate(
                "en",
                key.as_str(),
                &[("count", "119".to_owned()), ("expected", "120".to_owned())],
            ),
            key => translations
                .lookup("en", key.as_str())
                .unwrap_or_default()
                .to_string(),
        };
        assert_eq!(
            rendered,
            text,
            "English text for `{}` changed",
            key.as_str()
        );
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

/// The wave's Polish render: every new namespace resolves real Polish text,
/// and the counted families pick the Polish plural forms.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's Polish text proves every key in one place"
)]
fn polish_translations_render_menus_and_fidelity() {
    let translations = riff_i18n::translations();
    let expected = [
        (MenusKey::ItemPlay.as_str(), "Odtwarzaj"),
        (MenusKey::ItemPlayNext.as_str(), "Odtwórz jako następny"),
        (MenusKey::ItemAddToQueue.as_str(), "Dodaj do kolejki"),
        (MenusKey::ItemShuffle.as_str(), "Odtwarzaj losowo"),
        (MenusKey::ItemAddToPlaylist.as_str(), "Dodaj do playlisty"),
        (MenusKey::ItemAddToFavorites.as_str(), "Dodaj do ulubionych"),
        (
            MenusKey::ItemRemoveFromFavorites.as_str(),
            "Usuń z ulubionych",
        ),
        (MenusKey::ItemEditTags.as_str(), "Edytuj tagi"),
        (
            MenusKey::ItemMeasureReplayGain.as_str(),
            "Zmierz ReplayGain",
        ),
        (MenusKey::ItemAnalyzeFidelity.as_str(), "Analizuj wierność"),
        (MenusKey::ItemInspectFidelity.as_str(), "Sprawdź wierność"),
        (MenusKey::ItemMoveUp.as_str(), "Przenieś wyżej"),
        (MenusKey::ItemMoveDown.as_str(), "Przenieś niżej"),
        (
            MenusKey::ItemRemoveFromPlaylist.as_str(),
            "Usuń z playlisty",
        ),
        (MenusKey::ItemPlayNow.as_str(), "Odtwórz teraz"),
        (MenusKey::ItemRemoveFromQueue.as_str(), "Usuń z kolejki"),
        (
            MenusKey::ItemNoPlaylistsYet.as_str(),
            "Nie ma jeszcze playlist",
        ),
        (MenusKey::TrayShow.as_str(), "Pokaż riff"),
        (MenusKey::TrayPlayPause.as_str(), "Odtwarzaj/Wstrzymaj"),
        (MenusKey::TrayQuit.as_str(), "Zakończ"),
        (MenusKey::ToastFolderAddedTitle.as_str(), "Folder dodany"),
        (
            MenusKey::ToastFolderNotAddedTitle.as_str(),
            "Folder nie został dodany",
        ),
        (
            MenusKey::ToastPickerFailedTitle.as_str(),
            "Wybór folderów nie powiódł się",
        ),
        (
            MenusKey::DialogAddFolders.as_str(),
            "Dodaj foldery muzyczne",
        ),
        (
            MenusKey::RefusalMissingPath.as_str(),
            "Ścieżka nie istnieje: %{path}",
        ),
        (
            MenusKey::RefusalNotDirectory.as_str(),
            "To nie jest katalog: %{path}",
        ),
        (
            MenusKey::ToastFavoriteTitle.as_str(),
            "Ulubione nie zostały zaktualizowane",
        ),
        (
            MenusKey::ToastFavoriteBody.as_str(),
            "Nie udało się zaktualizować ulubionych: %{detail}",
        ),
        (
            MenusKey::ToastPlaylistBody.as_str(),
            "Nie udało się usunąć utworu z playlisty: %{detail}",
        ),
        (
            MenusKey::ToastFolderAddedBody.as_str(),
            "%{path} · skanowanie",
        ),
        (
            MenusKey::ToastPickerFailedBody.as_str(),
            "Nie udało się otworzyć wyboru folderów (%{detail}). Wpisz ścieżkę w Ustawieniach → Biblioteka.",
        ),
        (
            CommonKey::Relocated.as_str(),
            "Przeniesiono %{label} do %{path}",
        ),
        (
            CommonKey::RelocationPreviewPending.as_str(),
            "Przygotowywanie podglądu…",
        ),
        (
            CommonKey::RelocationConfirmPending.as_str(),
            "Przenoszenie…",
        ),
        (CommonKey::PathForgotten.as_str(), "%{label} · Zapomniane"),
        (FidelityKey::RemovedTitle.as_str(), "Utwór usunięty"),
        (
            FidelityKey::RemovedHint.as_str(),
            "Utwór nie znajduje się już w bibliotece.",
        ),
        (FidelityKey::ActionAnalyzeShort.as_str(), "Analizuj"),
        (FidelityKey::RowTruePeak.as_str(), "Poziom szczytowy"),
        (
            FidelityKey::RowLoudnessRange.as_str(),
            "Zmienność głośności",
        ),
        (FidelityKey::RowPeakToLoudness.as_str(), "Zapas szczytowy"),
        (FidelityKey::RowClipping.as_str(), "Przycięte próbki"),
        (
            FidelityKey::RowEffectiveBitDepth.as_str(),
            "Rzeczywista głębia bitowa",
        ),
        (
            FidelityKey::RowFile.as_str(),
            "Rozmiar pliku i czas trwania",
        ),
        (
            FidelityKey::SummaryWhyFlags.as_str(),
            "Skąd te ostrzeżenia?",
        ),
        (FidelityKey::MeasurementsTitle.as_str(), "Pomiary"),
        (FidelityKey::MeasurementsFile.as_str(), "Plik"),
        (FidelityKey::MeasurementsAudio.as_str(), "Dźwięk"),
        (
            FidelityKey::MeasurementsCalibration.as_str(),
            "Progi ostrzeżeń skalibrowano na małym zestawie syntetycznych plików referencyjnych, który nie zawiera rzeczywistych transkodacji.",
        ),
        (
            FidelityKey::VisualLegendAria.as_str(),
            "Legenda poziomu spektrogramu od -90 dBFS do 0 dBFS.",
        ),
        (
            FidelityKey::DefinitionClipping.as_str(),
            "Próbki na poziomie lub powyżej pełnej skali oraz przebiegi co najmniej trzech przyciętych próbek; tylko kodeki bezstratne.",
        ),
        (
            FidelityKey::DefinitionLoudness.as_str(),
            "Głośność zintegrowana (gating BS.1770-4) w LUFS.",
        ),
        (
            FidelityKey::IntegrityVerified.as_str(),
            "Suma kontrolna potwierdzona",
        ),
        (
            FidelityKey::IntegrityMismatch.as_str(),
            "Suma kontrolna niezgodna",
        ),
        (
            FidelityKey::IntegrityNoChecksum.as_str(),
            "Brak sumy kontrolnej",
        ),
        (FidelityKey::ChannelsMono.as_str(), "mono"),
        (FidelityKey::ChannelsStereo.as_str(), "stereo"),
        (FidelityKey::FlagsNone.as_str(), "Brak ostrzeżeń"),
        (
            ShellKey::InspectorNoFlagsNote.as_str(),
            "Czyste spektrum nie jest certyfikatem bezstratnego pochodzenia.",
        ),
        (
            FidelityKey::VisualHistogramCaption.as_str(),
            "3 s krótkookresowej głośności, siatka 100 ms; wartości poniżej -60 LUFS w pierwszym przedziale",
        ),
        (
            FidelityKey::VisualLoading.as_str(),
            "Wczytywanie spektrogramu…",
        ),
        (
            FidelityKey::VisualUnavailable.as_str(),
            "Część graficzna niedostępna",
        ),
        (FidelityKey::StateAnalyzing.as_str(), "Analizowanie…"),
        (
            FidelityKey::VisualSpectrogramAria.as_str(),
            "Spektrogram od 0 kHz do %{max} przez %{duration}",
        ),
        (FidelityKey::ValueNotApplicable.as_str(), "Nie dotyczy"),
        (
            FidelityKey::ErrorDifferentTrack.as_str(),
            "Inspektor odpowiedział dla innego utworu",
        ),
        (
            FidelityKey::ErrorEmptySpectrogram.as_str(),
            "Inspektor zwrócił pusty spektrogram",
        ),
        (
            FidelityKey::ErrorHistogramBins.as_str(),
            "Inspektor zwrócił %{count} przedziałów głośności, oczekiwano %{expected}",
        ),
    ];
    for (key, text) in expected {
        assert_eq!(
            translations.lookup("pl", key).as_deref(),
            Some(text),
            "Polish text for `{key}`"
        );
    }

    // Counted families through the plural helper: 1/2/5 pick the Polish
    // one/few/many forms.
    assert_eq!(
        riff_i18n::plural_in("pl", MenusKey::StatusFoldersAdded.as_str(), 1, &[]),
        "Dodano 1 folder"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", MenusKey::StatusFoldersAdded.as_str(), 2, &[]),
        "Dodano 2 foldery"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", MenusKey::StatusFoldersAdded.as_str(), 5, &[]),
        "Dodano 5 folderów"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountSamples.as_str(), 1, &[]),
        "1 próbka"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountSamples.as_str(), 12, &[]),
        "12 próbek"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountRuns.as_str(), 2, &[]),
        "2 przebiegi"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountRuns.as_str(), 5, &[]),
        "5 przebiegów"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountChannels.as_str(), 1, &[]),
        "1 kanał"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::CountChannels.as_str(), 6, &[]),
        "6 kanałów"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::MeasurementsValues.as_str(), 1, &[]),
        "1 wartość"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", FidelityKey::MeasurementsValues.as_str(), 10, &[]),
        "10 wartości"
    );

    // The argument-carrying sentences render with their facts in place.
    let picker = translations.translate(
        "pl",
        MenusKey::ToastPickerFailedBody.as_str(),
        &[("detail", "brak ekranu".to_owned())],
    );
    assert_eq!(
        picker,
        "Nie udało się otworzyć wyboru folderów (brak ekranu). Wpisz ścieżkę w Ustawieniach → Biblioteka."
    );
    let refusal = translations.translate(
        "pl",
        MenusKey::RefusalMissingPath.as_str(),
        &[("path", "/muzyka".to_owned())],
    );
    assert_eq!(refusal, "Ścieżka nie istnieje: /muzyka");
    let relocated = translations.translate(
        "pl",
        CommonKey::Relocated.as_str(),
        &[
            ("label", "Wakacyjny dysk".to_owned()),
            ("path", "/mnt/archiwum".to_owned()),
        ],
    );
    assert_eq!(relocated, "Przeniesiono Wakacyjny dysk do /mnt/archiwum");
}

/// Wave 3's surfaces keep the exact English text their literals had: the
/// library, playback screens, duplicate pane and tag editor.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's English text pins every key in one place"
)]
fn english_library_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected: &[(LibraryKey, &str)] = &[
        (
            LibraryKey::EmptyAddFolderHint,
            "Add a music folder to start scanning your library.",
        ),
        (LibraryKey::NoTracksYet, "No tracks yet"),
        (LibraryKey::NoTracksHereYet, "No tracks here yet"),
        (LibraryKey::NoMatchingTracks, "No matching tracks"),
        (
            LibraryKey::NothingInLibraryMatches,
            "Nothing in your library matches",
        ),
        (
            LibraryKey::NothingInViewMatches,
            "Nothing in this view matches",
        ),
        (
            LibraryKey::NothingInGenreMatches,
            "Nothing in this genre matches",
        ),
        (
            LibraryKey::SelectionNothingToShow,
            "This selection has nothing to show.",
        ),
        (LibraryKey::NothingHereYet, "Nothing here yet"),
        (LibraryKey::NoArtistsYet, "No artists yet"),
        (LibraryKey::NoMatchingArtists, "No matching artists"),
        (LibraryKey::NoAlbumsYet, "No albums yet"),
        (LibraryKey::NoMatchingAlbums, "No matching albums"),
        (LibraryKey::NoGenresYet, "No genres yet"),
        (
            LibraryKey::GenresEmptyHint,
            "Genres come from your tracks' tags, and every track needs a folder.",
        ),
        (LibraryKey::NoMatchingGenres, "No matching genres"),
        (LibraryKey::NoArtistsInGenre, "No artists in this genre"),
        (
            LibraryKey::GenreNoArtistsHint,
            "This genre has no artists in your library.",
        ),
        (LibraryKey::NoAlbumsInGenre, "No albums in this genre"),
        (
            LibraryKey::GenreArtistNoAlbumsHint,
            "This artist has no albums carrying this genre.",
        ),
        (LibraryKey::NoFoldersYet, "No folders yet"),
        (LibraryKey::NoFoldersInLibrary, "No folders in your library"),
        (
            LibraryKey::NoFoldersInLibraryHint,
            "Add a music folder in Settings \u{2192} Library to start analyzing tracks.",
        ),
        (LibraryKey::AddMusicFolder, "Add music folder\u{2026}"),
        (LibraryKey::OpenLibrarySettings, "Open Library settings"),
        (LibraryKey::OpenSettings, "Open Settings"),
        (
            LibraryKey::CoverageFlaggedLine,
            "%{flagged} \u{b7} %{analyzed} \u{b7} %{failed} \u{b7} %{not_analyzed}",
        ),
        (LibraryKey::FidelityPassTitle, "Fidelity pass"),
        (
            LibraryKey::FidelityPassBlurb,
            "Measure the library's audio and record what it contains. Never changes your files.",
        ),
        (LibraryKey::StartPass, "Start pass"),
        (LibraryKey::CancelPass, "Cancel pass"),
        (LibraryKey::Running, "Running"),
        (LibraryKey::NothingAnalyzedYet, "No Tracks analyzed yet"),
        (
            LibraryKey::RunFidelityPassHint,
            "Run a Fidelity pass to analyze the library.",
        ),
        (LibraryKey::NoFlaggedTracks, "No flagged Tracks"),
        (
            LibraryKey::NoFlagsFoundHint,
            "No flags found. A clean spectrum is not a certificate of lossless provenance.",
        ),
        (
            LibraryKey::NoFlagsFoundUnanalyzedHint,
            "No flags found. A clean spectrum is not a certificate of lossless provenance. Some Tracks have not been analyzed yet.",
        ),
        (
            LibraryKey::FlaggedReadErrorTitle,
            "The Flagged list couldn't be read",
        ),
        (
            LibraryKey::FlaggedReadErrorHint,
            "The store didn't answer and no earlier page is kept. The listing retries on the next Library or Fidelity change.",
        ),
        (LibraryKey::FindDuplicates, "Fingerprint library"),
        (LibraryKey::AnalyzeRemaining, "Fingerprint remaining"),
        (
            LibraryKey::CoverageDuplicateLine,
            "Analyzed %{analyzed} of %{total} tracks \u{b7} %{pending} \u{b7} %{failed}",
        ),
        (LibraryKey::DuplicateGroups, "Duplicate groups"),
        (LibraryKey::DuplicateGroup, "Duplicate group"),
        (
            LibraryKey::DuplicateGroupLabel,
            "%{title}, %{artist}, %{tracks}",
        ),
        (LibraryKey::AllFolders, "All folders"),
        (LibraryKey::Scope, "Scope"),
        (LibraryKey::NoGroupSelected, "No group selected"),
        (
            LibraryKey::NoGroupSelectedHint,
            "Choose a duplicate group to see its tracks.",
        ),
        (
            LibraryKey::NoDuplicatesCheckedYet,
            "No duplicates checked yet",
        ),
        (
            LibraryKey::NoDuplicatesCheckedHint,
            "Run Fingerprint library to analyze your tracks for duplicates.",
        ),
        (
            LibraryKey::NoDuplicatesInFolder,
            "No duplicates in this folder",
        ),
        (
            LibraryKey::NoDuplicatesInFolderHint,
            "Groups spanning multiple folders appear under All folders.",
        ),
        (
            LibraryKey::NoDuplicatesInAnalyzedTracks,
            "No duplicates found in analyzed tracks",
        ),
        (LibraryKey::NoDuplicatesFound, "No duplicates found"),
        (
            LibraryKey::NoPlaylistsHint,
            "Use New playlist in the Playlists pane to start one.",
        ),
        (LibraryKey::PlayPlaylist, "Play playlist"),
        (LibraryKey::ShufflePlaylist, "Shuffle playlist"),
        (LibraryKey::RenamePlaylist, "Rename playlist"),
        (LibraryKey::DeletePlaylist, "Delete playlist"),
        (LibraryKey::SaveName, "Save name"),
        (LibraryKey::Save, "Save"),
        (
            LibraryKey::DeletePlaylistConfirm,
            "Delete this playlist? Its tracks stay in your library.",
        ),
        (LibraryKey::KeepPlaylist, "Keep playlist"),
        (LibraryKey::PlaylistNotFound, "Playlist not found"),
        (
            LibraryKey::PlaylistNotFoundHint,
            "It may have been deleted. Pick another list from the Playlists pane.",
        ),
        (LibraryKey::PlaylistEmptyTitle, "This playlist is empty"),
        (
            LibraryKey::PlaylistEmptyHint,
            "Right-click a track, or press Shift+F10, and choose Add to Playlist.",
        ),
        (LibraryKey::BrowseAllTracks, "Browse All Tracks"),
        (LibraryKey::RemoveFromPlaylist, "Remove from playlist"),
        (
            LibraryKey::PlaylistNoLongerExists,
            "That playlist no longer exists",
        ),
        (
            LibraryKey::ReorderFailed,
            "Could not reorder the playlist: %{detail}",
        ),
        (LibraryKey::UpNext, "Up Next"),
        (LibraryKey::ClearUpcoming, "Clear upcoming"),
        (LibraryKey::ClearQueue, "Clear queue"),
        (LibraryKey::ClearQueueConfirm, "Clear queue?"),
        (LibraryKey::Clear, "Clear"),
        (LibraryKey::QueueEmptyTitle, "Queue is empty"),
        (
            LibraryKey::QueueEmptyHint,
            "Play a track to start your queue.",
        ),
        (LibraryKey::Now, "NOW"),
        (
            LibraryKey::QueueRowAria,
            "Single press selects. Double press plays now. Shift+F10 opens Play next.",
        ),
        (LibraryKey::NowPlayingTitle, "NOW PLAYING"),
        (LibraryKey::CloseNowPlaying, "Close Now Playing"),
        (
            LibraryKey::NothingPlayingHint,
            "Play a track to see it here.",
        ),
        (LibraryKey::TrackNumber, "Track %{number}"),
        (LibraryKey::TagEditTitle, "EDIT TAGS"),
        (LibraryKey::CancelTagEdit, "Cancel tag edit"),
        (LibraryKey::SaveTrack, "Save track"),
        (LibraryKey::SaveTrackAria, "Save tags for this track"),
        (LibraryKey::SaveAlbum, "Save album"),
        (LibraryKey::SaveAlbumAria, "Save tags for the whole album"),
        (
            LibraryKey::DiscardChangesQuestion,
            "Discard unsaved tag changes?",
        ),
        (
            LibraryKey::DiscardChangesAria,
            "Discard unsaved tag changes",
        ),
        (LibraryKey::DiscardChanges, "Discard changes"),
        (LibraryKey::KeepEditing, "Keep editing"),
        (LibraryKey::HideMeasurements, "Hide measurements"),
        (LibraryKey::ShowMeasurements, "Show measurements"),
        (LibraryKey::Measurements, "Measurements"),
        (
            LibraryKey::AlbumNoLongerInLibrary,
            "Album is no longer in the library",
        ),
        (LibraryKey::NoChanges, "No changes"),
        (LibraryKey::EnterValueToSave, "Enter a value to save"),
    ];
    for &(key, text) in expected {
        assert_eq!(
            translations.lookup("en", key.as_str()).as_deref(),
            Some(text),
            "English text for `{}` changed",
            key.as_str()
        );
    }
}

/// The wave's counted families and placeholders keep the exact English text
/// their `format!` branches produced.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's English counts and arguments pins every branch in one place"
)]
fn english_library_counts_and_placeholders_are_unchanged() {
    let translations = riff_i18n::translations();
    assert_eq!(
        riff_i18n::plural_in(
            "en",
            LibraryKey::CoverageFlagged.as_str(),
            1204,
            &[("value", "1,204".to_owned())]
        ),
        "1,204 flagged"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "en",
            LibraryKey::CoverageAnalyzed.as_str(),
            1204,
            &[("value", "1,204".to_owned())]
        ),
        "1,204 analyzed"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "en",
            LibraryKey::CoverageFailed.as_str(),
            3,
            &[("value", "3".to_owned())]
        ),
        "3 failed"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "en",
            LibraryKey::CoverageNotAnalyzed.as_str(),
            43,
            &[("value", "43".to_owned())]
        ),
        "43 not analyzed"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::DuplicatePendingCount.as_str(), 1, &[]),
        "1 waiting for fingerprinting"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::DuplicateTrackCount.as_str(), 1, &[]),
        "1 track"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::DuplicateTrackCount.as_str(), 3, &[]),
        "3 tracks"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::PendingAnalysisTracks.as_str(), 2, &[]),
        "2 tracks are still pending analysis."
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::AllAnalyzedUnique.as_str(), 3, &[]),
        "All 3 analyzed tracks are unique."
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::FailedAnalysisCount.as_str(), 1, &[]),
        "1 could not be decoded"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "en",
            LibraryKey::AllAnalyzedUniqueFailed.as_str(),
            3,
            &[("failed", "1 could not be decoded".to_owned())]
        ),
        "All 3 analyzed tracks are unique; 1 could not be decoded."
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::UpNextUpcoming.as_str(), 3, &[]),
        "Up Next \u{2014} 3 upcoming"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::UpNextQueued.as_str(), 2, &[]),
        "Up Next \u{2014} 2 queued"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::ClearUpcomingConfirm.as_str(), 7, &[]),
        "Clear 7 upcoming?"
    );
    assert_eq!(
        riff_i18n::plural_in("en", LibraryKey::MoreCount.as_str(), 4, &[]),
        "4 more"
    );

    assert_eq!(
        translations.translate(
            "en",
            LibraryKey::EmptyFilteredHint.as_str(),
            &[
                ("hint", "Nothing in your library matches".to_owned()),
                ("query", "foo".to_owned()),
            ]
        ),
        "Nothing in your library matches 'foo'."
    );
    assert_eq!(
        translations.translate(
            "en",
            LibraryKey::TrackNumber.as_str(),
            &[("number", "4".to_owned())]
        ),
        "Track 4"
    );
    assert_eq!(
        translations.translate(
            "en",
            LibraryKey::ReorderFailed.as_str(),
            &[("detail", "database is busy".to_owned())]
        ),
        "Could not reorder the playlist: database is busy"
    );
}

/// Wave 3's Polish render: the library, playback, duplicate and tag-editor
/// keys resolve real Polish text, with plural forms and placeholders intact.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's Polish text proves every key in one place"
)]
fn polish_translations_render_library_and_playback() {
    let translations = riff_i18n::translations();
    let expected = [
        (LibraryKey::NoTracksYet.as_str(), "Brak utworów"),
        (
            LibraryKey::EmptyAddFolderHint.as_str(),
            "Dodaj folder muzyki, aby rozpocząć skanowanie biblioteki.",
        ),
        (
            LibraryKey::NoPlaylistsHint.as_str(),
            "Użyj Nowa playlista w panelu Playlisty, aby zacząć.",
        ),
        (LibraryKey::FidelityPassTitle.as_str(), "Przebieg wierności"),
        (LibraryKey::StartPass.as_str(), "Rozpocznij przebieg"),
        (
            LibraryKey::FindDuplicates.as_str(),
            "Utwórz odciski biblioteki",
        ),
        (LibraryKey::AllFolders.as_str(), "Wszystkie foldery"),
        (LibraryKey::UpNext.as_str(), "Następne"),
        (LibraryKey::QueueEmptyTitle.as_str(), "Kolejka jest pusta"),
        (
            LibraryKey::QueueEmptyHint.as_str(),
            "Odtwórz utwór, aby rozpocząć kolejkę.",
        ),
        (LibraryKey::NowPlayingTitle.as_str(), "TERAZ ODTWARZANE"),
        (
            LibraryKey::CloseNowPlaying.as_str(),
            "Zamknij Teraz odtwarzane",
        ),
        (LibraryKey::TagEditTitle.as_str(), "EDYCJA TAGÓW"),
        (LibraryKey::SaveTrack.as_str(), "Zapisz utwór"),
        (LibraryKey::KeepEditing.as_str(), "Kontynuuj edycję"),
        (LibraryKey::NoChanges.as_str(), "Brak zmian"),
        (
            LibraryKey::PlaylistNoLongerExists.as_str(),
            "Ta playlista już nie istnieje",
        ),
        (LibraryKey::DeletePlaylist.as_str(), "Usuń playlistę"),
        (
            LibraryKey::PlaylistEmptyHint.as_str(),
            "Kliknij utwór prawym przyciskiem lub naciśnij Shift+F10 i wybierz Dodaj do playlisty.",
        ),
        (
            LibraryKey::BrowseAllTracks.as_str(),
            "Przeglądaj wszystkie utwory",
        ),
        (LibraryKey::RemoveFromPlaylist.as_str(), "Usuń z playlisty"),
        (
            LibraryKey::NoDuplicatesFound.as_str(),
            "Nie znaleziono duplikatów",
        ),
        (
            LibraryKey::NoGroupSelectedHint.as_str(),
            "Wybierz grupę duplikatów, aby zobaczyć jej utwory.",
        ),
        (
            LibraryKey::FlaggedReadErrorTitle.as_str(),
            "Nie udało się wczytać listy oznaczonych",
        ),
    ];
    for (key, text) in expected {
        assert_eq!(
            translations.lookup("pl", key).as_deref(),
            Some(text),
            "Polish text for `{key}`"
        );
    }

    // Counted families pick the Polish one/few/many forms.
    assert_eq!(
        riff_i18n::plural_in(
            "pl",
            LibraryKey::CoverageFlagged.as_str(),
            1,
            &[("value", "1".to_owned())]
        ),
        "1 oznaczony"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "pl",
            LibraryKey::CoverageFlagged.as_str(),
            2,
            &[("value", "2".to_owned())]
        ),
        "2 oznaczone"
    );
    assert_eq!(
        riff_i18n::plural_in(
            "pl",
            LibraryKey::CoverageFlagged.as_str(),
            5,
            &[("value", "5".to_owned())]
        ),
        "5 oznaczonych"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::DuplicateTrackCount.as_str(), 1, &[]),
        "1 utwór"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::DuplicateTrackCount.as_str(), 2, &[]),
        "2 utwory"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::DuplicateTrackCount.as_str(), 5, &[]),
        "5 utworów"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::UpNextUpcoming.as_str(), 2, &[]),
        "Następne \u{2014} 2 nadchodz\u{105}ce"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::UpNextQueued.as_str(), 5, &[]),
        "Następne \u{2014} 5 w kolejce"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::ClearUpcomingConfirm.as_str(), 2, &[]),
        "Wyczy\u{15b}ci\u{107} 2 nadchodz\u{105}ce?"
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::PendingAnalysisTracks.as_str(), 2, &[]),
        "2 utwory wci\u{105}\u{17c} czekaj\u{105} na analiz\u{119}."
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::AllAnalyzedUnique.as_str(), 1, &[]),
        "Ca\u{142}y 1 przeanalizowany utw\u{f3}r jest unikatowy."
    );
    assert_eq!(
        riff_i18n::plural_in("pl", LibraryKey::AllAnalyzedUnique.as_str(), 5, &[]),
        "Wszystkie 5 przeanalizowanych utwor\u{f3}w s\u{105} unikatowe."
    );
    assert_eq!(
        riff_i18n::plural_in(
            "pl",
            LibraryKey::AllAnalyzedUniqueFailed.as_str(),
            3,
            &[(
                "failed",
                riff_i18n::plural_in("pl", LibraryKey::FailedAnalysisCount.as_str(), 1, &[])
            )]
        ),
        "Wszystkie 3 przeanalizowane utwory s\u{105} unikatowe; 1 nie udało się zdekodować."
    );

    // Argument-carrying sentences keep their facts in place.
    assert_eq!(
        translations.translate(
            "pl",
            LibraryKey::EmptyFilteredHint.as_str(),
            &[
                ("hint", "Nic w Twojej bibliotece nie pasuje".to_owned()),
                ("query", "noc".to_owned()),
            ]
        ),
        "Nic w Twojej bibliotece nie pasuje \u{201e}noc\u{201d}."
    );
    assert_eq!(
        translations.translate(
            "pl",
            LibraryKey::TrackNumber.as_str(),
            &[("number", "4".to_owned())]
        ),
        "Utw\u{f3}r 4"
    );
    assert_eq!(
        translations.translate(
            "pl",
            LibraryKey::ReorderFailed.as_str(),
            &[("detail", "baza jest zaj\u{119}ta".to_owned())]
        ),
        "Nie uda\u{142}o si\u{119} zmieni\u{107} kolejno\u{15b}ci playlisty: baza jest zaj\u{119}ta"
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
        (SettingsKey::AboutLicenses, "Licenses"),
        (SettingsKey::AboutLicensesClose, "Close licenses"),
        (SettingsKey::AboutLicensesCloseButton, "Close"),
        (
            SettingsKey::AboutChromaprintNext,
            "chromaprint-next (MIT AND LGPL-2.1-or-later)",
        ),
        (SettingsKey::AboutApacheLicenseLink, "Apache-2.0 license"),
        (SettingsKey::AboutMitLicenseLink, "MIT license"),
        (SettingsKey::AboutLgplLicenseLink, "LGPL-2.1 license"),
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

/// Wave 4's surfaces keep the exact English text their literals had: the
/// Settings pages, shared settings vocabulary, smart-list editor and rules.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one table of the surface's English text pins every key in one place"
)]
fn english_settings_and_smart_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected: Vec<(Key, &str)> = vec![
        (
            SettingsKey::BlurbLibrary.into(),
            "The folders riff indexes, and what it reads out of them.",
        ),
        (
            SettingsKey::BlurbPlayback.into(),
            "How tracks are leveled as they play.",
        ),
        (
            SettingsKey::BlurbAppearance.into(),
            "Theme and motion, applied to the whole window at once.",
        ),
        (
            SettingsKey::BlurbAdvanced.into(),
            "Background work, the thumbnail cache, and the analysis passes.",
        ),
        (
            SettingsKey::BlurbAbout.into(),
            "This build of riff, and what it reads from your machine.",
        ),
        (SettingsKey::PlaybackReplayGain.into(), "ReplayGain"),
        (
            SettingsKey::PlaybackReplayGainDetail.into(),
            "Level tracks by their measured loudness.",
        ),
        (SettingsKey::PlaybackMode.into(), "ReplayGain mode"),
        (SettingsKey::PlaybackModeTrack.into(), "Track"),
        (SettingsKey::PlaybackModeAlbum.into(), "Album"),
        (SettingsKey::AppearanceTheme.into(), "Theme"),
        (SettingsKey::AppearanceMotion.into(), "Motion"),
        (SettingsKey::AppearanceReduceMotion.into(), "Reduce motion"),
        (
            SettingsKey::AppearanceReduceMotionDetail.into(),
            "Suppress non-essential transitions.",
        ),
        (SettingsKey::AdvancedInterface.into(), "Interface"),
        (
            SettingsKey::AdvancedModeDetail.into(),
            "Show the power features, including Never Played and Lost Gems.",
        ),
        (SettingsKey::AdvancedCache.into(), "Thumbnail cache"),
        (SettingsKey::AdvancedClearCache.into(), "Clear cache"),
        (SettingsKey::AdvancedPass.into(), "ReplayGain pass"),
        (
            SettingsKey::AdvancedPassPickValues.into(),
            "Pick Track values, Album values, or both",
        ),
        (SettingsKey::AdvancedFidelity.into(), "Fidelity pass"),
        (
            SettingsKey::AdvancedFidelityAfterScan.into(),
            "Analyze after every scan",
        ),
        (
            SettingsKey::AdvancedFidelityAfterScanDetail.into(),
            "Start a library-wide pass after a completed scan.",
        ),
        (
            SettingsKey::AdvancedFidelityDeepVerify.into(),
            "Deep lossless verification",
        ),
        (
            SettingsKey::AdvancedFidelityDeepVerifyDetail.into(),
            "Runs a deep lossless check on each eligible track after the pass; about 2–4 seconds per audio minute, so run it in the background or overnight.",
        ),
        (
            SettingsKey::AdvancedFidelityForce.into(),
            "Re-analyze analyzed tracks",
        ),
        (
            SettingsKey::AdvancedFidelityForceDetail.into(),
            "Ignore stored passports and analyze everything again.",
        ),
        (SettingsKey::LibraryLoadProfile.into(), "Background load"),
        (
            SettingsKey::LibraryLoadProfileDetail.into(),
            "Caps scans and analysis only — playback is never limited.",
        ),
        (SettingsKey::LibraryLoadBalanced.into(), "Balanced"),
        (SettingsKey::LibraryLibraryData.into(), "Library data"),
        (
            SettingsKey::LibraryClearLibraryAction.into(),
            "Clear library",
        ),
        (SettingsKey::LibraryDuplicates.into(), "Duplicate detection"),
        (SettingsKey::LibraryFolderPath.into(), "Folder path"),
        (SettingsKey::LibraryAddFolder.into(), "Add folder"),
        (
            SettingsKey::LibraryNoFolders.into(),
            "No folders registered yet.",
        ),
        (
            SettingsKey::LibraryForgottenHelp.into(),
            "Forgotten folders are excluded from matching. Their catalog rows are kept until you locate or remove them.",
        ),
        (
            SettingsKey::LibraryWatchFailed.into(),
            "%{status} · watch failed: %{reason}",
        ),
        (SettingsKey::LibraryPathType.into(), "Path Type"),
        (
            SettingsKey::LibraryNetworkIdentity.into(),
            "Network identity",
        ),
        (
            SettingsKey::LibraryMarkerHelp.into(),
            "Writes .riff-library to this removable volume.",
        ),
        (
            SettingsKey::LibraryConfirmRelocation.into(),
            "Confirm relocation",
        ),
        (
            SettingsKey::LibraryResolveCollisions.into(),
            "Resolve the collisions before confirming",
        ),
        (
            SettingsKey::LibraryClearConfirm.into(),
            "Clear the library? Tracks are removed; your playlists and settings stay.",
        ),
        (
            SettingsKey::LibraryErrorMarkerWrite.into(),
            "Could not write the collection marker: %{detail}",
        ),
        (SmartKey::EditorTitle.into(), "Smart Playlists"),
        (SmartKey::EditorNamePlaceholder.into(), "Name this playlist"),
        (SmartKey::EditorMatchWhere.into(), "Match songs where"),
        (
            SmartKey::EditorOfFollowingTrue.into(),
            "of the following are true",
        ),
        (SmartKey::EditorChooseField.into(), "Choose a field"),
        (SmartKey::EditorSearchFields.into(), "Search fields"),
        (SmartKey::ComparisonIs.into(), "is"),
        (SmartKey::ComparisonGreaterThan.into(), "is greater than"),
        (SmartKey::ComparisonIsNotMissing.into(), "is not missing"),
        (SmartKey::CombineAll.into(), "all"),
        (
            SmartKey::CombinePhraseAny.into(),
            "any of the following are true",
        ),
        (
            SmartKey::RulesUnreadableBlockReason.into(),
            "riff can't understand this rule — delete the row to save the list",
        ),
        (
            SmartKey::RulesUnreadableValue.into(),
            "this rule's value can't be read as this field's kind",
        ),
        (
            SmartKey::RulesAddRuleToSave.into(),
            "Add a rule to save this list.",
        ),
        (
            SmartKey::EmptyFavoritesHint.into(),
            "Press F or use a track's heart to add it here.",
        ),
        (
            SmartKey::EmptyAddFolderHint.into(),
            "Add a music folder in Settings, Library.",
        ),
        (
            SmartKey::HeaderShowingOf.into(),
            "Showing %{shown} of %{tracks}",
        ),
        (SmartKey::HeaderReadOnly.into(), "%{tracks}, read-only"),
        (SmartKey::ActionPlaySmartList.into(), "Play smart list"),
        (
            SmartKey::SortTrackOrderReversed.into(),
            "Track order (reversed)",
        ),
        (
            SmartKey::DeleteConfirm.into(),
            "Delete this smart list? Your library is untouched.",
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

/// The Diagnostics rework's keys: the English copy pins each identity phrase
/// and verdict sentence, and every compiled locale carries its own wording.
#[test]
fn english_diagnostics_text_is_unchanged() {
    let translations = riff_i18n::translations();
    let expected: [(Key, &str); 18] = [
        (
            ModelKey::IdentitySourceStableVolumeId.into(),
            "Windows volume ID",
        ),
        (ModelKey::IdentitySourceRemovableLabel.into(), "Drive label"),
        (
            ModelKey::IdentitySourceCollectionMarker.into(),
            "Folder marker (.riff-library)",
        ),
        (
            ModelKey::IdentitySourceNetworkIdentity.into(),
            "Configured network identity",
        ),
        (ModelKey::IdentitySourceLocalPath.into(), "Path only"),
        (ModelKey::IdentityWithValue.into(), "%{source} · %{value}"),
        (ModelKey::IdentityNotSet.into(), "%{source} · none set"),
        (ModelKey::IdentityObservedNone.into(), "— no volume mounted"),
        (
            ModelKey::VerdictAvailable.into(),
            "Connected — identity confirmed.",
        ),
        (
            ModelKey::VerdictUnavailable.into(),
            "Not connected — the drive isn't mounted. Reconnect it, or use Locate if it moved.",
        ),
        (
            ModelKey::VerdictConflict.into(),
            "Another volume is at this path. Use Locate to choose the right volume.",
        ),
        (
            ModelKey::VerdictRelocationPending.into(),
            "This volume is mounted at %{path}. Open the relocation preview to confirm the move.",
        ),
        (
            SettingsKey::LibraryDiagnosticsRegistered.into(),
            "Registered",
        ),
        (SettingsKey::LibraryDiagnosticsObserved.into(), "Observed"),
        (
            SettingsKey::LibraryDiagnosticsTechnicalDetails.into(),
            "Technical details",
        ),
        (
            SettingsKey::LibraryDiagnosticsPathKey.into(),
            "path key: %{key}",
        ),
        (
            SettingsKey::LibraryDiagnosticsPolicy.into(),
            "policy: %{policy}",
        ),
        (
            SettingsKey::LibraryOpenRelocationPreview.into(),
            "Open relocation preview",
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

#[test]
fn diagnostics_identity_and_verdict_text_is_translated_in_every_locale() {
    let translations = riff_i18n::translations();
    let locales = riff_i18n::locales();
    assert_eq!(
        locales.len(),
        17,
        "every locale dictionary is compiled in, got {locales:?}"
    );

    let keys: [Key; 18] = [
        ModelKey::IdentitySourceStableVolumeId.into(),
        ModelKey::IdentitySourceRemovableLabel.into(),
        ModelKey::IdentitySourceCollectionMarker.into(),
        ModelKey::IdentitySourceNetworkIdentity.into(),
        ModelKey::IdentitySourceLocalPath.into(),
        ModelKey::IdentityWithValue.into(),
        ModelKey::IdentityNotSet.into(),
        ModelKey::IdentityObservedNone.into(),
        ModelKey::VerdictAvailable.into(),
        ModelKey::VerdictUnavailable.into(),
        ModelKey::VerdictConflict.into(),
        ModelKey::VerdictRelocationPending.into(),
        SettingsKey::LibraryDiagnosticsRegistered.into(),
        SettingsKey::LibraryDiagnosticsObserved.into(),
        SettingsKey::LibraryDiagnosticsTechnicalDetails.into(),
        SettingsKey::LibraryDiagnosticsPathKey.into(),
        SettingsKey::LibraryDiagnosticsPolicy.into(),
        SettingsKey::LibraryOpenRelocationPreview.into(),
    ];
    let mut missing = Vec::new();
    for locale in &locales {
        for key in keys {
            if translations.lookup(locale, key.as_str()).is_none() {
                missing.push(format!("{locale}: {}", key.as_str()));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "locales missing the Diagnostics keys: {missing:?}"
    );

    // Every locale except English carries its own wording; the with-value
    // line is placeholders and punctuation only and reads the same everywhere.
    let mut fallbacks = Vec::new();
    for locale in &locales {
        if locale == "en" {
            continue;
        }
        for key in keys {
            if key.as_str() == "model.identity.with_value" {
                continue;
            }
            let english = translations.lookup("en", key.as_str());
            let localized = translations.lookup(locale, key.as_str());
            if english.is_some() && english == localized {
                fallbacks.push(format!("{locale}: {}", key.as_str()));
            }
        }
    }
    assert!(
        fallbacks.is_empty(),
        "English fallbacks in other locales: {fallbacks:?}"
    );
}
