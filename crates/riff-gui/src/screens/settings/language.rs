//! The Language page: follow the operating system, or one row per compiled
//! locale. Choosing a row stores the preference and applies it to the engine
//! at once; the shell, the Settings text and the tray follow the new locale.

use nsh_core::platform::Locale;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::messages::SettingsKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::{Language, apply_language, language_locale, languages, tr};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use super::section;

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let mut rows = vec![follow_system_row(model, state)];
    for language in languages() {
        rows.push(language_row(model, state, language));
    }
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-language")
        .child(section(
            state,
            "settings-language-rows",
            SettingsKey::LanguageSection,
            rows,
        ))
        .into_element()
}

/// The stored tag as the session carries it, subscribed to the Settings
/// refresh and the page's own write revision so the ring repaints on both.
fn stored_language(model: Stored<UiModel>, state: UiState) -> String {
    let _ = state.settings.get();
    let _ = state.language_revision.get();
    model.with(|m| m.rt.library.lock_or_recover().ui_flags.language.clone())
}

/// Persist the tag (empty for follow-the-system) and apply it.
fn choose(model: Stored<UiModel>, state: UiState, tag: &str) {
    model.with(|m| {
        let mut session = m.rt.library.lock_or_recover();
        tag.clone_into(&mut session.ui_flags.language);
    });
    state
        .language_revision
        .update(|revision| *revision = revision.wrapping_add(1));
    apply_language(
        tag,
        riff_gui_model::appearance_variant(state.appearance.get_untracked()),
    );
}

fn follow_system_row(model: Stored<UiModel>, state: UiState) -> AnyElement {
    radio_row(
        state,
        "settings-language-follow-system",
        tr(SettingsKey::LanguageFollowSystem),
        move || language_locale(&stored_language(model, state)).is_none(),
        move || choose(model, state, ""),
    )
}

fn language_row(model: Stored<UiModel>, state: UiState, language: Language) -> AnyElement {
    let tag = language.tag;
    let row_locale = Locale::parse(&tag);
    let selected = move || {
        row_locale.is_some() && language_locale(&stored_language(model, state)) == row_locale
    };
    radio_row(
        state,
        &format!("settings-language-{tag}"),
        language.name,
        selected,
        move || choose(model, state, &tag),
    )
}

fn radio_row(
    state: UiState,
    test_id: &str,
    label: String,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let palette = state.palette;
    tab_ring(
        view()
            .on_press(on_press)
            .test_id(test_id)
            .label(label.clone())
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                ..AccessibilityState::default()
            })
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_MD))
            .rounded(px(tokens::RADIUS_XS))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                view()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .w(px(tokens::RADIO_D))
                    .h(px(tokens::RADIO_D))
                    .rounded(px(tokens::RADIUS_FULL))
                    .border(px(tokens::BORDER_HAIRLINE))
                    .border_color(move || {
                        if selected() {
                            palette.get().brand_ink
                        } else {
                            palette.get().border
                        }
                    })
                    .transition_default()
                    .child(
                        view()
                            .w(px(tokens::RADIO_DOT))
                            .h(px(tokens::RADIO_DOT))
                            .rounded(px(tokens::RADIUS_FULL))
                            .bg(move || {
                                if selected() {
                                    palette.get().brand_ink
                                } else {
                                    transparent_black()
                                }
                            })
                            .transition_default(),
                    ),
            )
            .child(
                text(label)
                    .role_body()
                    .text_color(move || palette.get().ink),
            ),
        palette,
    )
    .into_element()
}
