//! The shell root: the window's one layout — titlebar over a middle of tool
//! rail, panes and elastic stage, over the player bar — plus the behaviors
//! the egui frame owned as composition: the keyboard map (`ui/frame.rs`'s
//! `apply_keyboard` and the arrows) and the window-geometry loop (the nsh
//! frontend's own: the egui app opens at a fixed size). The Up Next panel is
//! not a row of that
//! column: it hangs over the stage's lower right, anchored to the bar's top
//! edge, so opening it never resizes what it covers. Geometry restores at
//! mount and reports its settled frame to the `Preferences` handle, whose
//! frame-end diff-commit lands it in the Application Store — the sessions
//! know nothing of the window.

use nsh_core::desktop::{WindowFrame, WindowMode, WindowPlacement};
use nsh_core::element::desktop::current_window;
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::preferences::WindowGeometry;
use riff_backend::app::state::{BrowseMode, LibrarySection, ViewMode};
use riff_backend::domain::messages::ShellKey;
use riff_backend::domain::{PlaylistId, SmartPlaylistKind};

use crate::screens::library::folders;
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
#[cfg(debug_assertions)]
use riff_gui_model::SettingsPage;
use riff_gui_model::i18n::tr;
use riff_gui_model::{LeftTab, NavView, OpenedList, StageKind};
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;

use super::actions;
use super::actions::RowVerb;
use super::player_bar;
use super::sidebar;
use super::title_bar;

/// Resolve the appearance choice into the palette signal and the `nsh_base`
/// token set. Reading the mode subscribes this effect to a choice; while
/// `System` is selected, [`riff_gui_model::appearance_variant`] also reads the
/// platform's color scheme, so an OS light/dark switch repaints the whole
/// shell in place instead of leaving it in the family it launched under.
/// `apply_appearance` keeps the `nsh_base` controls (menus, dialogs, toasts)
/// on the matching token set, High Contrast included.
fn install_appearance(state: UiState) {
    let mode = state.appearance;
    let palette = state.palette;
    effect(move || {
        let variant = riff_gui_model::appearance_variant(mode.get());
        palette.set(riff_gui_theme::palette::of(variant));
        riff_gui_model::i18n::apply_appearance(variant);
    });
}

/// The shell: chrome, geometry, keyboard, and the one tree. Runs once at
/// mount (and again on a return from the debug readout, whose toggles
/// unmount this subtree); every piece is idempotent or owner-scoped.
pub fn install(model: Stored<UiModel>) -> impl IntoElement {
    let state = model.with(|m| m.signals());
    let palette = state.palette;

    install_appearance(state);
    title_bar::install_chrome();
    restore_window_geometry(model);
    crate::platform::install(model);
    // The Track-menu effect registry: the app composition installs its one
    // handler here, the one mount path every harness and the app share.
    // Idempotent: the last install wins.
    crate::intent_registry::install();
    effect(move || {
        let _ = nsh_core::element::locale();
        crate::platform::tray::install(model);
    });
    super::tool_tabs::install(model);

    let search = element_ref();
    let list = element_ref();
    // The folder tree's scroll region: a plain scroll, so the step's reveal
    // scrolls it by the focused target's accumulated row offset.
    let tree = element_ref();
    // The shell owns the traversal's one position; the leaves get [`Focus`]
    // over it and never see the signal itself.
    let position = signal(None::<super::Slot>);
    let focus = super::Focus::on(position);
    // The neutral anchor the arrows leave the platform's keyboard focus on:
    // a stale Tab focus would otherwise press the control or row it was on
    // when Enter or Space arrives. It is one transparent, labelled point
    // that paints only its reserved ring; among the shell's own stops it
    // comes last.
    let anchor = element_ref();
    // The Now Playing close control's ref is made here, once, not inside the
    // branch's `dynamic`: a ref made in the dynamic's scope is gone with the
    // rebuild, while this one carries the node a keyboard open focuses.
    let now_playing_close = element_ref();
    // The stage's measured width, so the Up Next card clamps inside the stage
    // rectangle rather than the whole middle.
    let stage_width = signal(0.0_f32);
    keyboard(model, state, position, search, list, tree, anchor);
    normalize_focus(state, position);
    let nav = state.nav;
    let editing = state.smart_editing;
    let left_tab = state.left_tab;
    let branch = computed(move || ShellBranch::of(&nav.get(), editing.get(), left_tab.get()));
    // Now Playing's own answer to "is the queue panel wanted here": a memo on
    // the one field that decides it, so a selection or a stage switch with
    // the panel open never rebuilds — and resets — the panel's own list.
    let now_playing = computed(move || nav.get().view_mode == ViewMode::NowPlaying);

    view()
        .flex_1()
        .flex_col()
        .test_id("shell")
        .bg(move || palette.get().background)
        .text_color(move || palette.get().ink)
        .child(title_bar::bar(model, &search, focus))
        // The stage and every floating layer that belongs to it share one
        // box, so Up Next is placed against the stage's own edges and takes
        // no height from it: opening it must not move the columns it covers.
        .child(view().flex_1().relative().child(middle(
            model,
            state,
            focus,
            list,
            tree,
            now_playing_close,
            branch,
            now_playing,
            stage_width,
        )))
        .child(player_bar::bar(model, state, focus, search))
        // The shell sheets (the keyboard reference, the license sheet, the
        // enlarged spectrogram popup and the enlarged cover popup): modal
        // layers that present themselves only while their flag holds.
        // Mounted here, once, so each sheet's Close ref and one-shot focus
        // request outlive every open/close rebuild.
        .child(super::sheet::sheet(state))
        .child(super::license_sheet::sheet(state))
        .child(crate::screens::fidelity::spectrogram_popup(model, state))
        .child(crate::screens::inspector::cover_popup(model, state))
        // The neutral anchor, last in tree order: one transparent point out
        // of the layout's flow. A zero-sized view is not `shown`, so the
        // focus call would ignore it; a point is shown, paints no fill and
        // takes no pointer. It is a real Tab stop — labelled, with the same
        // reserved ring as every other stop — so Tab and Shift+Tab can land
        // on it, while the arrow steps use it only as the platform focus's
        // resting place.
        .child(tab_ring(
            view()
                .element_ref(&anchor)
                .focusable(true)
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(tokens::FOCUS_ANCHOR))
                .h(px(tokens::FOCUS_ANCHOR))
                .test_id("focus-anchor")
                .label(tr(ShellKey::LayoutKeyboardFocus))
                .pointer_events(PointerEvents::BoxNone),
            palette,
        ))
        .on_file_drop(move |event: &FileDropEvent| {
            crate::platform::library_paths::accept_drop(model, state, &event.uris);
        })
}

/// The Up Next panel where it belongs: the stage's lower right, hanging off
/// the player bar's top edge, out of the layout's flow. Opening it must not
/// resize the columns under it — the listener opens it to choose what plays
/// next, the moment they can least afford the row they were reading to move.
///
/// The layer itself takes no presses ([`PointerEvents::BoxNone`]): the card
/// inside it does, and everything the card does not cover still belongs to
/// the stage beneath.
///
/// Now Playing draws the queue's own content inline, so the panel is not
/// shown there — a second "Up Next" heading over the first one is nonsense,
/// and the player bar hides its queue toggle on that screen to match.
fn queue_layer(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    now_playing: Memo<bool>,
    stage_width: Signal<f32>,
) -> impl IntoElement {
    // One ref per queue row, made once with the shell: the panel's rows
    // reuse them across opens and closes, and the reveal effect lives with
    // the shell instead of inside the rebuild.
    let row_refs = crate::screens::queue::refs();
    crate::screens::queue::reveal(focus, row_refs.clone());
    dynamic(move || {
        if !state.queue_open.get() || now_playing.get() {
            return view().into_element();
        }
        let measured = stage_width.get();
        let available = if measured > 0.0 {
            measured - 2.0 * tokens::SPACE_LG
        } else {
            tokens::QUEUE_PANEL_W
        };
        let width = tokens::QUEUE_PANEL_W.min(available.max(tokens::QUEUE_PANEL_W.min(0.0)));
        view()
            .absolute()
            .left(px(tokens::SPACE_LG))
            .right(px(tokens::SPACE_LG))
            .bottom(px(tokens::SPACE_LG))
            .flex_row()
            .items_end()
            .justify_end()
            .pointer_events(PointerEvents::BoxNone)
            .child(crate::screens::queue::panel(
                model,
                state,
                focus,
                row_refs.clone(),
                width,
            ))
            .into_element()
    })
}

/// Which top-level surface the stage slot mounts. It names only the fields
/// that change the surface itself, so a selection write inside the browse
/// columns leaves the composed tree mounted and the columns' `each` diffs in
/// place instead of remounting every column.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellBranch {
    /// The Smart Playlist editor on the stage: the `+` route's new draft or a
    /// saved list's Edit. It is a stage occupant of its own, so it wins over
    /// whichever View the nav names.
    SmartEditor,
    NowPlaying,
    Settings,
    /// The Duplicate Tracks split stage owned by the active Duplicates tab.
    DuplicateTracks,
    Playlist(PlaylistId),
    SmartList(SmartPlaylistKind),
    CustomList(PlaylistId),
    /// The Playlists tab with no playlist to show: its stage empty state.
    PlaylistsEmpty,
    Folders,
    Section(LibrarySection),
    /// The Flagged Tracks review owned by the Flagged Tracks tab.
    Flagged,
}

impl ShellBranch {
    /// The branch the view state names.
    fn of(nav: &NavView, smart_editing: bool, left_tab: LeftTab) -> Self {
        if smart_editing {
            return Self::SmartEditor;
        }
        if nav.view_mode == ViewMode::NowPlaying {
            return Self::NowPlaying;
        }
        match left_tab {
            LeftTab::Library => {
                if nav.browse_mode == BrowseMode::Folders {
                    Self::Folders
                } else {
                    Self::Section(nav.library_section)
                }
            }
            LeftTab::SmartLists => match &nav.open {
                Some(OpenedList::SmartList(kind)) => Self::SmartList(*kind),
                Some(OpenedList::CustomList(id)) => Self::CustomList(id.clone()),
                _ => Self::SmartList(SmartPlaylistKind::RecentlyAdded),
            },
            LeftTab::Playlists => match &nav.open {
                Some(OpenedList::Playlist(id)) => Self::Playlist(id.clone()),
                _ => Self::PlaylistsEmpty,
            },
            LeftTab::Duplicates => Self::DuplicateTracks,
            LeftTab::Flagged => Self::Flagged,
            LeftTab::Settings => Self::Settings,
        }
    }
}

/// The middle region: left tool rail, optional left pane, elastic stage,
/// optional Properties pane and right tool rail. The branch memo picks the
/// stage surface; Up Next and toasts float over the stage rectangle. `flex_1`
/// is load-bearing: without it the region sizes to its children and the stage
/// collapses to nothing (P0 correction 21).
#[allow(
    clippy::too_many_arguments,
    reason = "one builder per shell region takes the shared model, state, focus and refs"
)]
fn middle(
    model: Stored<UiModel>,
    state: UiState,
    focus: super::Focus,
    list: ElementRef,
    tree: ElementRef,
    now_playing_close: ElementRef,
    branch: Memo<ShellBranch>,
    now_playing: Memo<bool>,
    stage_width: Signal<f32>,
) -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .child(super::tool_tabs::rail(model, state, focus))
        .child(dynamic(move || {
            if state.left_pane_open.get() {
                sidebar::pane(model, state, focus)
            } else {
                view().into_element()
            }
        }))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .relative()
                .flex_row()
                .on_layout(move |bounds: &Bounds<Points>| {
                    let width = bounds.size.width.0;
                    if (stage_width.get_untracked() - width).abs() > 0.5 {
                        stage_width.set(width);
                    }
                })
                .child(dynamic(move || match branch.get() {
                    ShellBranch::DuplicateTracks => {
                        crate::screens::duplicate_tracks::screen(model, state, focus).into_element()
                    }
                    ShellBranch::SmartEditor => {
                        crate::screens::smart_playlists::editor::screen(model, state).into_element()
                    }
                    ShellBranch::NowPlaying => {
                        crate::screens::now_playing::screen(model, state, focus, now_playing_close)
                            .into_element()
                    }
                    ShellBranch::Settings => {
                        crate::screens::settings::screen(model, state).into_element()
                    }
                    ShellBranch::Playlist(_) => {
                        crate::screens::playlists::stage(model, state, focus).into_element()
                    }
                    ShellBranch::SmartList(_) | ShellBranch::CustomList(_) => {
                        crate::screens::smart_playlists::stage(model, state, focus).into_element()
                    }
                    ShellBranch::PlaylistsEmpty => {
                        crate::screens::playlists::empty_stage(model, state).into_element()
                    }
                    ShellBranch::Folders => {
                        folders::stage(model, state, tree, focus).into_element()
                    }
                    ShellBranch::Section(section) => match section {
                        LibrarySection::AllTracks => {
                            crate::screens::library::list::stage(model, state, list, focus)
                                .into_element()
                        }
                        _ => crate::screens::library::browse::stage(
                            model, state, section, list, focus,
                        )
                        .into_element(),
                    },
                    ShellBranch::Flagged => {
                        crate::screens::library::flagged::screen(model, state, focus).into_element()
                    }
                }))
                .child(queue_layer(model, state, focus, now_playing, stage_width))
                .child(super::toasts::layer(state, focus)),
        )
        // The shared 300 px right-pane slot: `panel` dispatches its content
        // by the active right tab, so Properties and Fidelity share one
        // open/folded state and one fixed width beside the stage.
        .child(crate::screens::inspector::panel(model, state))
        .child(crate::screens::inspector::rail(model, state, focus))
}
/// The one cursor-hygiene effect: it observes every signal that can move a
/// segment's shape and maps the current cursor onto the live shape — the
/// chrome's availability, a shrunken listing, a column that emptied, a
/// closed queue. A nav move or a left-tab switch is a stage switch: stage
/// and queue rows belong to the outgoing stage, so they clear while the
/// chrome and sidebar slots survive (clamped if their own shape moved). The
/// left tab is tracked beside the nav because two tabs can share identical
/// view fields (Library and Duplicates both land on the Library view).
///
/// The read of `position` is untracked and the write is skipped when the
/// normalized slot is unchanged, so the effect never retriggers itself.
fn normalize_focus(state: UiState, position: Signal<Option<super::Slot>>) {
    let last_nav = stored(None::<NavView>);
    let last_tab = stored(None::<LeftTab>);
    effect(move || {
        let nav = state.nav.get();
        let tab = state.left_tab.get();
        // Every signal whose write can change the shape: the search needle
        // shrinks the flat listing, a detail replaces a list's rows, the
        // fold empties the sidebar, a folder expands or collapses, and the
        // queue opens or closes under a queue row.
        let _ = state.search.get();
        let _ = state.queue_open.get();
        let _ = state.playlist_detail.get();
        let _ = state.smart_list_detail.get();
        let _ = state.custom_list_total.get();
        let _ = state.folder_open.get();
        // A toast leaving the stack retires the Toast chrome slot: the
        // cursor clamps back to Settings instead of standing on nothing.
        let _ = state.toasts.get();
        // The folder tree's flattened targets are the shape its cursor is
        // clamped against: a query, an expansion or a refresh rewrites them.
        let _ = state.folder_targets.get();
        // The Duplicate Tracks view changes the stage shape whenever its
        // group list or selection moves.
        let _ = state.duplicates.get();
        let _ = state.duplicate_selected.get();
        let switched = last_nav.replace(Some(nav.clone())) != Some(nav.clone())
            || last_tab.replace(Some(tab)) != Some(tab);
        let at = position.get_untracked();
        let shape = super::shape(&state);
        // A browse drill's nav write is a stage switch, so the ordinary rule
        // would clear the cursor. The handler names the column it opened in
        // the one-shot request instead: write it now, and the next normalize
        // pass (once the pump publishes the column's rows) clamps it if that
        // column turned out to be empty. The request is cleared either way,
        // and every other nav change keeps the ordinary clear.
        if let Some(requested) = state.focus_request.get_untracked() {
            state.focus_request.set(None);
            let requested = super::slot_of_request(requested);
            if Some(requested) != at {
                position.set(Some(requested));
            }
            return;
        }
        let kept = if switched {
            match at {
                Some(super::Slot::Stage { .. } | super::Slot::Queue(_)) | None => None,
                Some(surviving) => Some(surviving),
            }
        } else {
            at
        };
        let next = super::normalize(kept, &shape);
        if next != at {
            position.set(next);
        }
    });
}

/// Whether a shell sheet owns the keyboard right now — the keyboard
/// reference, the license sheet, the enlarged spectrogram popup or the
/// enlarged cover popup, whichever is open (only one ever is). While one
/// shows, the global map stands down: only that sheet's own controls, Escape
/// and the openers act, so pressing Down or M does not move or toggle the app
/// behind the sheet.
fn sheet_covers(state: UiState) -> bool {
    super::sheet::is_open(state)
        || super::license_sheet::is_open(state)
        || crate::screens::fidelity::is_spectrogram_open(state)
        || crate::screens::inspector::is_cover_open(state)
}

/// The global shortcuts: Space toggles playback exactly like the egui
/// frame's `apply_keyboard` (pause while playing, resume otherwise — a
/// stopped session stays stopped, the play button is the one that starts
/// one) unless a traversal-focused row holds it, where Space and Enter
/// activate the focused row like the egui frame's keyboard did on its
/// focused widget; Ctrl+K retargets the Library listing and focuses the
/// search field; Escape is one `When::Always` delegation to
/// [`super::escape::handle`], whose documented order owns the search query,
/// the field's visible text, every open band and the traversal cursor; the
/// arrows step the traversal — the chrome ring, the sidebar rows and the
/// track list's rows as one sequence (the egui rows took no arrow
/// traversal; the list segment is the nsh frame's own, recorded in the N6
/// trail). Nothing here writes a bridge signal except the traversal's own
/// handles and the search flow's (the handlers own those signals the way
/// the sidebar's selection writes own theirs): the transport dispatch
/// reads the session through the model, and the activations write the
/// signals their handlers own.
#[allow(clippy::type_complexity, clippy::too_many_lines)]
fn keyboard(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<super::Slot>>,
    search: ElementRef,
    list: ElementRef,
    tree: ElementRef,
    anchor: ElementRef,
) {
    // The step's shape is read fresh every time: the fold and the playlists
    // move the sidebar count, the listing moves the stage's rows, the nav
    // moves which chrome slots exist.
    let reveal = list;
    let step_traversal = move |dir: super::Dir| {
        if sheet_covers(state) {
            return;
        }
        // The folder tree's own Left/Right grammar runs before the generic
        // step: expanding, entering the first child and climbing to the
        // parent are tree moves, not column moves. The hook declines every
        // key it does not own, so the other stages keep the generic rules.
        if let Some(next) = folders::tree_step(model, state, focus, dir) {
            focus.set(Some(next));
            // The arrows own the cursor; leaving the platform's keyboard
            // focus on the anchor keeps a stale Tab stop from pressing itself
            // when Enter or Space arrives.
            anchor.focus();
            if let super::Slot::Stage { row, .. } = next {
                folders::reveal_focused(tree, state, row);
            }
            return;
        }
        let shape: super::Shape = super::shape(&state);
        let next = super::step(focus.get(), dir, &shape);
        focus.set(next);
        // The arrows own the cursor; leaving the platform's keyboard focus
        // on the anchor keeps a stale Tab stop from pressing itself when
        // Enter or Space arrives.
        anchor.focus();
        if let Some(super::Slot::Stage { row, .. }) = next
            && !crate::screens::duplicate_tracks::stage_active(&state)
            && !folders::reveal_focused(tree, state, row)
            // The shell's one ref is the flat listing's. A browse stage's
            // columns each reveal their own row (the column's local effect),
            // so a step there must not also scroll the Tracks column the ref
            // may hold.
            && matches!(
                riff_gui_model::stage_of(&state.nav.get_untracked()),
                Some(StageKind::Flat)
            )
        {
            super::scroll_row_into_view(reveal, row);
        }
    };

    // A chrome activation from the keyboard: the slot's own action, then —
    // only when the key opened Now Playing — a request to move the platform
    // focus into the view. The queue toggle is the same: opened from the
    // keyboard it lands the cursor on the queue segment's first row — the
    // pinned current track when one plays, the first upcoming row otherwise.
    // A pointer press calls `actions::chrome` directly, so it never moves the
    // cursor. The pointer presses also never bump the request, so a press
    // does not steal focus.
    let activate_chrome = move |slot: super::ChromeSlot| {
        if sheet_covers(state) {
            return;
        }
        let queue_was_open = state.queue_open.get_untracked();
        actions::chrome(model, state, slot, search);
        if slot == super::ChromeSlot::Queue && !queue_was_open {
            focus.set(Some(super::Slot::Queue(0)));
            anchor.focus();
        }
        if matches!(slot, super::ChromeSlot::Info | super::ChromeSlot::Expand)
            && state.nav.get_untracked().view_mode == ViewMode::NowPlaying
        {
            state
                .now_playing_focus
                .update(|request| *request = request.wrapping_add(1));
        }
    };

    // Enter and Space activate the cursor's segment. A chrome slot runs its
    // control's own action (never the global play/pause); a stage row runs
    // Enter's selection; a queue row plays now (the pinned row is inert).
    // With no cursor, Space keeps the global play/pause and Enter does
    // nothing.
    on_key("space", move |_| {
        if sheet_covers(state) {
            return;
        }
        match focus.get_untracked() {
            Some(super::Slot::Chrome(slot)) => activate_chrome(slot),
            Some(super::Slot::Rail(tab)) => super::tool_tabs::activate_at(model, state, tab),
            Some(super::Slot::Sidebar(row)) => sidebar::activate(model, row),
            Some(super::Slot::RightRail(at)) => {
                crate::screens::inspector::activate_at(model, state, at);
            }
            Some(super::Slot::Stage { .. } | super::Slot::Queue(_)) => {
                actions::row(model, state, focus, RowVerb::Activate);
            }
            None => play_pause(model),
        }
    });
    on_key("enter", move |_| {
        if sheet_covers(state) {
            return;
        }
        match focus.get_untracked() {
            Some(super::Slot::Chrome(slot)) => activate_chrome(slot),
            Some(super::Slot::Rail(tab)) => super::tool_tabs::activate_at(model, state, tab),
            Some(super::Slot::Sidebar(row)) => sidebar::activate(model, row),
            Some(super::Slot::RightRail(at)) => {
                crate::screens::inspector::activate_at(model, state, at);
            }
            Some(super::Slot::Stage { .. } | super::Slot::Queue(_)) => {
                actions::row(model, state, focus, RowVerb::Activate);
            }
            None => {}
        }
    });
    // Ctrl+U makes Up Next a keyboard surface: the panel is open (if it was
    // not) and the cursor is on its first row — the pinned current track
    // when one plays, the first upcoming row otherwise. On Now Playing the
    // same segment is that screen's inline block, so the cursor lands there
    // with or without the floating panel.
    on_key("ctrl+u", move |_| {
        if sheet_covers(state) {
            return;
        }
        if !state.queue_open.get_untracked() {
            riff_gui_bridge::runtime::toggle_queue_open(model, state);
        }
        focus.set(Some(super::Slot::Queue(0)));
        anchor.focus();
    });
    // Ctrl+B toggles the left pane without changing the active tab or
    // stage; the pane is an in-flow column, so the stage follows the cut.
    on_key("ctrl+b", move |_| {
        if !sheet_covers(state) {
            super::tool_tabs::toggle_pane(model, state);
        }
    });
    // Ctrl+I names Properties: with Properties active it toggles the right
    // pane; with Fidelity active it activates Properties and opens the pane.
    // Folding while a tag edit is open cancels the editor.
    on_key("ctrl+i", move |_| {
        if sheet_covers(state) {
            return;
        }
        crate::screens::inspector::toggle_properties(model, state);
    });
    // The focused row's verbs: play, play next, add to queue, the favorite
    // toggle, and the context menu that names the same actions. The screens
    // behind the row own their data read; the action seam owns the dispatch.
    for (key, verb) in [
        ("ctrl+enter", RowVerb::Play),
        ("shift+enter", RowVerb::PlayNext),
        ("ctrl+shift+enter", RowVerb::AddToQueue),
        ("f", RowVerb::Favorite),
        ("shift+f10", RowVerb::Menu),
    ] {
        on_key(key, move |_| {
            if sheet_covers(state) {
                return;
            }
            actions::row(model, state, focus, verb);
        });
    }
    // Reorder verbs: Alt+Up/Down moves the focused left-rail tab one slot
    // (keeping the cursor on it), or a focused playlist entry, Delete and
    // Backspace remove the focused entry. Every other surface's arm is a
    // no-op.
    for (key, dir) in [("alt+up", super::Dir::Up), ("alt+down", super::Dir::Down)] {
        on_key(key, move |_| {
            if sheet_covers(state) {
                return;
            }
            if let Some(super::Slot::Rail(at)) = focus.get_untracked() {
                super::tool_tabs::move_by_keyboard(model, state, super::Focus::on(focus), at, dir);
                return;
            }
            let verb = match dir {
                super::Dir::Up => RowVerb::ReorderUp,
                _ => RowVerb::ReorderDown,
            };
            actions::row(model, state, focus, verb);
        });
    }
    for key in ["delete", "backspace"] {
        on_key(key, move |_| {
            if sheet_covers(state) {
                return;
            }
            actions::row(model, state, focus, RowVerb::Remove);
        });
    }
    // The global transport shortcuts. Each performs its button's own
    // `ui_transport` call and takes the same session lock, so the keys and
    // the bar cannot disagree about the fact they produce.
    on_key("ctrl+right", move |_| {
        if !sheet_covers(state) {
            model.with(|m| m.rt.ui_transport.next());
        }
    });
    on_key("ctrl+left", move |_| {
        if !sheet_covers(state) {
            model.with(|m| m.rt.ui_transport.previous());
        }
    });
    on_key("shift+right", move |_| {
        if !sheet_covers(state) {
            seek_by(model, state, 5.0);
        }
    });
    on_key("shift+left", move |_| {
        if !sheet_covers(state) {
            seek_by(model, state, -5.0);
        }
    });
    on_key("ctrl+up", move |_| {
        if !sheet_covers(state) {
            riff_gui_bridge::runtime::nudge_volume(model, 0.05);
        }
    });
    on_key("ctrl+down", move |_| {
        if !sheet_covers(state) {
            riff_gui_bridge::runtime::nudge_volume(model, -0.05);
        }
    });
    on_key("m", move |_| {
        if !sheet_covers(state) {
            toggle_mute(model);
        }
    });
    // Tab and Shift+Tab own the platform's focus and nothing in the app:
    // the cursor clears (only the native ring shows), and `pass_through`
    // lets the key still move the focus.
    for key in ["tab", "shift+tab"] {
        on_key_with(
            key,
            nsh_core::element::KeyOptions {
                when: When::Always,
                pass_through: true,
                ..nsh_core::element::KeyOptions::default()
            },
            move |_| {
                if !sheet_covers(state) {
                    focus.set(None);
                }
            },
        );
    }
    // Ctrl+K lands the Library listing the query filters, then puts the
    // keyboard in the field: the retarget is the same one a first
    // (non-empty) keystroke takes, so both paths agree. A dirty smart-list
    // draft keeps the stage and asks in its discard band instead.
    on_key("mod+k", move |_| {
        if sheet_covers(state) {
            return;
        }
        let landed = crate::screens::library::search::retarget(model, state);
        focus.set(None);
        if landed {
            search.focus();
        }
    });
    // The keyboard reference: F1 and `?` open it from anywhere. `Auto` is
    // the right gate for both — F-keys fire even over a focused field, and
    // `?` is an editing character there, so typing a question mark stays
    // typing.
    for key in ["f1", "shift+/"] {
        on_key(key, move |_| super::sheet::open(state));
    }
    // Escape, wherever the focus is (`When::Always`): a native field owns
    // its keys and the raw `on_key_down` path is dead on desktops, so the
    // one shell-root dispatcher is the only Escape path — the same one a
    // field-focused Escape takes. The order lives in `escape.rs`.
    let search_ref = search;
    on_key_with(
        "escape",
        nsh_core::element::KeyOptions {
            when: When::Always,
            ..nsh_core::element::KeyOptions::default()
        },
        move |_| super::escape::handle(model, state, focus, search_ref),
    );
    on_key("left", move |_| step_traversal(super::Dir::Left));
    on_key("right", move |_| step_traversal(super::Dir::Right));
    on_key("up", move |_| step_traversal(super::Dir::Up));
    on_key("down", move |_| step_traversal(super::Dir::Down));
    #[cfg(debug_assertions)]
    debug_keys(model, state, list);
    #[cfg(not(debug_assertions))]
    let _ = list;
}

/// The global Space binding with no traversal cursor: pause while playing,
/// resume otherwise. A stopped session stays stopped; the play button is the
/// one that starts one, the egui frame's `apply_keyboard`.
fn play_pause(model: Stored<UiModel>) {
    model.with(|m| {
        let session = m.rt.playback.lock_or_recover();
        if session.playback_state == riff_backend::app::state::PlaybackState::Playing {
            m.rt.ui_transport.pause();
        } else {
            m.rt.ui_transport.resume();
        }
    });
}

/// Seek by `delta` seconds from the view's position, clamped to the track.
/// Without a known duration there is nothing to clamp against, so the
/// shortcut is a no-op rather than the transport's fall-back to the start.
fn seek_by(model: Stored<UiModel>, state: UiState, delta: f32) {
    let view = state.playback.get_untracked();
    let Some(duration) = view.duration_secs else {
        return;
    };
    let target = (view.position_secs + delta).clamp(0.0, duration);
    model.with(|m| {
        let session = m.rt.playback.lock_or_recover();
        m.rt.ui_transport.seek(&session, target);
    });
}

/// Toggle mute through the same session lock the Mute button takes.
fn toggle_mute(model: Stored<UiModel>) {
    model.with(|m| {
        m.rt.ui_transport
            .toggle_mute(&mut m.rt.playback.lock_or_recover());
    });
}

/// Debug-only evidence levers: one row per action, every key that fires it.
/// Each action performs its control's own write, so the screenshots record the
/// production state rather than a special path; release builds carry none of
/// them.
///
/// Two spellings reach most levers because Windows folds Ctrl+Alt into
/// `AltGr`, which `SendKeys` cannot produce: the `mod+alt+*` forms are the
/// readable ones, the `mod+shift+*` forms the evidence drive's reliable ones.
/// The page keys open Settings on the page they name, so a row never depends
/// on another row having been pressed first.
#[cfg(debug_assertions)]
fn debug_keys(model: Stored<UiModel>, state: UiState, list: ElementRef) {
    type Lever = fn(Stored<UiModel>, UiState, ElementRef);
    const LEVERS: &[(&[&str], Lever)] = &[
        // The perf drive's jump (N6 evidence): the production UI has no deep
        // jump affordance, so the drive script lands the list on a deep row
        // before timing its scroll steps.
        (&["mod+alt+j"], jump_deep),
        (&["mod+alt+n"], debug_toggle_now_playing),
        (&["mod+alt+q"], toggle_queue),
        (&["mod+alt+s"], open_settings),
        (
            &["mod+alt+p", "mod+alt+shift+p", "mod+shift+p"],
            new_playlist,
        ),
        (
            &["mod+alt+m", "mod+alt+shift+m", "mod+shift+m"],
            new_smart_list,
        ),
    ];
    const PAGE_KEYS: &[(SettingsPage, [&str; 2])] = &[
        (SettingsPage::Library, ["mod+alt+shift+1", "mod+shift+1"]),
        (SettingsPage::Playback, ["mod+alt+shift+2", "mod+shift+2"]),
        (SettingsPage::Appearance, ["mod+alt+shift+3", "mod+shift+3"]),
        (SettingsPage::Language, ["mod+alt+shift+4", "mod+shift+4"]),
        (SettingsPage::Advanced, ["mod+alt+shift+5", "mod+shift+5"]),
        (SettingsPage::About, ["mod+alt+shift+6", "mod+shift+6"]),
    ];
    for &(keys, action) in LEVERS {
        for &key in keys {
            on_key(key, move |_| action(model, state, list));
        }
    }
    for &(page, keys) in PAGE_KEYS {
        for key in keys {
            on_key(key, move |_| {
                open_settings_page(model, state, page);
            });
        }
    }
}

#[cfg(debug_assertions)]
fn jump_deep(_: Stored<UiModel>, _: UiState, list: ElementRef) {
    list.scroll_to_index(40000, percentage(0.5), px(0.0), false);
}

#[cfg(debug_assertions)]
fn debug_toggle_now_playing(model: Stored<UiModel>, state: UiState, _: ElementRef) {
    actions::toggle_now_playing(model, state);
}

#[cfg(debug_assertions)]
fn toggle_queue(model: Stored<UiModel>, state: UiState, _: ElementRef) {
    riff_gui_bridge::runtime::toggle_queue_open(model, state);
}

#[cfg(debug_assertions)]
fn open_settings(model: Stored<UiModel>, state: UiState, _: ElementRef) {
    crate::screens::settings::open(model, state);
}

#[cfg(debug_assertions)]
fn open_settings_page(model: Stored<UiModel>, state: UiState, page: SettingsPage) {
    crate::screens::settings::open(model, state);
    state.settings_page.set(page);
}

#[cfg(debug_assertions)]
fn new_playlist(_: Stored<UiModel>, state: UiState, _: ElementRef) {
    state.playlist_creating.set(true);
}

#[cfg(debug_assertions)]
fn new_smart_list(_: Stored<UiModel>, state: UiState, _: ElementRef) {
    crate::screens::smart_playlists::editor::create_new(state);
}

/// Launch: give the window the frame the store carries once the platform
/// reports it. A full position and size restore as a placement
/// (`set_placement`, which fits the frame onto the displays there are now
/// and re-maximizes when the row says so); a size alone resizes in place; a
/// store the frontend never saved leaves the window as `AppOptions` opened
/// it. The same effect then reports the window's frame to `Preferences`: no
/// signal write and no store write here, because the next pump tick's
/// diff-commit sees the row's geometry columns differ and saves, exactly
/// like a session mutation. Off desktops `state()` is `None` and the effect
/// waits.
fn restore_window_geometry(model: Stored<UiModel>) {
    let window = current_window();
    let restored = stored(false);
    let last = stored(None::<WindowGeometry>);
    effect(move || {
        let Some(state) = window.state() else { return };
        if !restored.replace(true) {
            let saved = model.with(|m| m.rt.preferences.window_geometry());
            if let Some(placement) = placement_of(saved) {
                window.set_placement(placement);
                return;
            }
            if let (Some(width), Some(height)) = (saved.width, saved.height) {
                window.set_bounds(WindowFrame {
                    width: Some(px(width)),
                    height: Some(px(height)),
                    ..WindowFrame::default()
                });
                return;
            }
        }
        let geometry = geometry_of(state.placement);
        if last.replace(Some(geometry)) != Some(geometry) {
            model.with(|m| m.rt.preferences.set_window_geometry(geometry));
        }
    });
}

/// The persisted row's placement: a mode plus the normal bounds. `None`
/// while any part of the frame is unknown, so a partial row never
/// invents an origin.
#[must_use]
pub fn placement_of(geometry: WindowGeometry) -> Option<WindowPlacement> {
    let (Some(x), Some(y), Some(width), Some(height)) =
        (geometry.x, geometry.y, geometry.width, geometry.height)
    else {
        return None;
    };
    let mode = if geometry.maximized {
        WindowMode::Maximized
    } else {
        WindowMode::Normal
    };
    Some(WindowPlacement::new(
        mode,
        Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
    ))
}

/// The row's geometry, out of the window's own placement record — the
/// normal-mode bounds (what a maximized window returns to) and the mode.
#[must_use]
pub fn geometry_of(placement: WindowPlacement) -> WindowGeometry {
    WindowGeometry {
        x: Some(placement.bounds.origin.x.0),
        y: Some(placement.bounds.origin.y.0),
        width: Some(placement.bounds.size.width.0),
        height: Some(placement.bounds.size.height.0),
        maximized: placement.mode == WindowMode::Maximized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_geometry_round_trips_through_a_placement() {
        let geometry = WindowGeometry {
            x: Some(64.0),
            y: Some(32.0),
            width: Some(1200.0),
            height: Some(800.0),
            maximized: true,
        };
        let placement = placement_of(geometry).expect("a full geometry restores");
        assert_eq!(geometry_of(placement), geometry);
        assert_eq!(placement.mode, WindowMode::Maximized);
    }

    #[test]
    fn a_partial_geometry_has_no_placement() {
        let geometry = WindowGeometry {
            x: Some(64.0),
            ..WindowGeometry::default()
        };
        assert_eq!(placement_of(geometry), None);
    }
}
