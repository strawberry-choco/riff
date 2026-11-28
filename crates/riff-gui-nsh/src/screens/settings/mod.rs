//! The Settings screen: the five pages the egui `ui/settings.rs` shipped —
//! Library, Playback, Appearance, Advanced and About — each control writing
//! the same session field or backend lever it wrote there, so the pump's
//! frame-end diff-commit lands it in the Application Store.
//!
//! The screen is a view mode of the shell: the titlebar's Settings control
//! opens it, Back returns to the Library view. The rail is page navigation
//! only, the page header names the page and carries Back, and the page body
//! is a column of headed cards on a bounded content column — a setting reads
//! as a label, its explanation, and the control that owns it, never as a
//! bare row on the window's background.

pub mod about;
pub mod advanced;
pub mod appearance;
pub mod library;
pub mod playback;

use std::borrow::Cow;

use nsh_core::Checked;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::ViewMode;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::SettingsPage;
use crate::theme::Palette;
use crate::theme::fonts::{INTER_FAMILY, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};
use crate::theme::icons::{Icon, icon};
use crate::theme::tokens;

/// The screen: the page list beside the selected page.
pub fn screen(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_1()
        .flex_row()
        .test_id("settings")
        .bg(move || palette.get().surface_row)
        .child(nav(state))
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .p(px(tokens::SPACE_XXL))
                .test_id("settings-page")
                // The row is load-bearing: it is what lets the fixed-width
                // column shrink on a narrow window, which a column child
                // cannot do on its own cross axis.
                .child(
                    view().flex_row().child(
                        view()
                            .w(px(tokens::SETTINGS_COLUMN_W))
                            .flex_shrink(1.0)
                            .flex_col()
                            .gap(px(tokens::SPACE_XXL))
                            .child(header(model, state))
                            .child(dynamic(move || {
                                // Rebuild on a session change so a toggle
                                // flips its own row without a page-local
                                // signal; typing in a field writes only
                                // that field's draft, so the rebuild never
                                // interrupts it.
                                let _ = state.settings.get();
                                let _ = state.library_paths.get();
                                page(model, state)
                            })),
                    ),
                ),
        )
}

/// The page's title, its one-line context, and Back.
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_start()
        .gap(px(tokens::SPACE_LG))
        .test_id("settings-header")
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(move || state.settings_page.get().label().to_owned())
                        .text_xl()
                        .font_family(INTER_FAMILY)
                        .font_weight(WEIGHT_SEMIBOLD)
                        .text_color(move || palette.get().ink)
                        .test_id("settings-title"),
                )
                .child(
                    text(move || blurb(state.settings_page.get()).to_owned())
                        .text_xs()
                        .text_color(move || palette.get().ink_3),
                ),
        )
        .child(
            view()
                .on_press(move || close(model, state))
                .test_id("settings-back")
                .label("Back to the library")
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::ArrowLeft, tokens::TEXT_SM, move || {
                    palette.get().ink_2
                }))
                .child(
                    text("Back")
                        .text_sm()
                        .text_color(move || palette.get().ink_2),
                ),
        )
}

/// What the page is for, one line under its title.
fn blurb(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Library => "The folders riff indexes, and what it reads out of them.",
        SettingsPage::Playback => "How tracks are leveled as they play.",
        SettingsPage::Appearance => "Theme and motion, applied to the whole window at once.",
        SettingsPage::Advanced => "Background work, the thumbnail cache, and library-wide passes.",
        SettingsPage::About => "This build of riff, and what it reads from your machine.",
    }
}

/// The page list: a rail that navigates, and nothing else.
fn nav(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::COLUMN_MIN_W))
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_LG))
        .border_r(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .bg(move || palette.get().surface)
        .test_id("settings-nav")
        .child(
            text("SETTINGS")
                .text_xs()
                .font_weight(WEIGHT_MEDIUM)
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_SM))
                .text_color(move || palette.get().ink_3),
        )
        .children(SettingsPage::ALL.iter().map(|page| nav_row(state, *page)))
}

/// One rail row: its glyph, its name, and the selected band.
fn nav_row(state: UiState, page: SettingsPage) -> impl IntoElement {
    let palette = state.palette;
    let active = move || state.settings_page.get() == page;
    view()
        .on_press(move || state.settings_page.set(page))
        .test_id(&format!("settings-page-{}", page.label().to_lowercase()))
        .label(page.label())
        .accessibility_state(move || AccessibilityState {
            selected: active(),
            ..AccessibilityState::default()
        })
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || {
            if active() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(page_icon(page), Icon::ICON_SIZE, move || {
            if active() {
                palette.get().ink
            } else {
                palette.get().ink_2
            }
        }))
        .child(text(page.label()).text_sm().text_color(move || {
            if active() {
                palette.get().ink
            } else {
                palette.get().ink_2
            }
        }))
}

/// The glyph each page's rail row carries.
fn page_icon(page: SettingsPage) -> Icon {
    match page {
        SettingsPage::Library => Icon::Library,
        SettingsPage::Playback => Icon::VolumeHigh,
        SettingsPage::Appearance => Icon::Sun,
        SettingsPage::Advanced => Icon::Settings,
        SettingsPage::About => Icon::Disc,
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
    }
}

/// Open the Settings view, mirrored to the nav signal.
pub fn open(model: Stored<UiModel>, state: UiState) {
    let nav = state.nav;
    let mut view = nav.get();
    model.with(|m| {
        m.rt.library.lock_or_recover().view_mode = ViewMode::Settings;
    });
    view.view_mode = ViewMode::Settings;
    nav.set(view);
    state.clear_confirm.set(false);
    state.settings_status.set(None);
}

/// Close: back to the Library view.
pub fn close(model: Stored<UiModel>, state: UiState) {
    let nav = state.nav;
    let mut view = nav.get();
    model.with(|m| {
        m.rt.library.lock_or_recover().view_mode = ViewMode::Library;
    });
    view.view_mode = ViewMode::Library;
    nav.set(view);
    state.clear_confirm.set(false);
}

// --- Shared controls -------------------------------------------------------

/// A headed card: the group's name over its rows, hairlines between them.
pub(crate) fn section(
    state: UiState,
    id: &'static str,
    title: &'static str,
    children: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    let palette = state.palette;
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
                .text_xs()
                .font_weight(WEIGHT_MEDIUM)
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
    label: &'static str,
    detail: &'static str,
    control: impl IntoElement,
) -> impl IntoElement {
    let palette = state.palette;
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
                .child(text(label).text_sm().text_color(move || palette.get().ink))
                .children((!detail.is_empty()).then(|| {
                    text(detail)
                        .text_xs()
                        .text_color(move || palette.get().ink_3)
                })),
        )
        .child(control)
}

/// A read-only setting: a name on the left, its value on the right.
pub(crate) fn value_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    value: &'static str,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            text(label)
                .flex_1()
                .text_sm()
                .text_color(move || palette.get().ink),
        )
        .child(
            text(value)
                .text_sm()
                .text_color(move || palette.get().ink_2),
        )
}

/// A boolean row: [`setting_row`] with a [`switch`] as its control.
pub(crate) fn toggle_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    detail: &'static str,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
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
/// the target rather than the knob alone.
pub(crate) fn switch(
    state: UiState,
    id: Cow<'static, str>,
    label: &'static str,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .on_press(move || on_change(!checked()))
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
        .bg(move || {
            if checked() {
                palette.get().brand_primary
            } else {
                palette.get().surface_3
            }
        })
        .child(if checked() {
            view().flex_1().into_element()
        } else {
            knob(palette, checked)
        })
        .child(if checked() {
            knob(palette, checked)
        } else {
            view().flex_1().into_element()
        })
}

/// The switch's knob: dark on the brand fill, muted ink on the empty track.
fn knob(palette: Signal<Palette>, checked: impl Fn() -> bool + 'static) -> AnyElement {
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
        .into_element()
}

/// A plain action button: hairline outline, secondary ink.
pub(crate) fn action_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button(state, id, label, ButtonKind::Secondary, on_press)
}

/// The page's primary action: the brand fill, ink reversed out of it.
pub(crate) fn primary_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button(state, id, label, ButtonKind::Primary, on_press)
}

/// A destructive action: the error ink on the same hairline box, so the
/// weight is in the colour and never in a louder fill.
pub(crate) fn danger_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    button(state, id, label, ButtonKind::Danger, on_press)
}

/// The three button weights a settings control takes.
#[derive(Debug, Clone, Copy)]
enum ButtonKind {
    Secondary,
    Primary,
    Danger,
}

fn button(
    state: UiState,
    id: &'static str,
    label: &'static str,
    kind: ButtonKind,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let base = view()
        .on_press(on_press)
        .test_id(id)
        .label(label)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .child(text(label).text_sm().text_color(move || match kind {
            ButtonKind::Primary => palette.get().on_brand,
            ButtonKind::Danger => palette.get().error,
            ButtonKind::Secondary => palette.get().ink_2,
        }));
    match kind {
        ButtonKind::Primary => base.bg(move || palette.get().brand_primary),
        ButtonKind::Secondary | ButtonKind::Danger => base
            .border(px(tokens::BORDER_HAIRLINE))
            .border_color(move || match kind {
                ButtonKind::Danger => palette.get().line,
                _ => palette.get().border,
            })
            .hover(|s| s.bg(move || palette.get().row_hover)),
    }
}

/// A choice row: the current value and its alternatives, each a segment of
/// one control, so the row reads as a single three-way switch.
pub(crate) fn choice_row(
    state: UiState,
    id: &'static str,
    label: &'static str,
    choices: impl IntoIterator<Item = (&'static str, bool, Box<dyn Fn()>)>,
) -> impl IntoElement {
    let palette = state.palette;
    let mut segments = view()
        .flex_row()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2);
    for (text_label, selected, on_press) in choices {
        segments = segments.child(
            view()
                .on_press(on_press)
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
                .bg(move || {
                    if selected {
                        palette.get().surface_3
                    } else {
                        transparent_black()
                    }
                })
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(text(text_label).text_sm().text_color(move || {
                    if selected {
                        palette.get().ink
                    } else {
                        palette.get().ink_2
                    }
                })),
        );
    }
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(text(label).text_sm().text_color(move || palette.get().ink))
        .child(view().flex_row().child(segments))
}

/// The page's status line, when one stands.
pub(crate) fn status_line(state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(status) = state.settings_status.get() else {
        return view().into_element();
    };
    text(move || status.clone())
        .text_xs()
        .text_color(move || palette.get().ink_2)
        .test_id("settings-status")
        .into_element()
}
