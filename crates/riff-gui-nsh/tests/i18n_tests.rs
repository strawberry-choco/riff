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
    CommonKey, ComponentsKey, FidelityKey, Key, MenusKey, ModelKey, SettingsKey, ShellKey,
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
        (ShellKey::InspectorLoudness.into(), "Loudness"),
        (FidelityKey::RowTruePeak.into(), "True peak"),
        (FidelityKey::RowLoudnessRange.into(), "Loudness range"),
        (FidelityKey::RowPeakToLoudness.into(), "Peak to loudness"),
        (FidelityKey::RowClipping.into(), "Clipping"),
        (ShellKey::InspectorBandwidth.into(), "Bandwidth"),
        (
            FidelityKey::RowEffectiveBitDepth.into(),
            "Effective bit depth",
        ),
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

    let states: [(Key, &str); 14] = [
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
            FidelityKey::FooterCopy.into(),
            "Measurements describe this file's audio. riff never changes your files.",
        ),
        (
            FidelityKey::VisualHistogramCaption.into(),
            "3 s short-term loudness, 100 ms grid; values below -60 LUFS in the first bin",
        ),
        (FidelityKey::ChannelsMono.into(), "mono"),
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
        (FidelityKey::RowTruePeak.as_str(), "Prawdziwy pik"),
        (FidelityKey::RowLoudnessRange.as_str(), "Zakres głośności"),
        (FidelityKey::RowPeakToLoudness.as_str(), "Pik do głośności"),
        (FidelityKey::RowClipping.as_str(), "Przycinanie"),
        (
            FidelityKey::RowEffectiveBitDepth.as_str(),
            "Efektywna głębia bitowa",
        ),
        (
            FidelityKey::RowFile.as_str(),
            "Rozmiar pliku i czas trwania",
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
            FidelityKey::FooterCopy.as_str(),
            "Pomiary opisują dźwięk tego pliku. riff nigdy nie zmienia Twoich plików.",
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
