//! The Custom Smart Playlist editor: the rule tree, its name, the live
//! match count, and the save gate.
//!
//! The draft lives in the bridge signals. The tree's structure rebuilds on a
//! revision bump (a commit, an add, a remove, a move or a selection), while a
//! text field's keystrokes only update the draft, so typing never rebuilds
//! the tree and never loses its focus. The header's name buffer is its own
//! signal, so a name change repaints the field and nothing else.
//!
//! Everything a row offers comes from the catalog: the field list, the
//! comparison list (with `is not missing` exactly where a value can be
//! absent), and the value control the catalog's widget idea names. Save asks
//! the draft for the reasons its rows block with first, then the name, and
//! only then performs one store write.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use nsh_base::input;
use nsh_base::{
    DatePickerValue, DateRangePreset, DateTime as PickedDateTime, PickedDate, SelectEvent,
    SelectItem, SelectValue, TimePrecision, date_picker, number_input, select,
};
use nsh_core::prelude::*;
use riff_backend::app::store::{SmartPlaylistTree, UnreadableRule};
use riff_backend::domain::field_catalog::{ValueWidget, spec};
use riff_backend::domain::messages::{Key, LibraryKey, ModelKey, ShellKey, SmartKey};
use riff_backend::domain::{CivilDateTime, Combine, Comparison, MatchableField, RuleValue};

use crate::components::{POPUP_CLASS, POPUP_LIST_CLASS};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_model::date_picker as dates;
use riff_gui_model::i18n::{error_text, tr, tr_plural};
use riff_gui_model::rules::{
    self, ADD_RULE_TO_SAVE, BoxDraft, ChildDraft, MAX_RULE_BOX_LEVELS, PICKER_LIMIT, RuleDraft,
    RuleProblem, RuleValueDraft, SmartDraft, UNREADABLE_ROW_WORDS, problem_at,
};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::type_roles::TypeRole;
use riff_gui_theme::{Palette, tokens};

/// The width of a text or Library-value well.
fn value_width() -> f32 {
    tokens::EDITOR_WELL_W
}

/// The width of a numeric well: half the editor's 200 px value well, which
/// keeps a year or a play count from wearing a text field's full width.
fn number_width() -> f32 {
    tokens::EDITOR_WELL_W / 2.0
}

/// The width of one duration well: a third of the editor's 200 px value
/// well, so the three sit beside each other in the form.
fn part_width() -> f32 {
    tokens::EDITOR_WELL_W / 3.0
}

/// Start a fresh draft and open the editor.
pub fn create_new(state: UiState) {
    let draft = SmartDraft::new();
    state.smart_draft.set(Some(draft.clone()));
    state.smart_saved.set(Some(draft));
    state.smart_name.set(String::new());
    state.smart_name_reason.set(None);
    state.smart_row_reasons.set(Vec::new());
    state.smart_status.set(None);
    state.smart_confirm_discard.set(false);
    clear_picker(state);
    state.smart_editing.set(true);
    state.smart_draft_rev.update(|rev| *rev += 1);
}

/// Load a saved list into the draft and open the editor.
pub fn edit_list(model: Stored<UiModel>, state: UiState, id: riff_backend::domain::PlaylistId) {
    let name = state
        .custom_lists
        .get()
        .iter()
        .find(|row| row.id == id)
        .map_or_else(|| id.0.clone(), |row| row.name.clone());
    let tree = model.with(|m| m.rt.session_views.custom_list_tree(&id).ok().flatten());
    let Some(tree) = tree else {
        state.smart_status.set(Some(tr(SmartKey::EditorReadFailed)));
        return;
    };
    let draft = SmartDraft::of_list(id, name.clone(), &tree);
    state.smart_draft.set(Some(draft.clone()));
    state.smart_saved.set(Some(draft));
    state.smart_name.set(name);
    state.smart_name_reason.set(None);
    state.smart_row_reasons.set(Vec::new());
    state.smart_status.set(None);
    state.smart_confirm_discard.set(false);
    clear_picker(state);
    state.smart_editing.set(true);
    state.smart_draft_rev.update(|rev| *rev += 1);
}

/// Keep the open draft aligned with the saved lists: a draft whose list is no
/// longer there cannot be written against it, and a rename committed
/// elsewhere is adopted while the listener has typed no name of their own.
///
/// Runs as an effect over the custom-lists signal, registered by the editor
/// itself: the pump writes the rows and nothing else, and the effect re-runs
/// after that write lands — nsh runs a write's effects in the batch it closes,
/// so the rows it reads are the rows the pump just wrote, never a frame older.
/// The draft, the baseline and the name are read untracked, so typing never
/// re-runs this and the effect stays on the rows alone.
fn reconcile(state: UiState, lists: &[riff_gui_model::CustomListRow]) {
    let Some(draft) = state.smart_draft.get_untracked() else {
        return;
    };
    let Some(id) = draft.id.clone() else {
        // A new, unsaved draft belongs to the page and to no row.
        return;
    };
    let Some(row) = lists.iter().find(|row| row.id == id) else {
        close(state);
        return;
    };
    let snapshot_name = state
        .smart_saved
        .get_untracked()
        .map_or_else(|| draft.name.clone(), |saved| saved.name);
    if row.name != snapshot_name && draft.name == snapshot_name {
        let adopted = row.name.clone();
        state.smart_draft.update(|draft| {
            if let Some(draft) = draft {
                draft.name.clone_from(&adopted);
            }
        });
        state.smart_saved.update(|saved| {
            if let Some(saved) = saved {
                saved.name.clone_from(&adopted);
            }
        });
        state.smart_name.set(row.name.clone());
    }
}

/// Register the reconcile as an effect over the custom-lists signal: the
/// editor's one reaction to a rename or a delete committed elsewhere. Called
/// by [`screen`], so it is owned by the mounted editor and dies with it.
fn install_reconcile(state: UiState) {
    effect(move || {
        let lists = state.custom_lists.get();
        reconcile(state, &lists);
    });
}

/// The editor screen.
pub fn screen(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    install_reconcile(state);
    let palette = state.palette;
    view()
        .flex_1()
        .flex_col()
        .test_id("smart-editor")
        .bg(move || palette.get().surface_row)
        .child(header(state))
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .p(px(tokens::SPACE_LG))
                .gap(px(tokens::SPACE_MD))
                .child(name_band(model, state))
                .child(dynamic(move || tree(model, state))),
        )
        .child(footer(model, state))
        .child(dynamic(move || discard_band(state)))
}

/// The fixed footer under the scroll: the store's refusal of the whole
/// write, then the editor's only Save beside Cancel, so a long rule tree
/// never buries the commit.
fn footer(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_MD))
        .border_t(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .test_id("smart-editor-footer")
        .child(dynamic(move || status_line(state)))
        .child(save_cancel_row(model, state))
}

/// The editor header: the surface's name and Back. Save lives once, in the
/// footer under the scroll, beside Cancel.
fn header(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_MD))
        .test_id("smart-editor-header")
        .child(
            text(tr(SmartKey::EditorTitle))
                .role_headline()
                .text_color(move || palette.get().ink),
        )
        .child(view().flex_1())
        .child(button::text(
            palette,
            "smart-back",
            tr(SmartKey::EditorBackAria),
            tr(SmartKey::EditorBack),
            Weight::Secondary,
            Density::Compact,
            move || back(state),
        ))
}

/// The name field with the live count beside it, and the name's own refusal
/// under it. Nothing labels it in words: the placeholder invites the name, and
/// a new draft opens empty while a saved one opens holding its name — the two
/// cases tell themselves apart without a line of text saying so.
fn name_band(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .child(riff_gui_theme::ring::tab_ring(
                    input()
                        .value(state.smart_name)
                        .on_change(move |text: &str| {
                            state.smart_name.set(text.to_owned());
                            state.smart_name_reason.set(None);
                            state.smart_draft.update(|draft| {
                                if let Some(draft) = draft {
                                    text.clone_into(&mut draft.name);
                                }
                            });
                        })
                        .auto_focus(true)
                        .placeholder(tr(SmartKey::EditorNamePlaceholder))
                        .test_id("smart-name")
                        .label(tr(ShellKey::SidebarPlaylistName))
                        .role_body()
                        .flex_1()
                        .max_w(px(tokens::EDITOR_NAME_W))
                        .p(px(tokens::SPACE_SM))
                        .rounded(px(tokens::RADIUS_SM))
                        .bg(move || palette.get().surface_2)
                        .text_color(move || palette.get().ink),
                    palette,
                ))
                .child(dynamic(move || count_line(model, state))),
        )
        .child(dynamic(move || {
            let palette = state.palette;
            match state.smart_name_reason.get() {
                Some(reason) => text(reason)
                    .role_label()
                    .text_color(move || palette.get().error)
                    .test_id("smart-name-reason")
                    .into_element(),
                None => view().into_element(),
            }
        }))
}

/// The live count — derived from the committed answers only, so it holds
/// still while the listener types and re-queries only on a commit.
fn count_line(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    dynamic(move || {
        let _ = state.smart_draft_rev.get();
        let line = match state.smart_draft.get_untracked() {
            None => String::new(),
            Some(draft) => match draft.committed_tree() {
                Ok(tree) => count_of(model, tree),
                Err(reasons) => reasons.first().map(|key| tr(*key)).unwrap_or_default(),
            },
        };
        text(line)
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("smart-count")
            .into_element()
    })
}

/// How many Tracks the committed tree matches, or the gateway's own sentence
/// saying why no fresh count is in hand.
fn count_of(model: Stored<UiModel>, tree: riff_backend::domain::RootBox) -> String {
    match model.with(|m| {
        m.rt.session_views
            .custom_list_match_count(&SmartPlaylistTree::new(tree))
    }) {
        Ok(total) => tr_plural(SmartKey::CountSongs, total as u64, &[]),
        Err(degraded) => degraded.reason,
    }
}

/// The tree: one card per box, nested one step in.
fn tree(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let _ = state.smart_draft_rev.get();
    let problems = state.smart_row_reasons.get();
    match state.smart_draft.get_untracked() {
        Some(draft) => render_box(model, state, &draft.root, &[], 0, None, &problems),
        None => view().into_element(),
    }
}

/// One box's card: its own line, its children in their one interleaved order,
/// and its add controls under them.
fn render_box(
    model: Stored<UiModel>,
    state: UiState,
    draft: &BoxDraft,
    path: &[usize],
    depth: usize,
    slot: Option<usize>,
    problems: &[RuleProblem],
) -> AnyElement {
    let palette = state.palette;
    let mut card = view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface)
        .border_l(px(2.0))
        .border_color(move || palette.get().ink_3);
    card = card.child(box_line(state, draft, path, slot));
    for (at, child) in draft.children.iter().enumerate() {
        card = card.child(match child {
            ChildDraft::Rule(rule) => rule_row(model, state, rule, path, at, problems),
            ChildDraft::Box(nested) => {
                let mut child_path = path.to_vec();
                child_path.push(at);
                view()
                    .pl(px(tokens::SPACE_LG))
                    .child(render_box(
                        model,
                        state,
                        nested,
                        &child_path,
                        depth + 1,
                        Some(at),
                        problems,
                    ))
                    .into_element()
            }
            ChildDraft::Unreadable(rule) => unreadable_row(state, rule, path, at, problems),
        });
    }
    card.child(add_controls(state, path, depth)).into_element()
}

/// A box's own line: the root reads as the sentence its children finish, a
/// nested box as a clause with its own move and remove controls.
fn box_line(state: UiState, draft: &BoxDraft, path: &[usize], slot: Option<usize>) -> AnyElement {
    let palette = state.palette;
    let Some(at) = slot else {
        return view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .child(sentence(palette, SmartKey::EditorMatchWhere))
            .child(combine_select(state, path, draft.combine, false))
            .child(sentence(palette, SmartKey::EditorOfFollowingTrue))
            .into_element();
    };
    let remove_path = path.to_vec();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .child(combine_select(state, path, draft.combine, true))
        .child(move_controls(state, path, at))
        .child(icon_button(
            palette,
            "smart-remove-group",
            SmartKey::EditorRemoveGroup,
            Icon::Trash,
            move || remove_child(state, &remove_path, at),
        ))
        .into_element()
}

/// The combine control: a chip opening the two words the choice is made of.
fn combine_select(
    state: UiState,
    path: &[usize],
    combine: Combine,
    phrase: bool,
) -> impl IntoElement {
    let palette = state.palette;
    let label = if phrase {
        tr(rules::combine_phrase(combine))
    } else {
        tr(rules::combine_label(combine))
    };
    let path = path.to_vec();
    select()
        .items(vec![
            SelectItem::new("all", tr(rules::combine_phrase(Combine::All))),
            SelectItem::new("any", tr(rules::combine_phrase(Combine::Any))),
        ])
        .value(SelectValue::Controlled(Some(SharedString::from(
            combine.stored_id(),
        ))))
        .accessibility_label(tr(SmartKey::EditorCombineAria))
        .popup_class(POPUP_CLASS)
        .list_class(POPUP_LIST_CLASS)
        .trigger(chip(palette, label, "smart-combine"))
        .on_change(move |value: &Option<SharedString>| {
            let Some(combine) = value.as_deref().and_then(Combine::from_stored_id) else {
                return;
            };
            state.smart_draft.update(|draft| {
                if let Some(draft) = draft {
                    draft.root.set_combine(&path, combine);
                }
            });
            state.smart_row_reasons.set(Vec::new());
            state.smart_draft_rev.update(|rev| *rev += 1);
        })
}

/// One rule row: field, comparison, Not, the value control, and its move and
/// remove controls.
fn rule_row(
    model: Stored<UiModel>,
    state: UiState,
    rule: &RuleDraft,
    path: &[usize],
    at: usize,
    problems: &[RuleProblem],
) -> AnyElement {
    let palette = state.palette;
    let remove_path = path.to_vec();
    let boolean = rule.field_chosen && rules::is_boolean(rule.field);
    let mut line = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(tokens::SPACE_XS))
        .test_id("smart-rule")
        .child(field_select(state, rule, path, at));
    if boolean {
        // A plain flag has one comparison and no absence: the choice *is*
        // the value, so the row offers it directly.
        line = line.child(bool_control(state, rule, path, at));
    } else {
        line = line.child(comparison_select(state, rule, path, at));
        if rule.field_chosen {
            // Is missing already spells its negation in the comparison chip
            // ("is missing" / "is not missing"), and the menu offers both, so
            // the row shows no second Not control for it. Every other
            // comparison keeps the one Not switch.
            if rule.comparison != Comparison::IsMissing {
                line = line
                    .child(
                        text(tr(SmartKey::EditorNot))
                            .role_label()
                            .text_color(move || palette.get().ink_2),
                    )
                    .child(not_switch(state, rule, path, at));
            }
            line = line.child(value_control(model, state, rule, path, at));
        }
    }
    let line = line
        .child(move_controls(state, path, at))
        .child(icon_button(
            palette,
            "smart-rule-remove",
            SmartKey::EditorRemoveRule,
            Icon::Trash,
            move || remove_child(state, &remove_path, at),
        ));
    let mut cell = view().flex_col().gap(px(tokens::SPACE_XS)).child(line);
    if let Some(reason) = problem_at(problems, path, at) {
        let reason = tr(reason);
        cell = cell.child(
            text(reason)
                .role_label()
                .text_color(move || palette.get().error)
                .test_id("smart-rule-reason"),
        );
    }
    cell.into_element()
}

/// The field chip and its catalog-ordered list. A fresh row invites a choice
/// instead of presenting the catalog's first field as already chosen.
fn field_select(state: UiState, rule: &RuleDraft, path: &[usize], at: usize) -> impl IntoElement {
    let palette = state.palette;
    let chosen = rule.field_chosen.then_some(rule.field);
    let path = path.to_vec();
    let items: Vec<SelectItem> = MatchableField::ALL
        .iter()
        .map(|field| SelectItem::new(field.stored_id(), tr(spec(*field).display_name_key())))
        .collect();
    let value = SelectValue::Controlled(chosen.map(|field| SharedString::from(field.stored_id())));
    let label = chosen.map_or_else(
        || tr(SmartKey::EditorChooseField),
        |field| tr(spec(field).display_name_key()),
    );
    // The select's own box is pinned to the chip's measured width, and a
    // little dead space follows both. A press aimed at the control beside the
    // chip (the Boolean choice, the comparison) therefore cannot land on the
    // select's box instead.
    let chip_width = signal(None::<f32>);
    let measured = chip_width;
    hug(view().child(
        select()
            .items(items)
            .value(value)
            .searchable(true)
            .search_placeholder(tr(SmartKey::EditorSearchFields))
            .search_accessibility_label(tr(SmartKey::EditorSearchFields))
            .search_test_id("smart-field-search")
            .accessibility_label(tr(SmartKey::EditorFieldAria))
            .popup_class(POPUP_CLASS)
            .list_class(POPUP_LIST_CLASS)
            .trigger(chip(palette, label, "smart-rule-field").on_layout(
                move |frame: &Bounds<Points>| {
                    if measured.get_untracked().is_none() && frame.size.width.0 > 0.0 {
                        measured.set(Some(frame.size.width.0));
                    }
                },
            ))
            .w(move || {
                chip_width
                    .get()
                    .map_or(Length::Auto, |width| Length::from(px(width)))
            })
            .on_change(move |value: &Option<SharedString>| {
                let Some(field) = value
                    .as_deref()
                    .and_then(riff_backend::domain::MatchableField::from_stored_id)
                else {
                    return;
                };
                edit_rule(state, &path, at, |rule| rule.choose_field(field));
                state.smart_row_reasons.set(Vec::new());
                state.smart_draft_rev.update(|rev| *rev += 1);
            }),
    ))
}

/// The comparison chip and this field's permitted list, plus the negated
/// absence spelling where the catalog says a value can be absent. Nothing is
/// choosable until a field is.
fn comparison_select(
    state: UiState,
    rule: &RuleDraft,
    path: &[usize],
    at: usize,
) -> impl IntoElement {
    let palette = state.palette;
    let chip_width = signal(None::<f32>);
    let measured = chip_width;
    if !rule.field_chosen {
        let anchor = measured;
        return hug(view().child(
            select()
                .items(Vec::new())
                .disabled(true)
                .accessibility_label(tr(SmartKey::EditorComparisonAria))
                .trigger(
                    chip(
                        palette,
                        tr(SmartKey::EditorChooseComparison),
                        "smart-rule-comparison",
                    )
                    .on_layout(move |frame: &Bounds<Points>| {
                        if anchor.get_untracked().is_none() && frame.size.width.0 > 0.0 {
                            anchor.set(Some(frame.size.width.0));
                        }
                    }),
                )
                .w(move || {
                    chip_width
                        .get()
                        .map_or(Length::Auto, |width| Length::from(px(width)))
                }),
        ));
    }
    let row = spec(rule.field);
    let mut items: Vec<SelectItem> = row
        .comparisons()
        .iter()
        .map(|comparison| {
            SelectItem::new(
                comparison.stored_id(),
                tr(rules::comparison_label(*comparison)),
            )
        })
        .collect();
    if row.can_be_absent() {
        items.push(SelectItem::new(
            "is_not_missing",
            tr(SmartKey::ComparisonIsNotMissing),
        ));
    }
    let current = if rule.comparison == Comparison::IsMissing && rule.negated {
        "is_not_missing"
    } else {
        rule.comparison.stored_id()
    };
    let path = path.to_vec();
    hug(view().child(
        select()
            .items(items)
            .value(SelectValue::Controlled(Some(SharedString::from(current))))
            .accessibility_label(tr(SmartKey::EditorComparisonAria))
            .popup_class(POPUP_CLASS)
            .list_class(POPUP_LIST_CLASS)
            .trigger(
                chip(
                    palette,
                    if current == "is_not_missing" {
                        tr(SmartKey::ComparisonIsNotMissing)
                    } else {
                        tr(rules::comparison_label(rule.comparison))
                    },
                    "smart-rule-comparison",
                )
                .on_layout(move |frame: &Bounds<Points>| {
                    if measured.get_untracked().is_none() && frame.size.width.0 > 0.0 {
                        measured.set(Some(frame.size.width.0));
                    }
                }),
            )
            .w(move || {
                chip_width
                    .get()
                    .map_or(Length::Auto, |width| Length::from(px(width)))
            })
            .on_change(move |value: &Option<SharedString>| {
                let Some(chosen) = value.as_deref() else {
                    return;
                };
                let (comparison, negate) = if chosen == "is_not_missing" {
                    (Comparison::IsMissing, Some(true))
                } else {
                    let Some(comparison) = Comparison::from_stored_id(chosen) else {
                        return;
                    };
                    (comparison, None)
                };
                edit_rule(state, &path, at, |rule| {
                    rule.choose_comparison(comparison, negate);
                });
                state.smart_row_reasons.set(Vec::new());
                state.smart_draft_rev.update(|rev| *rev += 1);
            }),
    ))
}

/// A select's chip with a step of dead space after it. The select itself stops
/// at the chip (its width is pinned to the chip), and the next control starts a
/// full step later — so a near-miss on that control lands on nothing, never on
/// the select beside it.
fn hug(select: View) -> impl IntoElement {
    view().flex_none().pr(px(tokens::SPACE_XS)).child(select)
}

/// A plain flag's `No | Yes` segmented choice: the two sides of the answer,
/// with neither lit until the row holds a committed value, so a fresh row
/// invites a click instead of guessing one. Pressing a side commits it at
/// once, which is what makes the count move on the click.
fn bool_control(state: UiState, rule: &RuleDraft, path: &[usize], at: usize) -> impl IntoElement {
    let palette = state.palette;
    let chosen = match rule.committed.as_ref() {
        Some(RuleValue::YesNo(yes)) => Some(*yes),
        _ => None,
    };
    let no_path = path.to_vec();
    let yes_path = path.to_vec();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface_2)
        .test_id("smart-rule-bool")
        .child(bool_choice(
            palette,
            "smart-rule-bool-no",
            SmartKey::EditorNo,
            chosen == Some(false),
            move || commit_value(state, &no_path, at, RuleValue::YesNo(false)),
        ))
        .child(bool_choice(
            palette,
            "smart-rule-bool-yes",
            SmartKey::EditorYes,
            chosen == Some(true),
            move || commit_value(state, &yes_path, at, RuleValue::YesNo(true)),
        ))
}

/// One side of the segmented choice. The active side wears the brand fill;
/// a side nobody has chosen yet stays a quiet invitation.
fn bool_choice(
    palette: Signal<Palette>,
    id: &'static str,
    label: impl Into<Key>,
    active: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    view()
        .on_press(on_press)
        .test_id(id)
        .label(label.clone())
        .px(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_XS))
        // The focus border is reserved at rest, so a focused side recolors
        // that hairline instead of growing by one pixel.
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .bg(move || {
            if active {
                palette.get().brand_primary
            } else {
                palette.get().surface_2
            }
        })
        .hover_wash()
        .hover(|s| {
            s.bg(move || {
                if active {
                    palette.get().brand_primary
                } else {
                    palette.get().surface_3
                }
            })
        })
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
        .child(text(label).role_label().text_color(move || {
            if active {
                palette.get().on_brand
            } else {
                palette.get().ink_2
            }
        }))
}

/// The single Not control: a painted label beside the shared switch.
fn not_switch(state: UiState, rule: &RuleDraft, path: &[usize], at: usize) -> impl IntoElement {
    let negated = rule.negated;
    let path = path.to_vec();
    let id = format!("smart-rule-not-{}", slot_key(&path, at));
    crate::screens::settings::switch(
        state,
        Cow::Owned(id),
        SmartKey::EditorNot,
        move || negated,
        move |on| {
            edit_rule(state, &path, at, |rule| rule.set_negated(on));
            state.smart_row_reasons.set(Vec::new());
            state.smart_draft_rev.update(|rev| *rev += 1);
        },
    )
}

/// The value part: whatever control the catalog's widget idea names.
fn value_control(
    model: Stored<UiModel>,
    state: UiState,
    rule: &RuleDraft,
    path: &[usize],
    at: usize,
) -> AnyElement {
    let widgets = rule.value_widgets();
    let mut row = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(tokens::SPACE_XS));
    if widgets.is_empty() {
        return row.into_element();
    }
    let commit: Rc<dyn Fn()> = {
        let path = path.to_vec();
        Rc::new(move || commit_live_rule(state, &path, at))
    };
    if widgets.contains(&ValueWidget::Duration) {
        let (hours, minutes, seconds) = match &rule.value {
            RuleValueDraft::Duration {
                hours,
                minutes,
                seconds,
                ..
            } => (hours.clone(), minutes.clone(), seconds.clone()),
            _ => (String::new(), String::new(), String::new()),
        };
        for (slot, part, initial, hint) in [
            (Slot::Hours, "h", hours, SmartKey::EditorHoursHint),
            (Slot::Minutes, "m", minutes, SmartKey::EditorMinutesHint),
            (Slot::Seconds, "s", seconds, SmartKey::EditorSecondsHint),
        ] {
            row = row.child(value_input(
                state,
                format!("smart-rule-{}-{part}", slot_key(path, at)),
                &initial,
                hint,
                part_width(),
                true,
                buffer_writer(state, path, at, slot),
                Rc::clone(&commit),
            ));
        }
    } else if widgets.contains(&ValueWidget::DateWindow) {
        let initial = match &rule.value {
            RuleValueDraft::Days(days) => days.clone(),
            _ => String::new(),
        };
        row = row.child(number_well(
            state,
            format!("smart-rule-{}-days", slot_key(path, at)),
            &initial,
            SmartKey::EditorDays,
            number_width(),
            buffer_writer(state, path, at, Slot::Days),
            Rc::clone(&commit),
        ));
    } else if widgets.contains(&ValueWidget::DateTime) {
        row = row.child(date_control(state, rule, path, at));
    } else if widgets.contains(&ValueWidget::YesNo) {
        row = row.child(yes_no_select(state, rule, path, at));
    } else if widgets.contains(&ValueWidget::Number) {
        let initial = match &rule.value {
            RuleValueDraft::Number(text) => text.clone(),
            _ => String::new(),
        };
        row = row.child(number_well(
            state,
            format!("smart-rule-{}-value", slot_key(path, at)),
            &initial,
            SmartKey::EditorNumberPlaceholder,
            number_width(),
            buffer_writer(state, path, at, Slot::Number),
            Rc::clone(&commit),
        ));
    } else {
        let initial = match &rule.value {
            RuleValueDraft::Text(text) => text.clone(),
            _ => String::new(),
        };
        row = row.child(value_input(
            state,
            format!("smart-rule-{}-value", slot_key(path, at)),
            &initial,
            SmartKey::EditorValuePlaceholder,
            value_width(),
            false,
            buffer_writer(state, path, at, Slot::Text),
            Rc::clone(&commit),
        ));
    }
    if widgets.contains(&ValueWidget::ChooseFromLibrary) {
        row = row.child(library_select(model, state, rule, path, at));
    }
    row.into_element()
}

/// Whose well a typed buffer belongs to.
#[derive(Clone, Copy)]
enum Slot {
    Text,
    Number,
    Days,
    Hours,
    Minutes,
    Seconds,
}

/// One typed well, committing on Enter. `digits_only` keeps a duration well
/// to whole digits: the merge refuses a fraction, so the well never lets one
/// reach the buffer.
#[allow(clippy::too_many_arguments)]
fn value_input(
    state: UiState,
    id: String,
    initial: &str,
    hint: impl Into<Key>,
    width: f32,
    digits_only: bool,
    write: impl Fn(&str) + 'static,
    commit: Rc<dyn Fn()>,
) -> impl IntoElement {
    let palette = state.palette;
    let hint = tr(hint);
    let value = signal(initial.to_owned());
    let set = value;
    input()
        .value(value)
        .on_change(move |text: &str| {
            let text = if digits_only {
                text.chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
            } else {
                text.to_owned()
            };
            set.set(text.clone());
            write(&text);
        })
        .on_submit(move |_: &str| commit.as_ref()())
        .placeholder(hint.clone())
        .test_id(&id)
        .label(hint)
        .role_body()
        .w(px(width))
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        // The focus border is reserved at rest, so a focused well recolors
        // that hairline instead of growing by one pixel.
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .bg(move || palette.get().surface_2)
        .text_color(move || palette.get().ink)
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
}

/// One numeric well: nsh's number input, so only a number can be keyed and a
/// step is a click. `min(0)` and `step(1)` keep it to whole, non-negative
/// counts — a year, a play count, a day window — and Enter or leaving the
/// field is what commits the row.
fn number_well(
    state: UiState,
    id: String,
    initial: &str,
    placeholder: impl Into<Key>,
    width: f32,
    write: impl Fn(&str) + 'static,
    commit: Rc<dyn Fn()>,
) -> impl IntoElement {
    let palette = state.palette;
    let placeholder = tr(placeholder);
    let value = signal(initial.trim().parse::<f64>().ok());
    let set = value;
    let submit = Rc::clone(&commit);
    let blur = Rc::clone(&commit);
    number_input()
        .value(move || value.get())
        .min(Some(0.0))
        .step(1.0)
        .controls_right(false)
        .placeholder(placeholder.clone())
        .accessibility_label(placeholder)
        .decrement_button_class("hidden")
        .increment_button_class("hidden")
        .test_id(&id)
        .w(px(width))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2)
        .on_change(move |reported: &Option<f64>| {
            // The buffer is an integer, which is what the field then shows:
            // a typed fraction snaps to its whole part instead of reaching
            // the rule.
            let whole = (*reported).map(f64::trunc);
            set.set(whole);
            let buffer = whole.map_or_else(String::new, |n| format!("{n:.0}"));
            write(&buffer);
        })
        .on_submit(move |_: &Option<f64>| submit.as_ref()())
        .on_blur(move || blur.as_ref()())
}

/// A writer into one typed well of the row at `path`/`at`.
fn buffer_writer(state: UiState, path: &[usize], at: usize, slot: Slot) -> impl Fn(&str) + 'static {
    let path = path.to_vec();
    move |text: &str| {
        write_rule(state, &path, at, |rule| match (&mut rule.value, slot) {
            (RuleValueDraft::Text(buffer), Slot::Text)
            | (RuleValueDraft::Number(buffer), Slot::Number)
            | (RuleValueDraft::Days(buffer), Slot::Days) => text.clone_into(buffer),
            (
                RuleValueDraft::Duration {
                    hours,
                    exact_millis,
                    ..
                },
                Slot::Hours,
            ) => {
                text.clone_into(hours);
                *exact_millis = None;
            }
            (
                RuleValueDraft::Duration {
                    minutes,
                    exact_millis,
                    ..
                },
                Slot::Minutes,
            ) => {
                text.clone_into(minutes);
                *exact_millis = None;
            }
            (
                RuleValueDraft::Duration {
                    seconds,
                    exact_millis,
                    ..
                },
                Slot::Seconds,
            ) => {
                text.clone_into(seconds);
                *exact_millis = None;
            }
            _ => {}
        });
    }
}

/// The date picker: a calendar with whole seconds, and a chip showing the
/// stored value or the invitation to pick one.
fn date_control(state: UiState, rule: &RuleDraft, path: &[usize], at: usize) -> impl IntoElement {
    let palette = state.palette;
    let current = match &rule.value {
        RuleValueDraft::DateTime(at) => *at,
        _ => None,
    };
    let label = current.map_or_else(|| tr(SmartKey::EditorPickDate), dates::format_civil);
    let presets: Vec<DateRangePreset> = dates::today_preset()
        .map(|day| vec![DateRangePreset::single(tr(SmartKey::EditorToday), day)])
        .unwrap_or_default();
    let path = path.to_vec();
    date_picker()
        .time_precision(Some(TimePrecision::Second))
        .value(DatePickerValue::Controlled(PickedDateTime::Single(
            current.and_then(dates::to_naive_date_time),
        )))
        .presets(presets)
        .accessibility_label(tr(SmartKey::EditorDateTimeAria))
        .popup_class(POPUP_CLASS)
        .trigger(chip(palette, label, "smart-rule-date"))
        .on_change(move |picked: &PickedDate| {
            let value = picked.value.start().and_then(dates::from_naive);
            set_date(state, &path, at, value);
        })
}

/// The yes/no answer: a two-item list, committing at once.
fn yes_no_select(state: UiState, rule: &RuleDraft, path: &[usize], at: usize) -> impl IntoElement {
    let palette = state.palette;
    let yes = matches!(rule.value, RuleValueDraft::YesNo(true));
    let path = path.to_vec();
    select()
        .items(vec![
            SelectItem::new("yes", tr(SmartKey::EditorYes)),
            SelectItem::new("no", tr(SmartKey::EditorNo)),
        ])
        .value(SelectValue::Controlled(Some(SharedString::from(if yes {
            "yes"
        } else {
            "no"
        }))))
        .accessibility_label(tr(SmartKey::EditorValueAria))
        .popup_class(POPUP_CLASS)
        .list_class(POPUP_LIST_CLASS)
        .trigger(chip(
            palette,
            if yes {
                tr(SmartKey::EditorYes)
            } else {
                tr(SmartKey::EditorNo)
            },
            "smart-rule-yes-no",
        ))
        .on_change(move |value: &Option<SharedString>| {
            let yes = value.as_deref() == Some("yes");
            commit_value(state, &path, at, RuleValue::YesNo(yes));
        })
}

/// The "Choose…" list of the values this Library actually holds, read once
/// when it opens and kept in a signal — never read per frame.
fn library_select(
    model: Stored<UiModel>,
    state: UiState,
    rule: &RuleDraft,
    path: &[usize],
    at: usize,
) -> impl IntoElement {
    let palette = state.palette;
    let field = rule.field;
    let numeric = rules::picker_is_numeric(field);
    let path = path.to_vec();
    let items = move || -> Vec<SelectItem> {
        if state.smart_picker_field.get() != Some(field) {
            return Vec::new();
        }
        if numeric {
            let numbers = state.smart_picker_numbers.get();
            numbers
                .iter()
                .map(|number| SelectItem::new(number.to_string(), number.to_string()))
                .collect()
        } else {
            let texts = state.smart_picker_texts.get();
            texts
                .iter()
                .map(|text| SelectItem::new(text.clone(), text.clone()))
                .collect()
        }
    };
    select()
        .items(items)
        .accessibility_label(tr(SmartKey::EditorChooseLibraryValue))
        .popup_class(POPUP_CLASS)
        .list_class(POPUP_LIST_CLASS)
        .trigger(chip(
            palette,
            tr(SmartKey::EditorChoose),
            "smart-rule-choose",
        ))
        .on_open_change(move |event: &SelectEvent| {
            if let SelectEvent::OpenChange(true, _) = event {
                read_picker(model, state, field);
            }
        })
        .on_change(move |value: &Option<SharedString>| {
            let Some(text) = value.as_deref() else {
                return;
            };
            let value = if numeric {
                text.parse::<i64>().ok().map(RuleValue::Number)
            } else {
                Some(RuleValue::Text(text.to_owned()))
            };
            if let Some(value) = value {
                commit_value(state, &path, at, value);
            }
        })
}

/// Read the Library values for one open picker, once.
fn read_picker(model: Stored<UiModel>, state: UiState, field: MatchableField) {
    state.smart_picker_field.set(Some(field));
    if rules::picker_is_numeric(field) {
        let values = model.with(|m| m.rt.session_views.picker_numbers(field, PICKER_LIMIT));
        state.smart_picker_numbers.set(Arc::from(values));
        state.smart_picker_texts.set(Arc::from([]));
    } else {
        let values = model.with(|m| m.rt.session_views.picker_texts(field, PICKER_LIMIT));
        state.smart_picker_texts.set(Arc::from(values));
        state.smart_picker_numbers.set(Arc::from([]));
    }
}

fn clear_picker(state: UiState) {
    state.smart_picker_field.set(None);
    state.smart_picker_texts.set(Arc::from([]));
    state.smart_picker_numbers.set(Arc::from([]));
}

/// One Unreadable Rule, drawn where it was stored: the row's words and the
/// delete control that is the only way out.
fn unreadable_row(
    state: UiState,
    rule: &UnreadableRule,
    path: &[usize],
    at: usize,
    problems: &[RuleProblem],
) -> AnyElement {
    let palette = state.palette;
    let ids = format!("{} {}", rule.field_id(), rule.operator_id());
    let remove_path = path.to_vec();
    let line = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .test_id("smart-unreadable")
        .child(
            text(tr(UNREADABLE_ROW_WORDS))
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(ids)
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(view().flex_1())
        .child(icon_button(
            palette,
            "smart-unreadable-remove",
            SmartKey::EditorRemoveUnreadable,
            Icon::Trash,
            move || remove_child(state, &remove_path, at),
        ));
    let mut cell = view().flex_col().gap(px(tokens::SPACE_XS)).child(line);
    if let Some(reason) = problem_at(problems, path, at) {
        let reason = tr(reason);
        cell = cell.child(
            text(reason)
                .role_label()
                .text_color(move || palette.get().error)
                .test_id("smart-rule-reason"),
        );
    }
    cell.into_element()
}

/// A box's add controls, under the children they append to.
fn add_controls(state: UiState, path: &[usize], depth: usize) -> AnyElement {
    let palette = state.palette;
    let rule_path = path.to_vec();
    let group_path = path.to_vec();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .child(button::text(
            palette,
            "smart-add-rule",
            tr(SmartKey::EditorAddRuleAria),
            tr(SmartKey::EditorAddRule),
            Weight::Secondary,
            Density::Compact,
            move || add_rule(state, &rule_path),
        ))
        .children((depth + 1 < MAX_RULE_BOX_LEVELS).then(|| {
            button::text(
                palette,
                "smart-add-group",
                tr(SmartKey::EditorAddGroupAria),
                tr(SmartKey::EditorAddGroup),
                Weight::Secondary,
                Density::Compact,
                move || {
                    add_group(state, &group_path);
                },
            )
        }))
        .into_element()
}

/// Move a child one place up or down inside its parent's sibling list. A group
/// moves with everything inside it.
fn move_controls(state: UiState, path: &[usize], at: usize) -> impl IntoElement {
    let palette = state.palette;
    let up_path = path.to_vec();
    let down_path = path.to_vec();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .child(icon_button_turned(
            palette,
            "smart-move-up",
            SmartKey::EditorMoveUp,
            Icon::ChevronDown,
            180.0,
            move || shift_child(state, &up_path, at, true),
        ))
        .child(icon_button_turned(
            palette,
            "smart-move-down",
            SmartKey::EditorMoveDown,
            Icon::ChevronDown,
            0.0,
            move || shift_child(state, &down_path, at, false),
        ))
}

/// One half of a box's sentence.
fn sentence(palette: Signal<Palette>, words: impl Into<Key>) -> impl IntoElement {
    text(tr(words))
        .role_label()
        .text_color(move || palette.get().ink_2)
}

/// One chip: the current choice's own word as a bordered button, which is what
/// the select it belongs to opens its list from. A concrete [`View`] so a
/// caller can put a listener on the chip itself (its measured width) without a
/// wrapper changing the box.
fn chip(palette: Signal<Palette>, label: String, id: &'static str) -> View {
    view()
        .test_id(id)
        .label(label.clone())
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
        .bg(move || palette.get().surface_2)
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().surface_3))
        .child(
            text(label)
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("▾")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

fn icon_button(
    palette: Signal<Palette>,
    id: &'static str,
    label: impl Into<Key>,
    glyph: Icon,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    riff_gui_theme::ring::tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .p(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(icon(glyph, tokens::ICON_INLINE, move || {
                palette.get().ink_3
            })),
        palette,
    )
}

/// An icon control with the glyph turned by `degrees` — the vendored set has
/// no up arrow, so `ChevronDown` turned half a turn is the one the move
/// controls use.
fn icon_button_turned(
    palette: Signal<Palette>,
    id: &'static str,
    label: impl Into<Key>,
    glyph: Icon,
    degrees: f32,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    riff_gui_theme::ring::tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .p(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                icon(glyph, tokens::ICON_INLINE, move || palette.get().ink_3).rotate(deg(degrees)),
            ),
        palette,
    )
}

/// The Save/Cancel line in the fixed footer: the editor's only Save.
fn save_cancel_row(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(button::text(
            palette,
            "smart-save",
            tr(SmartKey::EditorSaveAria),
            tr(LibraryKey::Save),
            Weight::Primary,
            Density::Compact,
            move || save(model, state),
        ))
        .child(button::text(
            palette,
            "smart-cancel",
            tr(SmartKey::EditorCancelAria),
            tr(ShellKey::SidebarCancel),
            Weight::Secondary,
            Density::Compact,
            move || close(state),
        ))
        .into_element()
}

/// The store's own refusal of the whole write, above the Save line.
fn status_line(state: UiState) -> AnyElement {
    let palette = state.palette;
    match state.smart_status.get() {
        Some(status) => text(status)
            .role_label()
            .text_color(move || palette.get().error)
            .test_id("smart-status")
            .into_element(),
        None => view().into_element(),
    }
}

/// The unsaved guard: Back with a dirty draft asks before discarding.
fn discard_band(state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.smart_confirm_discard.get() {
        return view().into_element();
    }
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_MD))
        .test_id("smart-discard-band")
        .child(
            text(tr(SmartKey::EditorDiscardQuestion))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(button::text(
            palette,
            "smart-discard",
            tr(LibraryKey::DiscardChanges),
            tr(SmartKey::EditorDiscard),
            Weight::Secondary,
            Density::Compact,
            move || close(state),
        ))
        .child(button::text(
            palette,
            "smart-keep-editing",
            tr(LibraryKey::KeepEditing),
            tr(LibraryKey::KeepEditing),
            Weight::Secondary,
            Density::Compact,
            move || state.smart_confirm_discard.set(false),
        ))
        .into_element()
}

// --- Draft mutation helpers ------------------------------------------------

/// A stable key for one child slot, for the controls that need unique ids.
fn slot_key(path: &[usize], at: usize) -> String {
    let steps: Vec<String> = path.iter().map(usize::to_string).collect();
    format!("{}-{at}", steps.join("-"))
}

fn edit_rule(state: UiState, path: &[usize], at: usize, edit: impl FnOnce(&mut RuleDraft)) {
    state.smart_draft.update(|draft| {
        if let Some(draft) = draft
            && let Some(boxed) = draft.root.box_at_mut(path)
            && let Some(ChildDraft::Rule(rule)) = boxed.children.get_mut(at)
        {
            edit(rule);
        }
    });
}

/// A buffer edit: lands on the draft, forgets a commit the edit moved past,
/// and rebuilds nothing.
fn write_rule(state: UiState, path: &[usize], at: usize, edit: impl FnOnce(&mut RuleDraft)) {
    edit_rule(state, path, at, |rule| {
        edit(rule);
        rule.settle();
    });
}

/// Enter in a well: commit the live buffers when they spell a whole answer.
fn commit_live_rule(state: UiState, path: &[usize], at: usize) {
    let mut committed = false;
    edit_rule(state, path, at, |rule| committed = rule.commit_live());
    if committed {
        state.smart_draft_rev.update(|rev| *rev += 1);
    }
}

/// A chosen answer: a yes/no half, a Library value or a picked date.
fn commit_value(state: UiState, path: &[usize], at: usize, value: RuleValue) {
    edit_rule(state, path, at, |rule| rule.commit(value));
    state.smart_draft_rev.update(|rev| *rev += 1);
}

fn set_date(state: UiState, path: &[usize], at: usize, value: Option<CivilDateTime>) {
    edit_rule(state, path, at, |rule| {
        if let RuleValueDraft::DateTime(slot) = &mut rule.value {
            *slot = value;
        }
        rule.committed = value.map(RuleValue::DateTime);
    });
    state.smart_draft_rev.update(|rev| *rev += 1);
}

fn add_rule(state: UiState, path: &[usize]) {
    state.smart_draft.update(|draft| {
        if let Some(draft) = draft {
            draft.root.add_rule(path);
        }
    });
    state.smart_row_reasons.set(Vec::new());
    state.smart_draft_rev.update(|rev| *rev += 1);
}

fn add_group(state: UiState, path: &[usize]) {
    state.smart_draft.update(|draft| {
        if let Some(draft) = draft {
            draft.root.add_box(path);
        }
    });
    state.smart_row_reasons.set(Vec::new());
    state.smart_draft_rev.update(|rev| *rev += 1);
}

fn remove_child(state: UiState, path: &[usize], at: usize) {
    state.smart_draft.update(|draft| {
        if let Some(draft) = draft {
            draft.root.remove_child(path, at);
        }
    });
    state.smart_row_reasons.set(Vec::new());
    state.smart_draft_rev.update(|rev| *rev += 1);
}

fn shift_child(state: UiState, path: &[usize], at: usize, up: bool) {
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    let Some(to) = to else {
        return;
    };
    let mut moved = false;
    state.smart_draft.update(|draft| {
        if let Some(draft) = draft {
            moved = draft.root.move_child(path, at, to);
        }
    });
    if moved {
        state.smart_row_reasons.set(Vec::new());
        state.smart_draft_rev.update(|rev| *rev += 1);
    }
}

// --- Save and navigation ----------------------------------------------------

fn save(model: Stored<UiModel>, state: UiState) {
    let Some(draft) = state.smart_draft.get() else {
        return;
    };
    state.smart_status.set(None);
    state.smart_name_reason.set(None);
    let problems = draft.problems();
    if !problems.is_empty() {
        state.smart_row_reasons.set(problems);
        state.smart_draft_rev.update(|rev| *rev += 1);
        return;
    }
    state.smart_row_reasons.set(Vec::new());
    if draft.rule_count() == 0 {
        state.smart_status.set(Some(tr(ADD_RULE_TO_SAVE)));
        return;
    }
    let name = match riff_gui_model::judged_name(&state.smart_name.get(), ModelKey::EnterListName) {
        Ok(name) => name,
        Err(reason) => {
            state.smart_name_reason.set(Some(reason.render()));
            return;
        }
    };
    let tree = match draft.to_tree() {
        Ok(tree) => SmartPlaylistTree::new(tree),
        Err(reasons) => {
            let reasons = reasons.into_iter().map(tr).collect::<Vec<_>>().join("; ");
            state.smart_status.set(Some(reasons));
            return;
        }
    };
    let saved = model.with(|m| {
        m.rt.library_mutations
            .save_smart_playlist(draft.id.as_ref(), &name, &tree)
    });
    match saved {
        Ok(id) => {
            state.smart_status.set(None);
            state.smart_row_reasons.set(Vec::new());
            state.smart_name_reason.set(None);
            state.smart_editing.set(false);
            state.smart_confirm_discard.set(false);
            open_list(model, state, id);
        }
        Err(e) => state.smart_status.set(Some(error_text(&e.to_detail()))),
    }
}

fn back(state: UiState) {
    if has_unsaved_draft(state) {
        state.smart_confirm_discard.set(true);
        return;
    }
    close(state);
}

/// Whether the open editor holds a draft a view switch would throw away: a
/// changed draft or one whose baseline never landed. Used by Back, Escape and
/// the tool-tab switch guard so all three ask through the same discard band.
pub(crate) fn has_unsaved_draft(state: UiState) -> bool {
    if !state.smart_editing.get_untracked() {
        return false;
    }
    let dirty = state
        .smart_draft
        .get_untracked()
        .zip(state.smart_saved.get_untracked())
        .is_some_and(|(draft, saved)| draft.differs_from(&saved));
    dirty || state.smart_saved.get_untracked().is_none()
}

/// Abandon the editor: the flag, the draft and every line it carried go
/// together.
pub(crate) fn close(state: UiState) {
    state.smart_editing.set(false);
    state.smart_confirm_discard.set(false);
    state.smart_status.set(None);
    state.smart_name_reason.set(None);
    state.smart_row_reasons.set(Vec::new());
    state.smart_draft.set(None);
    state.smart_name.set(String::new());
    clear_picker(state);
}

/// Escape leaves the editor — a dirty draft asks in the discard band first
/// (the same check `back` makes), a clean one returns to the list. The
/// band's own Escape closes the band alone (the armed-confirmation layer
/// sits before this one), then a second Escape with a still-dirty draft
/// asks again.
pub(crate) fn dismiss_escape(_model: Stored<UiModel>, state: UiState) -> bool {
    if !state.smart_editing.get_untracked() {
        return false;
    }
    if state.smart_confirm_discard.get_untracked() {
        state.smart_confirm_discard.set(false);
        return true;
    }
    let dirty = state
        .smart_draft
        .get_untracked()
        .zip(state.smart_saved.get_untracked())
        .is_some_and(|(draft, saved)| draft.differs_from(&saved));
    if dirty || state.smart_saved.get_untracked().is_none() {
        state.smart_confirm_discard.set(true);
        return true;
    }
    close(state);
    true
}

/// Navigate to a saved list: the nav's open slot and the pump's mirror of it.
pub fn open_list(model: Stored<UiModel>, state: UiState, id: riff_backend::domain::PlaylistId) {
    crate::shell::tool_tabs::select_smart_list(
        model,
        state,
        riff_gui_model::SmartListSelection::Custom(id),
    );
}

/// Delete the open custom list after its confirmation.
pub fn delete_open(model: Stored<UiModel>, state: UiState) {
    let Some(id) = state.nav.get().custom_list() else {
        return;
    };
    match model.with(|m| m.rt.library_mutations.delete_smart_playlist(&id)) {
        Ok(_) => {
            state.smart_delete_confirm.set(false);
            state.custom_list_total.set(0);
            // The deleted custom list is no longer offered: the Smart Lists
            // tab selects its default built-in list instead of leaving the
            // stage without a selection.
            crate::shell::tool_tabs::select_smart_list(
                model,
                state,
                riff_gui_model::SmartListSelection::default(),
            );
        }
        Err(e) => state.smart_status.set(Some(error_text(&e.to_detail()))),
    }
}

/// The ids of the open custom list, for its Play/Shuffle actions.
#[must_use]
pub fn open_list_ids(
    model: &mut UiModel,
    id: &riff_backend::domain::PlaylistId,
) -> Vec<riff_backend::domain::TrackId> {
    riff_gui_model::custom_list_ids(&mut model.rt.session_views, id)
}
