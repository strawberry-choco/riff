//! The Settings screen: the five pages the egui `ui/settings.rs` shipped —
//! Library, Playback, Appearance, Advanced and About — each control writing
//! the same session field or backend lever it wrote there, so the pump's
//! frame-end diff-commit lands it in the Application Store.
//!
//! The screen is a view mode of the shell: the titlebar's Settings control
//! opens it, Back returns to the Library view. The rail is page navigation
//! only, the page header names the page and carries Back, and the page body
//! is a column of headed cards across the page's width — a setting reads as
//! a label, its explanation, and the control that owns it, never as a bare
//! row on the window's background.

pub mod about;
pub mod advanced;
pub mod appearance;
pub mod library;
pub mod playback;

use std::borrow::Cow;

use nsh_core::Checked;
use nsh_core::prelude::*;
use riff_backend::app::state::ViewMode;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::SettingsPage;
use crate::shell::tab_ring;
use crate::theme::Palette;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The screen: the page list beside the selected page.
pub fn screen(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let rail_first = element_ref();
    view()
        .flex_1()
        .flex_row()
        .test_id("settings")
        .bg(move || palette.get().surface_row)
        .child(nav(state, rail_first))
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
                        .child(header(model, state))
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
                        .role_headline()
                        .text_color(move || palette.get().ink)
                        .test_id("settings-title"),
                )
                .child(
                    text(move || blurb(state.settings_page.get()).to_owned())
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                ),
        )
        .child(tab_ring(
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
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::ArrowLeft, tokens::ICON_INLINE, move || {
                    palette.get().ink_2
                }))
                .child(
                    text("Back")
                        .role_body()
                        .text_color(move || palette.get().ink_2),
                ),
            palette,
        ))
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
fn nav(state: UiState, first: ElementRef) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::SETTINGS_RAIL_W))
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_LG))
        .border_r(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .bg(move || palette.get().surface)
        .test_id("settings-nav")
        .child(
            text("SETTINGS")
                .role_label_strong()
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_SM))
                .text_color(move || palette.get().ink_3),
        )
        .children(
            SettingsPage::ALL
                .iter()
                .enumerate()
                .map(|(at, page)| nav_row(state, *page, (at == 0).then_some(first))),
        )
}

/// One rail row: its glyph, its name, and the selected band.
fn nav_row(state: UiState, page: SettingsPage, first_ref: Option<ElementRef>) -> impl IntoElement {
    let palette = state.palette;
    let active = move || state.settings_page.get() == page;
    let element = view()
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
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(page_icon(page), tokens::ICON_INLINE, move || {
            if active() {
                palette.get().ink
            } else {
                palette.get().ink_2
            }
        }))
        .child(text(page.label()).role_body().text_color(move || {
            if active() {
                palette.get().ink
            } else {
                palette.get().ink_2
            }
        }));
    let element = if let Some(first_ref) = first_ref {
        // The keyboard opener's arm: the first row consumes the request on
        // its first layout, when its node exists, and moves the platform
        // focus there. A pointer open never ticks the clock.
        element
            .element_ref(&first_ref)
            .on_layout(move |_: &Bounds<Points>| {
                if state.settings_focus.get_untracked() != 0 {
                    state.settings_focus.set(0);
                    first_ref.focus();
                }
            })
    } else {
        element
    };
    tab_ring(element, palette)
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

/// Open the Settings view, mirrored to the nav signal. From the keyboard
/// (`actions::chrome`'s Settings slot) the opener also arms the rail's
/// focus; a pointer press opens with no arm, so the click's own focus is
/// not overridden.
pub fn open(model: Stored<UiModel>, state: UiState) {
    crate::bridge::runtime::set_view_mode(model, state, ViewMode::Settings);
    state.clear_confirm.set(false);
    state.settings_status.set(None);
}

/// The keyboard's Settings arm: open and move the focus to the rail's first
/// row once the surface is on screen.
pub fn open_keyboard(model: Stored<UiModel>, state: UiState) {
    open(model, state);
    state
        .settings_focus
        .update(|clock| *clock = clock.wrapping_add(1));
}

/// Open Settings on the Library page — the one place a folder is added. The
/// picker's error fallback and the library empty states share this target.
pub fn open_library(model: Stored<UiModel>, state: UiState) {
    open(model, state);
    state.settings_page.set(SettingsPage::Library);
}

/// Close: back to the Library view.
pub fn close(model: Stored<UiModel>, state: UiState) {
    crate::bridge::runtime::set_view_mode(model, state, ViewMode::Library);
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
/// the target rather than the knob alone. The track is 32 x 18, so its hit
/// slop grows the pointer target to [`tokens::POINTER_TARGET_MIN`] in both
/// directions while the pill keeps its drawn size.
pub(crate) fn switch(
    state: UiState,
    id: Cow<'static, str>,
    label: &'static str,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let palette = state.palette;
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
        .child(text(label).role_body().text_color(move || match kind {
            ButtonKind::Primary => palette.get().on_brand,
            ButtonKind::Danger => palette.get().error,
            ButtonKind::Secondary => palette.get().ink_2,
        }));
    let element = match kind {
        ButtonKind::Primary => base.bg(move || palette.get().brand_primary),
        ButtonKind::Secondary | ButtonKind::Danger => base
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover)),
    };
    // One ring for every weight: the Tab helper reserves the hairline (a
    // transparent border at rest, so focus never shifts geometry), and the
    // outlined weights repaint that rest border in their own colour. The
    // focus state's colour still wins while the core holds focus.
    let element = crate::shell::tab_ring(element, palette);
    match kind {
        ButtonKind::Primary => element,
        ButtonKind::Secondary | ButtonKind::Danger => element.border_color(move || match kind {
            ButtonKind::Danger => palette.get().line,
            _ => palette.get().border,
        }),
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
                .test_id(&format!("{id}-{}-segment", text_label.to_lowercase()))
                .label(text_label)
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
                .child(text(text_label).role_body().text_color(move || {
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
        .child(
            text(label)
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(view().flex_row().child(segments))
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

/// Escape closes Settings back to the Library view (after the clear
/// band's own layer has had its chance). The cursor's Settings chrome slot
/// survives the mode change, so the next arrow or Tab starts from where
/// the opener left it.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if state.nav.get().view_mode != ViewMode::Settings {
        return false;
    }
    close(model, state);
    true
}
