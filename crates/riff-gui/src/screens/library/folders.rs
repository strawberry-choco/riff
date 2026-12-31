//! The Folders browse mode's tree: the egui `render_folder_tree` /
//! `render_folder_node` behavior on the nsh element tree. Roots are the
//! session's registered paths (the pump's mirror — a render block cannot
//! lock the session); a node renders when the store says its folder holds
//! audio, pruned under a query by the same store probe the egui node asked;
//! a click toggles the expansion AND selects the folder, the egui row's same
//! gesture, and a double-click replaces the queue with the folder's subtree
//! and plays it; the children read only when a folder is open — lazy, one
//! level per expansion — with the tracks directly inside listed under them,
//! filtered by the needle the way the egui `folder_tracks_filtered` matched
//! on the track's own search text.
//!
//! Expansion state survives a stage switch (the signal outlives the tree,
//! the egui `CollapsingState`'s persistence). The tree keeps its scroll
//! offset in a signal too: returning to Folders restores the content offset
//! the user left, the same memory the track listings keep by row.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::Track;
use riff_backend::domain::messages::LibraryKey;

use crate::shell::{Dir, Focus, Slot};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::rows::{row_of, track_row_of};
use riff_gui_bridge::state::{FolderTarget, UiState};
use riff_gui_components::empty_state;
use riff_gui_components::track_row::RowMode;
use riff_gui_model::i18n::tr;
use riff_gui_model::{COVER_THUMB, cover_cache_key};
use riff_gui_model::{StageKind, stage_of};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The node indent: one spacing step per tree level — the token scale
/// stepped, never a raw literal.
fn indented(depth: usize) -> f32 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a tree depth is small; the f32 indent loses nothing"
    )]
    let depth = depth as f32;
    depth * tokens::SPACE_MD
}

/// The stage: the tree beside the inspector, or the no-roots empty state
/// (the egui tree's own copy — the fixture store carries no folder roots,
/// so this is its usual live shape until N14's picker).
pub fn stage(
    model: Stored<UiModel>,
    state: UiState,
    tree_ref: ElementRef,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    let roots = state.folder_roots;
    // The one writer of the flattened target list: a move of the roots, the
    // expansion set, the needle, the Library generation or the settings
    // rebuilds the rows the tree paints and the cursor addresses. The render
    // below only reads the cache, so the two cannot see different trees.
    sync_targets(model, state);
    let listing = when(
        move || roots.get().is_empty(),
        move || {
            empty_state::state_with_action_glyph(
                palette,
                Icon::Folder,
                tr(LibraryKey::NoFoldersYet),
                || tr(crate::screens::library::ADD_FOLDER_HINT),
                move || crate::screens::library::empty_actions(model, state),
            )
            .into_element()
        },
    )
    .otherwise(move || tree(model, state, tree_ref, focus).into_element());
    crate::screens::library::browse::stage_shell(palette, listing)
}

/// The tree: one scrolling region painting the cached target list in display
/// order. The cached list is the tree — a search, an expansion or a refresh
/// changes the list, and the same index is both the row painted and the row
/// the cursor stands on.
fn tree(
    model: Stored<UiModel>,
    state: UiState,
    tree_ref: ElementRef,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    let restore_armed = stored(true);
    scroll()
        .flex_1()
        .flex_col()
        .test_id("folder-tree")
        .element_ref(&tree_ref)
        .on_layout(move |_: &Bounds<Points>| {
            if !restore_armed.get() {
                return;
            }
            restore_armed.replace(false);
            let offset = state.folder_scroll.get_untracked();
            if offset > 0.0 {
                tree_ref.scroll_to_offset(px(offset), false);
            }
        })
        .on_scroll(move |event: &ScrollEvent| {
            state.folder_scroll.set(event.offset.y.0);
        })
        .child(dynamic(move || {
            // A cover arrival repaints the glyphs and the track tiles.
            let _ = state.covers.get();
            let targets = state.folder_targets.get();
            let rows: Vec<AnyElement> = targets
                .iter()
                .enumerate()
                .map(|(index, target)| match target {
                    FolderTarget::Folder {
                        path,
                        depth,
                        expanded,
                    } => folder_row(model, state, path, *depth, *expanded, index, focus)
                        .into_element(),
                    FolderTarget::Track { track, depth } => {
                        folder_track_row(model, state, Arc::clone(track), *depth, index, focus)
                            .into_element()
                    }
                })
                .collect();
            view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .children(rows)
                .into_element()
        }))
        .bg(move || palette.get().surface_row)
}

/// The one writer of [`UiState::folder_targets`]. The walk is the egui
/// node's: a folder shows when the store says it holds audio and the needle
/// matches it; its children and direct tracks follow when it is open; a
/// track survives the needle when its own search blob carries it. Reads stay
/// outside render bindings, through the model.
fn sync_targets(model: Stored<UiModel>, state: UiState) {
    effect(move || {
        let roots = state.folder_roots.get();
        let open = state.folder_open.get();
        let query = state.search.get();
        let _ = state.library_revision.get();
        let _ = state.settings.get();
        let needle = query.to_lowercase();
        let mut targets: Vec<FolderTarget> = Vec::new();
        for root in roots.iter() {
            collect_node(
                model,
                root.as_path(),
                0,
                &query,
                &needle,
                &open,
                &mut targets,
            );
        }
        state.folder_targets.set(targets);
    });
}

/// One node's contribution, depth first: the folder row itself, then — when
/// it is open — its child folders and the tracks directly inside it.
fn collect_node(
    model: Stored<UiModel>,
    path: &Path,
    depth: usize,
    query: &str,
    needle: &str,
    open: &HashSet<PathBuf>,
    targets: &mut Vec<FolderTarget>,
) {
    let (has_audio, matches) = model.with(|m| {
        (
            m.rt.session_views.folder_has_audio(path),
            query.is_empty() || m.rt.session_views.folder_search_match(path, query),
        )
    });
    if !has_audio || !matches {
        return;
    }
    let expanded = open.contains(path);
    targets.push(FolderTarget::Folder {
        path: path.to_path_buf(),
        depth,
        expanded,
    });
    if !expanded {
        return;
    }
    let children = model.with(|m| m.rt.session_views.folder_children(path));
    for child in children.iter() {
        collect_node(model, child, depth + 1, query, needle, open, targets);
    }
    let tracks = model.with(|m| m.rt.session_views.folder_direct_tracks(path));
    for track in tracks
        .iter()
        .filter(|track| needle.is_empty() || track.search_text.contains(needle))
    {
        targets.push(FolderTarget::Track {
            track: Arc::new(track.clone()),
            depth: depth + 1,
        });
    }
}

/// The tree's own Left/Right grammar, run before the generic stage step. It
/// consumes a key only while the Folders stage is active and the cursor
/// stands on a tree row; `None` falls through to the generic step, which
/// takes Left on a top-level folder out to the sidebar and Right on a direct
/// track out of the column.
///
/// Right on a collapsed folder expands it (the row press's own toggle) and
/// stays; Right on an expanded folder enters its first child. Left on an
/// expanded folder collapses it and stays; Left on a collapsed folder or a
/// direct track climbs to the parent folder row.
pub(crate) fn tree_step(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    dir: Dir,
) -> Option<Slot> {
    if !matches!(dir, Dir::Left | Dir::Right) {
        return None;
    }
    if stage_of(&state.nav.get_untracked()) != Some(StageKind::Folders) {
        return None;
    }
    let Some(Slot::Stage { column: 0, row }) = focus.get_untracked() else {
        return None;
    };
    let targets = state.folder_targets.get_untracked();
    let target = targets.get(row)?;
    let stay = Some(Slot::Stage { column: 0, row });
    match (dir, target) {
        (
            Dir::Right,
            FolderTarget::Folder {
                path,
                expanded: false,
                ..
            },
        )
        | (
            Dir::Left,
            FolderTarget::Folder {
                path,
                expanded: true,
                ..
            },
        ) => {
            toggle_folder(model, path.clone());
            stay
        }
        (Dir::Right, FolderTarget::Folder { expanded: true, .. }) => targets
            .get(row + 1)
            .filter(|next| next.depth() > target.depth())
            .map(|_| Slot::Stage {
                column: 0,
                row: row + 1,
            })
            .or(stay),
        (Dir::Left, FolderTarget::Folder { depth, .. } | FolderTarget::Track { depth, .. }) => {
            parent_row(&targets, row, *depth).map(|parent| Slot::Stage {
                column: 0,
                row: parent,
            })
        }
        _ => None,
    }
}

/// The nearest folder row above `row` that is shallower than `depth`: the
/// display order makes it the row's parent.
fn parent_row(targets: &[FolderTarget], row: usize, depth: usize) -> Option<usize> {
    (0..row).rev().find(
        |at| matches!(&targets[*at], FolderTarget::Folder { depth: parent, .. } if *parent < depth),
    )
}

/// Reveal a focused tree row in the tree's scroll region. The tree is a plain
/// scroll, not a virtual list, so it has no row addresses: the offset is
/// accumulated from the cached rows' own heights — a folder row is the cover
/// plus its vertical padding, a track row is [`tokens::ROW_H`], and the
/// tree's gap sits between rows. Returns `false` when the active stage is not
/// the tree, so the caller keeps its listing reveal.
pub(crate) fn reveal_focused(tree: ElementRef, state: UiState, row: usize) -> bool {
    if stage_of(&state.nav.get_untracked()) != Some(StageKind::Folders) {
        return false;
    }
    let targets = state.folder_targets.get_untracked();
    tree.scroll_to_offset(px(row_offset(&targets, row)), false);
    true
}

/// The content offset of the `row`-th flattened target: the rows above it,
/// each plus the tree's inter-row gap.
fn row_offset(targets: &[FolderTarget], row: usize) -> f32 {
    targets
        .iter()
        .take(row)
        .map(|target| match target {
            FolderTarget::Folder { .. } => tokens::ROW_COVER + 2.0 * tokens::SPACE_XS,
            FolderTarget::Track { .. } => tokens::ROW_H,
        })
        .map(|height| height + tokens::SPACE_XS)
        .sum()
}

/// One folder row: the glyph per state (closed/open), the folder's own
/// name, the selection band while it is the selected one. A single press
/// toggles the expansion and selects the folder — the egui row's same write
/// set (`selected_folder` through the guard, the signal mirror outside it);
/// a double-click replaces the queue with the folder's subtree and plays it.
fn folder_row(
    model: Stored<UiModel>,
    state: UiState,
    path: &Path,
    depth: usize,
    open: bool,
    index: usize,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    // The row is about to render, so its own directory's cover is wanted: the
    // decision half dedups repeats and a miss keeps the folder glyph. Asked
    // here rather than in a render binding, which may only read.
    model.with(|m| {
        let _ = m
            .covers
            .want_folder(m.rt.covers.as_ref(), path, COVER_THUMB);
    });
    let label = path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let path_buf = path.to_path_buf();
    let press_path = path_buf.clone();
    let menu_path = path_buf.clone();
    let selected_path = state.folder_selected;
    let selected_target = path_buf.clone();
    let selected = move || selected_path.get().as_deref() == Some(selected_target.as_path());
    let selected_a11y = selected.clone();
    let focused = move || {
        focus.is(Slot::Stage {
            column: 0,
            row: index,
        })
    };
    let row = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .pl(px(indented(depth)))
        .pr(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("folder-row")
        .label(label.clone())
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .selected_row(palette, selected)
        .on_press(move |event: &PressEvent| {
            if event.clicks == 2 {
                let ids = model.with(|m| {
                    riff_gui_bridge::menus::CollectionTarget::Folder(press_path.clone())
                        .track_ids(&mut m.rt.session_views)
                });
                riff_gui_bridge::menus::play_batch(model, ids);
            } else {
                toggle_folder(model, press_path.clone());
            }
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            riff_gui_bridge::menus::collection::open_collection_menu(
                model,
                riff_gui_bridge::menus::CollectionTarget::Folder(menu_path.clone()),
                event.page_position,
            );
        })
        .child(
            view()
                .w(px(tokens::ROW_COVER))
                .h(px(tokens::ROW_COVER))
                .rounded(px(tokens::RADIUS_SM))
                .items_center()
                .justify_center()
                .test_id("folder-cover")
                .child(folder_glyph(model, state, path, open)),
        )
        .child(
            text(label)
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink_2)
                .test_id("folder-label"),
        );
    riff_gui_theme::ring::tab_ring(
        riff_gui_theme::ring::ring_when(row, focused, palette),
        palette,
    )
}

/// One folder's leading glyph: the directory's own cover art when the View
/// half holds it, the folder icon otherwise.
///
/// The slot is [`tokens::ROW_COVER`] whether it holds art or the glyph, so a
/// covered and an uncovered row start their label in the same place — the
/// egui tree row's `art_slot`. The art fills the square (cropping rather than
/// letterboxing) the way the egui painter's `Fit::Fill` drew it.
///
/// The identity is the directory's path — the same key [`riff_gui_bridge::covers::CoverCache::want_folder`]
/// requested and the cover worker answers under — so the row and the request
/// name one subject. The lookup reads the covers revision beside it so an
/// arrival repaints the row that asked (P0 correction 21), and a directory
/// with no `cover.*` keeps its glyph with no placeholder behind it.
fn folder_glyph(
    model: Stored<UiModel>,
    state: UiState,
    path: &Path,
    open: bool,
) -> impl IntoElement {
    let palette = state.palette;
    let covers = state.covers;
    let identity = path.to_string_lossy().into_owned();
    let resolve = move || {
        let _ = covers.get();
        let key = cover_cache_key(&identity, COVER_THUMB);
        model.with(|m| m.cover_views.get(&key).cloned())
    };
    let hit = resolve.clone();
    when(move || hit().is_some(), {
        let resolve = resolve.clone();
        move || match resolve() {
            Some(held) => image(held)
                .w(px(tokens::ROW_COVER))
                .h(px(tokens::ROW_COVER))
                .object_fit(nsh_core::ResizeMode::Cover)
                .test_id("folder-cover-image")
                .into_element(),
            // An eviction between the hit check and this branch keeps the
            // folder glyph rather than panicking.
            None => icon(
                if open { Icon::FolderOpen } else { Icon::Folder },
                tokens::ROW_COVER,
                move || palette.get().ink_2,
            )
            .into_element(),
        }
    })
    .otherwise(move || {
        icon(
            if open { Icon::FolderOpen } else { Icon::Folder },
            tokens::ROW_COVER,
            move || palette.get().ink_2,
        )
    })
}

/// One folder's direct track: the shared track row's anatomy at the node's
/// indent, addressed by the same flattened index the cursor uses (column 0 —
/// a folder is a single-listing stage), so its cursor ring and its modifiers
/// resolve through the one `TrackRowView` every listing shares.
fn folder_track_row(
    model: Stored<UiModel>,
    state: UiState,
    track: Arc<Track>,
    depth: usize,
    index: usize,
    focus: Focus,
) -> impl IntoElement {
    // The row's own cover is wanted here for the folder row's reason: the
    // tree is not served by the list's prefetch window, so nothing else asks
    // for these rows. A track with no art of its own falls back to the
    // directory's `cover.*`, which is the same image the folder row shows.
    model.with(|m| {
        let _ = m.covers.want_track(
            m.rt.covers.as_ref(),
            track.id.clone(),
            track.file_path.clone(),
            COVER_THUMB,
        );
    });
    view().pl(px(indented(depth))).child(row_of(
        model,
        state,
        // A folder is a way of seeing the collection: its rows keep the
        // collection's columns.
        RowMode::Library,
        move || track_row_of(model, track.as_ref(), index),
        focus.row_focus(0),
        None,
    ))
}

/// The folder row's press: toggle the expansion (the set signal is the
/// tree's rebuild trigger) and write the selection — the session field
/// through the guard, the signal mirror outside the borrow.
pub(crate) fn toggle_folder(model: Stored<UiModel>, path: PathBuf) {
    let open = model.with(|m| m.state.folder_open);
    let selected = model.with(|m| m.state.folder_selected);
    model.with(|m| {
        m.rt.library.lock_or_recover().selected_folder = Some(path.clone());
    });
    open.update(|set| {
        let set = Arc::make_mut(set);
        if set.contains(&path) {
            set.remove(&path);
        } else {
            set.insert(path.clone());
        }
    });
    selected.set(Some(path));
}
