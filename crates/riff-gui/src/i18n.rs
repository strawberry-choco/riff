//! Translation rendering for the frontend: typed keys in, the active locale's
//! text out.
//!
//! The dictionaries and locale plumbing live in `riff-i18n`, which only this
//! crate may import. Screens call [`tr`] (or [`tr_args`]) with a typed
//! [`Key`] from
//! `riff_backend::domain::messages`; no raw string literal can reach the
//! translation lookup.

use std::fmt::Display;

use riff_backend::domain::messages::{DetailMessage, Key};
use riff_gui_theme::Variant;

pub use riff_i18n::{Language, language_locale, languages, locale_keys, locales, translations};

/// Apply `tag` to the running engine and align the nsh base theme's font stack
/// and colors with the resulting locale and `variant`. The Latin family stays
/// `IBM Plex Sans`; a CJK locale appends its regional extension so Han shapes
/// match the interface language, and a High Contrast variant hands the base
/// controls the High Contrast token set.
///
/// Type roles read nsh's reactive locale directly; the token update is for
/// `nsh_base` controls that use the default font or the theme colors.
///
/// **Engine thread only**, like nsh's own locale call.
pub fn apply_language(tag: &str, variant: Variant) {
    riff_i18n::apply_language(tag);
    let active = language_locale(tag).map_or_else(
        || {
            nsh_core::element::locale_settings()
                .languages
                .first()
                .as_str()
                .to_owned()
        },
        |locale| locale.as_str().to_owned(),
    );
    nsh_core::element::set_tokens(riff_gui_theme::theme_tokens_for_variant(variant, &active));
}

/// Align the `nsh_base` token set — font stack and colors — with the active
/// appearance `variant`, keeping the running locale's font stack.
///
/// Called when the appearance effect resolves a choice, so menus, dialogs
/// and toasts painted by `nsh_base` follow the High Contrast variants along
/// with the riff palette signal. **Engine thread only.**
pub fn apply_appearance(variant: Variant) {
    let active = nsh_core::element::locale().as_str().to_owned();
    nsh_core::element::set_tokens(riff_gui_theme::theme_tokens_for_variant(variant, &active));
}

/// Render `key` in the app's active locale through nsh's `t!` macro.
///
/// Reading this inside a render subscribes to the active locale and the
/// translations, so a locale change re-renders the view.
#[must_use]
pub fn tr(key: impl Into<Key>) -> String {
    nsh_core::t!(key.into().as_str())
}

/// Render `key` with its `%{name}` arguments through nsh's lookup.
///
/// Uses the same reactive locale lookup and fallback chain as [`tr`].
#[must_use]
pub fn tr_args(key: impl Into<Key>, args: &[(&'static str, String)]) -> String {
    let key = key.into();
    let args: Vec<(&str, &dyn Display)> = args
        .iter()
        .map(|(name, value)| (*name, value as &dyn Display))
        .collect();
    nsh_core::i18n::translate(key.as_str(), None, &args)
}

/// Render a plural-family `key` in the app's active locale.
///
/// The count picks the ICU cardinal category (`zero`, `one`, `two`, `few`,
/// `many`, `other`) in the active language; `%{count}` is supplied
/// automatically alongside `args`. Reading this inside a render subscribes
/// to the active locale like [`tr`], so a language change re-renders the
/// text.
#[must_use]
pub fn tr_plural(key: impl Into<Key>, count: u64, args: &[(&'static str, String)]) -> String {
    riff_i18n::plural(key.into().as_str(), count, args)
}

/// Render one keyed error sentence with its opaque third-party detail.
///
/// The key's text supplies the wording in the active locale; `detail` is a
/// decoder's, the filesystem's or the OS's own text and is inserted
/// untranslated. A key without a `%{detail}` placeholder renders its text
/// alone, and an empty detail passes no placeholder argument.
#[must_use]
pub fn error_text(error: &DetailMessage) -> String {
    if error.detail.is_empty() {
        tr(error.key)
    } else {
        tr_args(error.key, &[("detail", error.detail.clone())])
    }
}

/// Render `key` in an explicit locale from the compiled dictionaries.
///
/// Unlike [`tr`]/[`tr_args`], this never reads the engine's ambient-locale
/// signal, so unit tests without a reactive runtime can assert the English
/// dictionary text a key resolves to. Production call sites use [`tr`].
#[cfg(test)]
#[must_use]
pub(crate) fn tr_in(locale: &str, key: impl Into<Key>, args: &[(&'static str, String)]) -> String {
    translations().translate(locale, key.into().as_str(), args)
}

/// [`tr_plural`] in an explicit locale from the compiled dictionaries.
///
/// Like [`tr_in`], this is a test seam for assertions with no reactive
/// runtime.
#[cfg(test)]
#[must_use]
pub(crate) fn tr_plural_in(
    locale: &str,
    key: impl Into<Key>,
    count: u64,
    args: &[(&'static str, String)],
) -> String {
    riff_i18n::plural_in(locale, key.into().as_str(), count, args)
}
