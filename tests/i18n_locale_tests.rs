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
use riff_backend::domain::messages::{CommonKey, SettingsKey};
use riff_gui_nsh::i18n::{tr, tr_plural};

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
