//! The Settings screen: Library, Playback, Appearance, Advanced, About and
//! Language, each control writing the same session field or backend lever it
//! wrote there, so the pump's frame-end diff-commit lands it in the
//! Application Store.
//!
//! Settings is the fifth left tool tab: its six pages live as rows in the
//! left pane, and the stage shows the selected page under its title and
//! blurb with no Back control. The page body is a column of headed cards
//! across the page's width — a setting reads as a label, its explanation,
//! and the control that owns it, never as a bare row on the window's
//! background.

pub mod about;
pub mod advanced;
pub mod appearance;
pub mod language;
pub mod library;
pub mod playback;

use std::borrow::Cow;

use nsh_core::Checked;
use nsh_core::prelude::*;
use riff_backend::domain::messages::{Key, SettingsKey};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{Density, Weight};
use riff_gui_model::i18n::tr;
use riff_gui_model::{LeftTab, SettingsPage};
use riff_gui_theme::Palette;
use riff_gui_theme::icons::Icon;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The screen: the selected page under its title and blurb.
pub fn screen(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_1()
        .flex_col()
        .test_id("settings")
        .bg(move || palette.get().surface_row)
        .child(
            scroll().flex_1().flex_col().child(
                // The reading measure: the page keeps its padding but never
                // grows past a line length that stays readable, and the
                // remaining stage width splits evenly around it.
                view().w_full().flex_row().justify_center().child(
                    view()
                        .w_full()
                        .max_w(px(tokens::SETTINGS_PAGE_MAX_W))
                        .flex_col()
                        .gap(px(tokens::SPACE_XXL))
                        .p(px(tokens::SPACE_XXL))
                        .test_id("settings-page")
                        .child(header(state))
                        .child(dynamic(move || {
                            // Rebuild on a session change so a toggle flips
                            // its own row without a page-local signal; typing
                            // in a field writes only that field's draft, so
                            // the rebuild never interrupts it.
                            let _ = state.settings.get();
                            let _ = state.library_paths.get();
                            page(model, state)
                        })),
                ),
            ),
        )
}

/// The page's title and its one-line context.
fn header(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("settings-header")
        .child(
            text(move || tr(state.settings_page.get().label()))
                .role_headline()
                .text_color(move || palette.get().ink)
                .test_id("settings-title"),
        )
        .child(
            text(move || tr(blurb(state.settings_page.get())))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// What the page is for, one line under its title.
fn blurb(page: SettingsPage) -> SettingsKey {
    match page {
        SettingsPage::Library => SettingsKey::BlurbLibrary,
        SettingsPage::Playback => SettingsKey::BlurbPlayback,
        SettingsPage::Appearance => SettingsKey::BlurbAppearance,
        SettingsPage::Advanced => SettingsKey::BlurbAdvanced,
        SettingsPage::About => SettingsKey::BlurbAbout,
        SettingsPage::Language => SettingsKey::BlurbLanguage,
    }
}

/// The glyph each Settings page row carries.
pub(crate) fn page_icon(page: SettingsPage) -> Icon {
    match page {
        SettingsPage::Library => Icon::Library,
        SettingsPage::Playback => Icon::VolumeHigh,
        SettingsPage::Appearance => Icon::Sun,
        SettingsPage::Advanced => Icon::Settings,
        SettingsPage::About => Icon::Disc,
        SettingsPage::Language => Icon::Globe,
    }
}

/// The selected page.
fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    match state.settings_page.get() {
        SettingsPage::Library => library::page(model, state),
        SettingsPage::Playback => playback::page(model, state),
        SettingsPage::Appearance => appearance::page(model, state),
        SettingsPage::Advanced => advanced::page(model, state),
        SettingsPage::About => about::page(state),
        SettingsPage::Language => language::page(model, state),
    }
}

/// Clear the page-local transient state when Settings is entered or left:
/// an armed Clear library band and a stale status line belong to one visit
/// and never survive a tab switch. Shared by the rail, the Escape return
/// and the explicit Settings openers.
pub(crate) fn entered(state: UiState) {
    state.clear_confirm.set(false);
    state.settings_status.set(None);
    state.library_locate_row.set(None);
    state
        .library_locate_candidates
        .set(std::sync::Arc::from([]));
    state.library_relocation.set(None);
    state.library_diagnostics.set(None);
}

/// Open the Settings tab on its remembered page, its pane open and the
/// session's view mode synchronized with the active tab.
pub fn open(model: Stored<UiModel>, state: UiState) {
    let _ = crate::shell::tool_tabs::open_settings(model, state, None);
}

/// The keyboard's Settings arm: open and land the traversal cursor on the
/// first page row once the pane is on screen.
pub fn open_keyboard(model: Stored<UiModel>, state: UiState) {
    if crate::shell::tool_tabs::open_settings(model, state, None) {
        state
            .focus_request
            .set(Some(riff_gui_bridge::state::FocusRequest::Sidebar(0)));
    }
}

/// Open Settings on the Library page — the one place a folder is added. The
/// picker's error fallback, the library empty states and the Duplicates
/// no-folder action share this target.
pub fn open_library(model: Stored<UiModel>, state: UiState) {
    let _ = crate::shell::tool_tabs::open_settings(model, state, Some(SettingsPage::Library));
}

// --- Shared controls -------------------------------------------------------

/// A headed card: the group's name over its rows, hairlines between them.
pub(crate) fn section(
    state: UiState,
    id: &'static str,
    title: impl Into<Key>,
    children: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    let palette = state.palette;
    let title = tr(title);
    let mut body = view()
        .flex_col()
        .px(px(tokens::SPACE_XL))
        .pb(px(tokens::SPACE_SM));
    let mut first = true;
    for child in children {
        if !first {
            body = body.child(divider(palette));
        }
        first = false;
        body = body.child(child);
    }
    view()
        .flex_col()
        .test_id(id)
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .bg(move || palette.get().surface)
        .child(
            text(title)
                .role_label_strong()
                .text_color(move || palette.get().ink_3)
                .px(px(tokens::SPACE_XL))
                .pt(px(tokens::SPACE_LG))
                .pb(px(tokens::SPACE_SM))
                .test_id("settings-heading"),
        )
        .child(body)
}

/// The hairline a card draws between two rows.
fn divider(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .h(px(tokens::BORDER_HAIRLINE))
        .bg(move || palette.get().line)
}

/// A setting: its name and explanation on the left, its control on the right.
pub(crate) fn setting_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    detail: impl Into<Key>,
    control: impl IntoElement,
) -> impl IntoElement {
    let palette = state.palette;
    let label = tr(label);
    let detail = tr(detail);
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(label)
                        .role_body()
                        .text_color(move || palette.get().ink),
                )
                .children((!detail.is_empty()).then(|| {
                    text(detail)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                })),
        )
        .child(control)
}

/// A read-only setting: a name on the left, its value on the right.
pub(crate) fn value_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    value: impl Into<String>,
) -> impl IntoElement {
    let palette = state.palette;
    let label = tr(label);
    let value: String = value.into();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            text(label)
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(
            text(value)
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
}

/// A boolean row: [`setting_row`] with a [`switch`] as its control.
pub(crate) fn toggle_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    detail: impl Into<Key>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let label: Key = label.into();
    let detail: Key = detail.into();
    setting_row(
        state,
        id,
        label,
        detail,
        switch(
            state,
            Cow::Owned(format!("{id}-toggle")),
            label,
            checked,
            on_change,
        ),
    )
}

/// The switch: a track with a knob that sits right when on, left when off.
/// A press anywhere on the track writes the inverse, so the whole pill is
/// the target rather than the knob alone. The track is 32 x 18, so its hit
/// slop grows the pointer target to [`tokens::POINTER_TARGET_MIN`] in both
/// directions while the pill keeps its drawn size.
pub(crate) fn switch(
    state: UiState,
    id: Cow<'static, str>,
    label: impl Into<Key>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let label = tr(label);
    let side_slop = (tokens::POINTER_TARGET_MIN - tokens::SWITCH_W) / 2.0;
    let vertical_slop = (tokens::POINTER_TARGET_MIN - tokens::SWITCH_H) / 2.0;
    view()
        .on_press(move || on_change(!checked()))
        .hit_slop(EdgeInsets {
            top: px(vertical_slop),
            right: px(side_slop),
            bottom: px(vertical_slop),
            left: px(side_slop),
        })
        .test_id(id.as_ref())
        .label(label)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if checked() {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .flex_row()
        .items_center()
        .flex_shrink(0.0)
        .w(px(tokens::SWITCH_W))
        .h(px(tokens::SWITCH_H))
        .p(px(tokens::SWITCH_INSET))
        .rounded(px(tokens::RADIUS_FULL))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || {
            if checked() {
                palette.get().brand_primary
            } else {
                palette.get().border
            }
        })
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
        .bg(move || {
            if checked() {
                palette.get().brand_primary
            } else {
                palette.get().surface_3
            }
        })
        .transition_default()
        .child(knob(palette, checked))
        .child(view().flex_1())
}

/// The switch's knob: dark on the brand fill, muted ink on the empty track.
/// It keeps its layout seat at the track's left edge and crosses the
/// [`tokens::SWITCH_TRAVEL`] to the on seat by transform, so the travel is
/// one animated property and never moves the track's own geometry.
fn knob(palette: Signal<Palette>, checked: impl Fn() -> bool + Copy + 'static) -> AnyElement {
    view()
        .flex_shrink(0.0)
        .w(px(tokens::SWITCH_KNOB))
        .h(px(tokens::SWITCH_KNOB))
        .rounded(px(tokens::RADIUS_FULL))
        .bg(move || {
            if checked() {
                palette.get().on_brand
            } else {
                palette.get().ink_2
            }
        })
        .translate_x(px(if checked() {
            tokens::SWITCH_TRAVEL
        } else {
            0.0
        }))
        .transition_default()
        .into_element()
}

/// A plain action button: hairline outline, secondary ink.
pub(crate) fn action_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    riff_gui_components::button::text(
        state.palette,
        id,
        label.clone(),
        label,
        Weight::Secondary,
        Density::Standard,
        on_press,
    )
}

/// The page's primary action: the brand fill, ink reversed out of it.
pub(crate) fn primary_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    riff_gui_components::button::text(
        state.palette,
        id,
        label.clone(),
        label,
        Weight::Primary,
        Density::Standard,
        on_press,
    )
}

/// A destructive action: the error ink on the same hairline box, so the
/// weight is in the colour and never in a louder fill.
pub(crate) fn danger_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    riff_gui_components::button::text(
        state.palette,
        id,
        label.clone(),
        label,
        Weight::Danger,
        Density::Standard,
        on_press,
    )
}

/// One segment of a choice row: its stable test-id slug, its keyed label,
/// whether it is the standing choice, and the press that writes it.
pub(crate) struct Choice {
    id: &'static str,
    label: Key,
    selected: bool,
    on_press: Box<dyn Fn()>,
}

impl Choice {
    /// Build one choice segment.
    pub(crate) fn new(
        id: &'static str,
        label: impl Into<Key>,
        selected: bool,
        on_press: impl Fn() + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            selected,
            on_press: Box::new(on_press),
        }
    }
}

/// A choice row: the current value and its alternatives, each a segment of
/// one control, so the row reads as a single three-way switch.
pub(crate) fn choice_row(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    choices: impl IntoIterator<Item = Choice>,
) -> impl IntoElement {
    let palette = state.palette;
    let label = tr(label);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            text(label)
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(view().flex_row().child(choice_segments(state, id, choices)))
}

/// A choice row with its explanatory line: the label over the detail, the
/// segment strip under both — the card row a choice takes when the choice
/// needs its caption spelled out (the Background load profile's promise
/// that playback is never limited).
pub(crate) fn choice_card(
    state: UiState,
    id: &'static str,
    label: impl Into<Key>,
    detail: impl Into<Key>,
    choices: impl IntoIterator<Item = Choice>,
) -> impl IntoElement {
    let palette = state.palette;
    let label = tr(label);
    let detail = tr(detail);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(label)
                        .role_body()
                        .text_color(move || palette.get().ink),
                )
                .child(
                    text(detail)
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                ),
        )
        .child(view().flex_row().child(choice_segments(state, id, choices)))
}

/// The segment strip the choice rows render: one segment per choice, the
/// selected one bordered and filled, each segment's press writing its own
/// choice. The strip's testIDs are `{id}-{choice-id}-segment`; the choice id
/// is stable and never derived from the translated label.
fn choice_segments(
    state: UiState,
    id: &'static str,
    choices: impl IntoIterator<Item = Choice>,
) -> impl IntoElement {
    let palette = state.palette;
    let mut segments = view()
        .flex_row()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2);
    for choice in choices {
        let label = tr(choice.label);
        let selected = choice.selected;
        segments = segments.child(
            view()
                .on_press(choice.on_press)
                .test_id(&format!("{id}-{}-segment", choice.id))
                .label(label.clone())
                .px(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_XS))
                .border(px(tokens::BORDER_HAIRLINE))
                .border_color(move || {
                    if selected {
                        palette.get().border
                    } else {
                        transparent_black()
                    }
                })
                .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
                .bg(move || {
                    if selected {
                        palette.get().surface_3
                    } else {
                        transparent_black()
                    }
                })
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(text(label).role_body().text_color(move || {
                    if selected {
                        palette.get().ink
                    } else {
                        palette.get().ink_2
                    }
                })),
        );
    }
    segments
}

/// A status line: one message in the muted ink under its card or page, with
/// the id its site gives it.
pub(crate) fn status_line(
    palette: Signal<Palette>,
    message: Option<String>,
    id: &'static str,
) -> AnyElement {
    let Some(message) = message else {
        return view().into_element();
    };
    text(message)
        .role_label()
        .text_color(move || palette.get().ink_2)
        .test_id(id)
        .into_element()
}

/// Escape leaves Settings for the previously active navigation tab without
/// changing the pane's folded state (after the clear band's own layer has
/// had its chance).
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if state.left_tab.get_untracked() != LeftTab::Settings {
        return false;
    }
    crate::shell::tool_tabs::leave_settings(model, state);
    true
}
