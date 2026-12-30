//! Font wiring for the nsh frontend. The IBM Plex Sans family is vendored into
//! `assets/fonts/` and compiled into the binary through `include_bytes!`: the
//! Latin/Greek/Cyrillic family plus the four regional CJK faces, three weights
//! each. Nothing is discovered from the system at runtime and no `asset:/`
//! location has to be configured (the framework's directory bases resolve
//! `asset:/@<package>/<path>`, a packaged layout a dev `cargo run` does not
//! have; `nsh run` serves the registry's files itself).
//!
//! The `asset!` constants stay as the compile-time check that each TTF parses
//! and carries the family name. Three weights ship: Regular for body text,
//! `Medium` for buttons and row labels, `SemiBold` for headers, the hero title and
//! the wordmark (DESIGN.md's scale ends at 600).
//!
//! The active locale selects the CJK extension: `zh-CN` appends IBM Plex Sans
//! SC, `zh-TW` appends TC, `ja` appends JP and `ko` appends KR. Latin and
//! Cyrillic text always comes from IBM Plex Sans, so the UI keeps one family
//! and lets the locale choose the regional Han forms.

use nsh_core::element::{FontAsset, FontWeight, asset, locale, register_font, spawn};

/// Font-data family of the vendored Latin/Greek/Cyrillic set: the name
/// `asset!` reads from each TTF's name table and the first family in every
/// locale stack.
pub const SANS_FAMILY: &str = "IBM Plex Sans";

/// The Simplified Chinese extension family.
pub const SANS_SC_FAMILY: &str = "IBM Plex Sans SC";

/// The Traditional Chinese (Taiwan) extension family.
pub const SANS_TC_FAMILY: &str = "IBM Plex Sans TC";

/// The Japanese extension family.
pub const SANS_JP_FAMILY: &str = "IBM Plex Sans JP";

/// The Korean extension family.
pub const SANS_KR_FAMILY: &str = "IBM Plex Sans KR";

/// The platform's monospace family, which the player bar's time readouts
/// and queue position name. The egui store's readouts used the framework's
/// built-in Hack face; nsh resolves `monospace` through the system font
/// database instead (Consolas on Windows, Menlo on macOS, `DejaVu` Sans Mono
/// on Linux), so the digits stay tabular and the readouts keep their shape
/// without a fifth vendored face.
pub const MONO_FAMILY: &str = "monospace";

/// IBM Plex Sans Regular — the primary UI font, body text.
pub const SANS_REGULAR: FontAsset = asset!("fonts/IBMPlexSans-Regular.ttf");

/// IBM Plex Sans `Medium` — buttons and row labels.
pub const SANS_MEDIUM: FontAsset = asset!("fonts/IBMPlexSans-Medium.ttf");

/// IBM Plex Sans `SemiBold` — section headers, screen titles and the hero title.
pub const SANS_SEMIBOLD: FontAsset = asset!("fonts/IBMPlexSans-SemiBold.ttf");

/// The three vendored weights of the Latin/Greek/Cyrillic family.
pub const SANS_FACES: [FontAsset; 3] = [SANS_REGULAR, SANS_MEDIUM, SANS_SEMIBOLD];

/// IBM Plex Sans SC Regular.
pub const SANS_SC_REGULAR: FontAsset = asset!("fonts/IBMPlexSansSC-Regular.ttf");
/// IBM Plex Sans SC `Medium`.
pub const SANS_SC_MEDIUM: FontAsset = asset!("fonts/IBMPlexSansSC-Medium.ttf");
/// IBM Plex Sans SC `SemiBold`.
pub const SANS_SC_SEMIBOLD: FontAsset = asset!("fonts/IBMPlexSansSC-SemiBold.ttf");
/// The three vendored weights of the Simplified Chinese extension.
pub const SANS_SC_FACES: [FontAsset; 3] = [SANS_SC_REGULAR, SANS_SC_MEDIUM, SANS_SC_SEMIBOLD];

/// IBM Plex Sans TC Regular.
pub const SANS_TC_REGULAR: FontAsset = asset!("fonts/IBMPlexSansTC-Regular.ttf");
/// IBM Plex Sans TC `Medium`.
pub const SANS_TC_MEDIUM: FontAsset = asset!("fonts/IBMPlexSansTC-Medium.ttf");
/// IBM Plex Sans TC `SemiBold`.
pub const SANS_TC_SEMIBOLD: FontAsset = asset!("fonts/IBMPlexSansTC-SemiBold.ttf");
/// The three vendored weights of the Traditional Chinese extension.
pub const SANS_TC_FACES: [FontAsset; 3] = [SANS_TC_REGULAR, SANS_TC_MEDIUM, SANS_TC_SEMIBOLD];

/// IBM Plex Sans JP Regular.
pub const SANS_JP_REGULAR: FontAsset = asset!("fonts/IBMPlexSansJP-Regular.ttf");
/// IBM Plex Sans JP `Medium`.
pub const SANS_JP_MEDIUM: FontAsset = asset!("fonts/IBMPlexSansJP-Medium.ttf");
/// IBM Plex Sans JP `SemiBold`.
pub const SANS_JP_SEMIBOLD: FontAsset = asset!("fonts/IBMPlexSansJP-SemiBold.ttf");
/// The three vendored weights of the Japanese extension.
pub const SANS_JP_FACES: [FontAsset; 3] = [SANS_JP_REGULAR, SANS_JP_MEDIUM, SANS_JP_SEMIBOLD];

/// IBM Plex Sans KR Regular.
pub const SANS_KR_REGULAR: FontAsset = asset!("fonts/IBMPlexSansKR-Regular.ttf");
/// IBM Plex Sans KR `Medium`.
pub const SANS_KR_MEDIUM: FontAsset = asset!("fonts/IBMPlexSansKR-Medium.ttf");
/// IBM Plex Sans KR `SemiBold`.
pub const SANS_KR_SEMIBOLD: FontAsset = asset!("fonts/IBMPlexSansKR-SemiBold.ttf");
/// The three vendored weights of the Korean extension.
pub const SANS_KR_FACES: [FontAsset; 3] = [SANS_KR_REGULAR, SANS_KR_MEDIUM, SANS_KR_SEMIBOLD];

/// Every locale stack, indexed by [`ui_family_index`]: Latin/default, zh-CN,
/// zh-TW, ja, ko. The regional face is the last fallback so it only supplies
/// glyphs the Latin family lacks.
pub const FAMILY_STACKS: [&str; 5] = [
    "IBM Plex Sans",
    "IBM Plex Sans, IBM Plex Sans SC",
    "IBM Plex Sans, IBM Plex Sans TC",
    "IBM Plex Sans, IBM Plex Sans JP",
    "IBM Plex Sans, IBM Plex Sans KR",
];

/// The active locale's index into [`FAMILY_STACKS`]. Reads nsh's reactive
/// locale, so a language switch relayouts text in the new regional stack.
#[must_use]
pub fn ui_family_index() -> usize {
    usize::from(family_index_for_locale(locale().as_str()))
}

/// The active locale's family stack, mounted by every type role.
#[must_use]
pub fn ui_family() -> &'static str {
    FAMILY_STACKS[ui_family_index()]
}

/// The family stack for `locale`. The theme tokens call this to hand nsh base
/// controls the same locale-aware stack.
#[must_use]
pub fn ui_family_for_locale(locale_tag: &str) -> &'static str {
    FAMILY_STACKS[usize::from(family_index_for_locale(locale_tag))]
}

fn family_index_for_locale(locale: &str) -> u8 {
    let mut parts = locale.split(['-', '_']);
    let Some(language) = parts.next() else {
        return 0;
    };
    if language.eq_ignore_ascii_case("zh") {
        let traditional = parts.any(|part| {
            part.eq_ignore_ascii_case("TW")
                || part.eq_ignore_ascii_case("HK")
                || part.eq_ignore_ascii_case("MO")
                || part.eq_ignore_ascii_case("Hant")
        });
        if traditional { 2 } else { 1 }
    } else if language.eq_ignore_ascii_case("ja") {
        3
    } else if language.eq_ignore_ascii_case("ko") {
        4
    } else {
        0
    }
}

/// Registers every vendored face once, before the first frame. The family
/// names come from the font name tables: the app's text stacks reference them
/// by those names and the locale selects which CJK face is the fallback.
pub fn register_sans_fonts() {
    for (face, data) in [
        (
            SANS_REGULAR,
            include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf").as_slice(),
        ),
        (
            SANS_MEDIUM,
            include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf").as_slice(),
        ),
        (
            SANS_SEMIBOLD,
            include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf").as_slice(),
        ),
        (
            SANS_SC_REGULAR,
            include_bytes!("../assets/fonts/IBMPlexSansSC-Regular.ttf").as_slice(),
        ),
        (
            SANS_SC_MEDIUM,
            include_bytes!("../assets/fonts/IBMPlexSansSC-Medium.ttf").as_slice(),
        ),
        (
            SANS_SC_SEMIBOLD,
            include_bytes!("../assets/fonts/IBMPlexSansSC-SemiBold.ttf").as_slice(),
        ),
        (
            SANS_TC_REGULAR,
            include_bytes!("../assets/fonts/IBMPlexSansTC-Regular.ttf").as_slice(),
        ),
        (
            SANS_TC_MEDIUM,
            include_bytes!("../assets/fonts/IBMPlexSansTC-Medium.ttf").as_slice(),
        ),
        (
            SANS_TC_SEMIBOLD,
            include_bytes!("../assets/fonts/IBMPlexSansTC-SemiBold.ttf").as_slice(),
        ),
        (
            SANS_JP_REGULAR,
            include_bytes!("../assets/fonts/IBMPlexSansJP-Regular.ttf").as_slice(),
        ),
        (
            SANS_JP_MEDIUM,
            include_bytes!("../assets/fonts/IBMPlexSansJP-Medium.ttf").as_slice(),
        ),
        (
            SANS_JP_SEMIBOLD,
            include_bytes!("../assets/fonts/IBMPlexSansJP-SemiBold.ttf").as_slice(),
        ),
        (
            SANS_KR_REGULAR,
            include_bytes!("../assets/fonts/IBMPlexSansKR-Regular.ttf").as_slice(),
        ),
        (
            SANS_KR_MEDIUM,
            include_bytes!("../assets/fonts/IBMPlexSansKR-Medium.ttf").as_slice(),
        ),
        (
            SANS_KR_SEMIBOLD,
            include_bytes!("../assets/fonts/IBMPlexSansKR-SemiBold.ttf").as_slice(),
        ),
    ] {
        let face_name = face.family;
        spawn(async move {
            match register_font(data.to_vec()).await {
                Ok(family) => tracing::info!("riff: registered font family {family:?}"),
                Err(e) => tracing::warn!("riff: registering the vendored font {face_name}: {e}"),
            }
        });
    }
}

/// IBM Plex Sans Regular, the body weight.
pub const WEIGHT_REGULAR: FontWeight = FontWeight::NORMAL;
/// IBM Plex Sans `Medium`, the weight the egui store maps buttons and row labels to.
pub const WEIGHT_MEDIUM: FontWeight = FontWeight::MEDIUM;
/// IBM Plex Sans `SemiBold`, the weight of section headers, screen titles and the
/// hero title — and the wordmark, so it is the heaviest face shipped.
pub const WEIGHT_SEMIBOLD: FontWeight = FontWeight::SEMIBOLD;
