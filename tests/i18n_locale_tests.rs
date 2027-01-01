//! The locale follow and the plural helper through the real nsh engine:
//! the shell's text follows the OS locale and the ordered preferred-language
//! list, falls back through shorter tags to English, re-renders on a runtime
//! locale change, and counted messages pick the active language's plural
//! forms.
//!
//! Every probe mounts through `crate::windowed_root`, the test root that
//! attaches the app's compiled dictionaries to nsh's translation layer.

use nsh_base::button;
use nsh_core::platform::{Languages, Locale, LocaleSettings, Os};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::views::DuplicateCoverage;
use riff_backend::domain::messages::{CommonKey, DetailMessage, LibraryKey, SettingsKey, SmartKey};
use riff_gui_model::i18n::{error_text, tr, tr_args, tr_plural};

/// The locale probe: one plain sentence (the About page's version label),
/// the counted scan body in four categories, and a button that switches the
/// engine's locale at runtime.
#[component]
fn LocaleProbeApp() -> impl IntoElement {
    view()
        .child(text(|| tr(SettingsKey::AboutVersion)).test_id("locale-version"))
        .child(
            text(|| {
                tr_plural(
                    CommonKey::ScanCompleteBody,
                    0,
                    &[("path", "/muzyka".to_owned())],
                )
            })
            .test_id("plural-zero"),
        )
        .child(
            text(|| {
                tr_plural(
                    CommonKey::ScanCompleteBody,
                    1,
                    &[("path", "/muzyka".to_owned())],
                )
            })
            .test_id("plural-one"),
        )
        .child(
            text(|| {
                tr_plural(
                    CommonKey::ScanCompleteBody,
                    2,
                    &[("path", "/muzyka".to_owned())],
                )
            })
            .test_id("plural-few"),
        )
        .child(
            text(|| {
                tr_plural(
                    CommonKey::ScanCompleteBody,
                    5,
                    &[("path", "/muzyka".to_owned())],
                )
            })
            .test_id("plural-many"),
        )
        .child(
            button()
                .test_id("switch-pl")
                .on_press(|| {
                    nsh_core::i18n::set_locale(Locale::parse("pl"));
                })
                .child(text("switch to Polish")),
        )
}

/// Wave 3's probe: the library empty state, queue headings, duplicate
/// coverage and scope lines, playlist error sentence and tag-editor button,
/// all rendered through the production `tr`/`tr_plural`/`error_text` path.
#[component]
fn LibraryPlaybackProbeApp() -> impl IntoElement {
    let coverage = DuplicateCoverage {
        total: 8,
        analyzed: 6,
        matched: 4,
        pending_fingerprint: 1,
        pending_match: 0,
        too_short: 0,
        failed: 1,
    };
    view()
        .child(text(|| tr(LibraryKey::NoTracksYet)).test_id("lib-empty-title"))
        .child(text(|| tr(LibraryKey::EmptyAddFolderHint)).test_id("lib-empty-hint"))
        .child(text(|| tr_plural(LibraryKey::UpNextUpcoming, 2, &[])).test_id("queue-heading"))
        .child(text(|| tr_plural(LibraryKey::UpNextQueued, 5, &[])).test_id("queue-queued"))
        .child(
            text(|| {
                tr_args(
                    LibraryKey::DuplicateScopeOption,
                    &[("label", "Muzyka".to_owned()), ("count", "3".to_owned())],
                )
            })
            .test_id("dup-scope-option"),
        )
        .child(
            text(move || riff_gui_screens::duplicate_tracks::coverage_line(&coverage))
                .test_id("dup-coverage"),
        )
        .child(
            text(|| tr_args(LibraryKey::TrackNumber, &[("number", "4".to_owned())]))
                .test_id("track-number"),
        )
        .child(
            text(|| {
                error_text(&DetailMessage::new(
                    LibraryKey::ReorderFailed,
                    "baza jest zajęta",
                ))
            })
            .test_id("playlist-error"),
        )
        .child(text(|| tr(LibraryKey::SaveTrack)).test_id("tag-save"))
        .child(text(|| tr_plural(LibraryKey::PendingAnalysisTracks, 2, &[])).test_id("dup-pending"))
        .child(text(|| tr(LibraryKey::NoFlaggedTracks)).test_id("flagged-empty"))
}

/// Wave 4's probe: settings copy, a smart rule validation sentence, the smart
/// match-count plural family and a keyed error with its opaque detail.
#[component]
fn SettingsSmartProbeApp() -> impl IntoElement {
    view()
        .child(text(|| tr(SettingsKey::BlurbLibrary)).test_id("settings-blurb"))
        .child(
            text(|| {
                tr_args(
                    SettingsKey::LibraryForgotStatus,
                    &[("label", "Dysk".to_owned())],
                )
            })
            .test_id("settings-forgot"),
        )
        .child(text(|| tr(SmartKey::RulesUnreadableBlockReason)).test_id("smart-rules-block"))
        .child(text(|| tr_plural(SmartKey::CountSongs, 1, &[])).test_id("smart-songs-one"))
        .child(text(|| tr_plural(SmartKey::CountSongs, 2, &[])).test_id("smart-songs-few"))
        .child(text(|| tr_plural(SmartKey::CountSongs, 5, &[])).test_id("smart-songs-many"))
        .child(
            text(|| {
                error_text(&DetailMessage::new(
                    SettingsKey::LibraryErrorMarkerWrite,
                    "brak miejsca",
                ))
            })
            .test_id("settings-error"),
        )
}

fn polish_engine<C: Component>() -> EngineConfig
where
    C::Props: Default,
{
    let mut engine = EngineConfig::new(crate::windowed_root::<C>());
    engine.environment.os = Os::Windows;
    let locale = Locale::parse("pl-PL").expect("the test locale parses");
    engine.environment.locale = locale;
    engine.environment.locale_settings = LocaleSettings::of(locale);
    engine.environment.locale_settings.languages =
        Languages::parse(["pl-PL"]).expect("the preferred languages parse");
    engine
}

fn config(locale: &str, languages: &[&str]) -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<LocaleProbeApp>());
    config.environment.os = Os::Windows;
    let locale = Locale::parse(locale).expect("the test locale parses");
    config.environment.locale = locale;
    config.environment.locale_settings = LocaleSettings::of(locale);
    config.environment.locale_settings.languages =
        Languages::parse(languages.iter().copied()).expect("the preferred languages parse");
    config
}

fn start(locale: &str, languages: &[&str]) -> Headless {
    let mut app = Headless::start(config(locale, languages)).expect("the probe starts");
    app.wait_for("id:locale-version")
        .expect("the probe's version label lays out");
    app
}

#[test]
fn a_polish_os_locale_renders_polish_text() {
    let app = start("pl-PL", &["pl-PL"]);
    assert_eq!(crate::text_of(&app, "id:locale-version"), "Wersja");
}

#[test]
fn the_first_preferred_language_with_a_translation_wins() {
    let app = start("ar", &["ar", "pl-PL", "en"]);
    assert_eq!(
        crate::text_of(&app, "id:locale-version"),
        "Wersja",
        "Arabic has no dictionary, so the second preference (Polish) is used"
    );
}

#[test]
fn a_regional_variant_uses_its_base_translation() {
    let en = start("en-GB", &["en-GB"]);
    assert_eq!(
        crate::text_of(&en, "id:locale-version"),
        "Version",
        "en-GB falls back to the committed en dictionary"
    );

    let pl = start("pl-PL", &["pl-PL"]);
    assert_eq!(
        crate::text_of(&pl, "id:locale-version"),
        "Wersja",
        "pl-PL falls back to the committed pl dictionary"
    );
}

#[test]
fn a_language_with_no_translation_falls_back_to_english() {
    let app = start("ar", &["ar"]);
    assert_eq!(crate::text_of(&app, "id:locale-version"), "Version");
}

/// RESEARCH PROBE (temporary): the user-observed macOS case, en-CN.
#[test]
fn research_en_cn_falls_back_to_english() {
    let app = start("en-CN", &["en-CN"]);
    assert_eq!(
        crate::text_of(&app, "id:locale-version"),
        "Version",
        "en-CN has no dictionary, so the en base is used"
    );
    let texts = app.screen().texts();
    assert!(
        !texts.iter().any(|text| text.contains("en-CN.")),
        "no raw en-CN keys leak: {texts:?}"
    );
}

#[test]
fn changing_the_locale_at_runtime_rerenders_the_probe() {
    let mut app = start("en-US", &["en-US"]);
    assert_eq!(crate::text_of(&app, "id:locale-version"), "Version");

    app.press("id:switch-pl")
        .expect("the switch button presses");
    crate::wait_text(&mut app, "id:locale-version", "Wersja");
    assert_eq!(
        crate::text_of(&app, "id:plural-one"),
        "1 utwór w /muzyka",
        "the plural helper follows a runtime locale change too"
    );
    assert_eq!(
        crate::text_of(&app, "id:plural-many"),
        "5 utworów w /muzyka"
    );
}

/// Wave 3's Polish surface proof: the library, queue, duplicate and tag
/// keys resolve Polish text through the real engine, with placeholders and
/// Polish plural categories intact.
#[test]
fn polish_library_and_playback_surfaces_render_polish_text() {
    let mut engine = EngineConfig::new(crate::windowed_root::<LibraryPlaybackProbeApp>());
    engine.environment.os = Os::Windows;
    let locale = Locale::parse("pl-PL").expect("the test locale parses");
    engine.environment.locale = locale;
    engine.environment.locale_settings = LocaleSettings::of(locale);
    engine.environment.locale_settings.languages =
        Languages::parse(["pl-PL"]).expect("the preferred languages parse");
    let mut app = Headless::start(engine).expect("the probe starts");
    app.wait_for("id:lib-empty-title")
        .expect("the probe's library empty title lays out");
    assert_eq!(crate::text_of(&app, "id:lib-empty-title"), "Brak utworów");
    assert_eq!(
        crate::text_of(&app, "id:lib-empty-hint"),
        "Dodaj folder muzyki, aby rozpocząć skanowanie biblioteki."
    );
    assert_eq!(
        crate::text_of(&app, "id:queue-heading"),
        "Następne — 2 nadchodzące"
    );
    assert_eq!(
        crate::text_of(&app, "id:queue-queued"),
        "Następne — 5 w kolejce"
    );
    assert_eq!(
        crate::text_of(&app, "id:dup-scope-option"),
        "Muzyka (3 utworów)"
    );
    assert_eq!(
        crate::text_of(&app, "id:dup-coverage"),
        "Przeanalizowano 6 z 8 utworów · 1 czeka na odcisk · 1 nie udało się zdekodować"
    );
    assert_eq!(crate::text_of(&app, "id:track-number"), "Utwór 4");
    assert_eq!(
        crate::text_of(&app, "id:playlist-error"),
        "Nie udało się zmienić kolejności playlisty: baza jest zajęta"
    );
    assert_eq!(crate::text_of(&app, "id:tag-save"), "Zapisz utwór");
    assert_eq!(
        crate::text_of(&app, "id:dup-pending"),
        "2 utwory wciąż czekają na analizę."
    );
    assert_eq!(
        crate::text_of(&app, "id:flagged-empty"),
        "Brak oznaczonych utworów"
    );
    let texts = app.screen().texts();
    assert!(
        !texts.iter().any(|text| {
            text.contains("No tracks yet")
                || text.contains("Up Next")
                || text.contains("Save track")
        }),
        "no English fixture text leaks into the Polish probe: {texts:?}"
    );
}

#[test]
fn polish_plural_forms_render_zero_one_few_and_many() {
    let app = start("pl-PL", &["pl-PL"]);
    assert_eq!(
        crate::text_of(&app, "id:plural-zero"),
        "0 utworów w /muzyka"
    );
    assert_eq!(crate::text_of(&app, "id:plural-one"), "1 utwór w /muzyka");
    assert_eq!(crate::text_of(&app, "id:plural-few"), "2 utwory w /muzyka");
    assert_eq!(
        crate::text_of(&app, "id:plural-many"),
        "5 utworów w /muzyka"
    );
}

/// Wave 4's Polish surface proof: settings copy, smart rule validation, the
/// smart match-count plural categories and a keyed error with its detail.
#[test]
fn polish_settings_and_smart_copy_render_polish_text() {
    let mut app =
        Headless::start(polish_engine::<SettingsSmartProbeApp>()).expect("the probe starts");
    app.wait_for("id:settings-blurb")
        .expect("the probe's settings blurb lays out");
    assert_eq!(
        crate::text_of(&app, "id:settings-blurb"),
        "Foldery indeksowane przez riff i to, co z nich odczytuje."
    );
    assert_eq!(
        crate::text_of(&app, "id:settings-forgot"),
        "Zapomniano Dysk · wpisy katalogu zachowane"
    );
    assert_eq!(
        crate::text_of(&app, "id:smart-rules-block"),
        "riff nie rozumie tej reguły — usuń wiersz, aby zapisać listę"
    );
    assert_eq!(crate::text_of(&app, "id:smart-songs-one"), "1 utwór");
    assert_eq!(crate::text_of(&app, "id:smart-songs-few"), "2 utwory");
    assert_eq!(crate::text_of(&app, "id:smart-songs-many"), "5 utworów");
    assert_eq!(
        crate::text_of(&app, "id:settings-error"),
        "Nie udało się zapisać znacznika kolekcji: brak miejsca"
    );
    let texts = app.screen().texts();
    assert!(
        !texts.iter().any(|text| {
            text.contains("The folders riff indexes")
                || text.contains("watch failed")
                || text.contains("Could not write the collection marker")
        }),
        "no English settings fixture text leaks into the Polish probe: {texts:?}"
    );
}

/// The packaged runner's wiring, the 0.3.0 release bug: `nsh package`
/// generates its own entry that builds the root from `nsh.json` and serves
/// the app's registry — it never runs `src/main.rs`, and the app crate has
/// no `locales/` directory for the generated entry to read, so the root
/// carries no translations. The registry's setup must install the compiled
/// dictionaries, or every key renders as `<locale>.<key>` in every language.
#[test]
fn the_generated_runners_wiring_renders_translations() {
    // The root WITHOUT `.translations(...)`: what the generated entry builds
    // for an app crate with no `locales/` directory.
    let mut engine = EngineConfig::new(nsh_testing::windowed_root::<
        crate::nsh_flow_tests::FlowProbeApp,
    >());
    // What the generated runner serves before `run_app`: the app's registry
    // (its `#[native_module]` function) and nsh/base.
    engine.ui_sets = vec![riff_gui::registry(), nsh_base::registry()];
    engine.environment.os = Os::Windows;
    let locale = Locale::parse("pl-PL").expect("the test locale parses");
    engine.environment.locale = locale;
    engine.environment.locale_settings = LocaleSettings::of(locale);
    engine.environment.locale_settings.languages =
        Languages::parse(["pl-PL"]).expect("the preferred languages parse");
    engine.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(engine).expect("the runner-wired shell starts");
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    assert_eq!(crate::text_of(&app, "id:settings-title"), "Biblioteka");
    let texts = app.screen().texts();
    assert!(
        !texts.iter().any(|text| text.contains("pl-PL.")),
        "no raw dictionary keys leak into the runner-wired shell: {texts:?}"
    );
}

/// Wave 4's mounted surface proof: the real Settings Library page and the
/// Smart Playlists editor render Polish through the production `tr` path,
/// and the English literals they replaced are gone from the laid-out text.
#[test]
fn polish_settings_page_and_smart_editor_render_polish_text() {
    let mut engine = polish_engine::<crate::nsh_flow_tests::FlowProbeApp>();
    engine.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(engine).expect("the Polish shell starts");
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    assert_eq!(crate::text_of(&app, "id:settings-title"), "Biblioteka");
    let settings_texts = app.screen().texts().join("\n");
    for expected in [
        "Foldery",
        "Dane biblioteki",
        "Obciążenie w tle",
        "Dodaj folder",
        "Przeglądaj…",
        "Nie zarejestrowano jeszcze żadnych folderów.",
        "Skanuj ponownie wszystkie foldery",
        "Wyczyść bibliotekę",
    ] {
        assert!(
            settings_texts.contains(expected),
            "the Polish Settings page shows `{expected}`: {settings_texts}"
        );
    }
    for english in [
        "Folders",
        "Library data",
        "Background load",
        "No folders registered yet.",
        "Rescan all folders",
        "Clear the library",
        "Add folder",
        "Browse…",
    ] {
        assert!(
            !settings_texts.contains(english),
            "the Polish Settings page leaks `{english}`: {settings_texts}"
        );
    }

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.wait_for("text:Nazwij tę playlistę")
        .expect("the editor's translated name placeholder is visible");
    let editor_texts = app.screen().texts().join("\n");
    for expected in [
        "Inteligentne listy",
        "Wstecz",
        "ta reguła wymaga pola",
        "Dopasuj utwory, gdy",
        "wszystkie",
        "z poniższych warunków są prawdziwe",
        "Wybierz pole",
        "Wybierz porównanie",
        "+ Reguła",
        "+ Grupa",
        "Zapisz",
        "Anuluj",
    ] {
        assert!(
            editor_texts.contains(expected),
            "the Polish smart editor shows `{expected}`: {editor_texts}"
        );
    }
    for english in [
        "Smart Playlists",
        "Back to the lists",
        "this rule needs a field",
        "Match songs where",
        "of the following are true",
        "Choose a field",
        "Choose a comparison",
        "+ Rule",
        "+ Group",
        "Save",
        "Cancel",
    ] {
        assert!(
            !editor_texts.contains(english),
            "the Polish smart editor leaks `{english}`: {editor_texts}"
        );
    }
    assert!(
        !app.screen()
            .matches("text:Name this playlist")
            .unwrap_or(false),
        "the name placeholder is translated"
    );
}
