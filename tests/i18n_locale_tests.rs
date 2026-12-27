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
use riff_backend::domain::messages::{CommonKey, DetailMessage, LibraryKey, SettingsKey};
use riff_gui_nsh::i18n::{error_text, tr, tr_args, tr_plural};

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
/// coverage and evidence lines, playlist error sentence and tag-editor
/// button, all rendered through the production `tr`/`tr_plural`/`error_text`
/// path.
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
                    LibraryKey::MatchEvidence,
                    &[
                        ("confidence", "85".to_owned()),
                        ("overlap", "75".to_owned()),
                    ],
                )
            })
            .test_id("dup-evidence"),
        )
        .child(
            text(move || riff_gui_nsh::screens::duplicate_tracks::coverage_line(&coverage))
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
    let app = start("fr-FR", &["fr-FR", "pl-PL", "en"]);
    assert_eq!(
        crate::text_of(&app, "id:locale-version"),
        "Wersja",
        "French has no dictionary, so the second preference (Polish) is used"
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
    let app = start("fr-FR", &["fr-FR"]);
    assert_eq!(crate::text_of(&app, "id:locale-version"), "Version");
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
        crate::text_of(&app, "id:dup-evidence"),
        "Pewność dopasowania 85% · pokrycie 75%"
    );
    assert_eq!(
        crate::text_of(&app, "id:dup-coverage"),
        "Przeanalizowano 6 z 8 · 1 oczekujący · 1 nieudany"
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
                || text.contains("Match confidence")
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
