//! The sidebar: the port of the egui nav panel's behavior —
//! `ui/app.rs`'s `render_library_sidebar` and `ui/frame.rs`'s
//! `apply_sidebar_action` — with the wording `features.md`'s Library
//! Explorer Panel entry gives. LIBRARY, SMART LISTS and PLAYLISTS rows
//! carry their live counts (the pump's [`SidebarView`]) and write their
//! selections: the session's view fields through the guard, the open-list
//! slots through the nav signal, both from one [`apply`]. The active row's
//! band reads the nav signal, so it survives a pump tick without any
//! session lock in a render binding.

use nsh_base::input;
use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{BrowseMode, LibrarySection, LibrarySession, ViewMode};
use riff_backend::domain::{PlaylistId, SmartPlaylistKind};

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::{
    CustomListRow, LeftTab, LibraryMemory, OpenedList, SettingsPage, SidebarView,
    SmartListSelection,
};
use crate::theme::Palette;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{Focus, Slot, ring_when, tab_ring};

/// The rows' selection identity: what one nav row opens, exactly the egui
/// sidebar's action set (`SidebarAction::Navigate`, `NavigateFolders`,
/// `OpenSmartList`, the playlist row's Open). The rows' create/rename/
/// delete flows are N10's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SidebarTarget {
    /// A LIBRARY row: the browser variant it opens.
    Section(LibrarySection),
    /// The Folders row: the browse mode it switches to.
    Folders,
    /// The Flagged Tracks row (Advanced mode): the review it opens over the
    /// Library view.
    Flagged,
    /// A SMART LISTS row: the built-in list it opens.
    SmartList(SmartPlaylistKind),
    /// A saved custom smart list row.
    CustomList(PlaylistId),
    /// A PLAYLISTS row: the list it opens.
    Playlist(PlaylistId),
    /// A SETTINGS row: the page it selects in place.
    SettingsPage(SettingsPage),
}

/// One nav row's facts: what it opens, what it paints. The one model the
/// render and the keyboard traversal share, so both agree on the display
/// order and the row count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavRow {
    pub(crate) target: SidebarTarget,
    pub(crate) label: String,
    pub(crate) glyph: Option<Icon>,
    /// The live count shown right-aligned in muted ink; `None` paints no
    /// count (a custom list's rules decide its total, so its row keeps the
    /// label alone).
    pub(crate) count: Option<usize>,
}

/// The LIBRARY rows, in `features.md`'s order.
const LIBRARY_ROWS: [(LibrarySection, &str, Icon); 4] = [
    (LibrarySection::AllTracks, "All Tracks", Icon::ListMusic),
    (LibrarySection::Artists, "Artists", Icon::Music),
    (LibrarySection::Albums, "Albums", Icon::Disc),
    (LibrarySection::Genres, "Genres", Icon::LayoutGrid),
];

/// The smart lists a library shows, the egui sidebar's gate: the four core
/// lists always, Never Played and Lost Gems behind Advanced mode
/// (`ui/app.rs`'s `smart_list_kinds`).
pub(crate) fn smart_list_kinds(advanced: bool) -> Vec<SmartPlaylistKind> {
    const CORE: [SmartPlaylistKind; 4] = [
        SmartPlaylistKind::RecentlyAdded,
        SmartPlaylistKind::RecentlyPlayed,
        SmartPlaylistKind::MostPlayed,
        SmartPlaylistKind::Favorites,
    ];
    if !advanced {
        return CORE.to_vec();
    }
    let mut kinds = CORE.to_vec();
    kinds.push(SmartPlaylistKind::NeverPlayed);
    kinds.push(SmartPlaylistKind::LostGems);
    kinds
}

/// The smart list's glyph: one mark per kind, so the rows read apart at a
/// glance. Only custom lists keep the sparkles; their rules are open-ended
/// and no single kind names them.
fn smart_glyph(kind: SmartPlaylistKind) -> Icon {
    match kind {
        SmartPlaylistKind::Favorites => Icon::Heart,
        SmartPlaylistKind::RecentlyAdded => Icon::Plus,
        SmartPlaylistKind::MostPlayed => Icon::ListMusic,
        SmartPlaylistKind::RecentlyPlayed => Icon::RefreshCw,
        SmartPlaylistKind::NeverPlayed => Icon::Music,
        SmartPlaylistKind::LostGems => Icon::Sparkles,
    }
}

/// The smart list's total as the sidebar carries it; a kind the counts read
/// missed reads as `0`, never as absent (the egui sidebar's `smart_count`).
fn smart_count(view: &SidebarView, kind: SmartPlaylistKind) -> usize {
    view.smart_lists
        .iter()
        .find(|(known, _)| known == &kind)
        .map_or(0, |(_, total)| *total)
}

/// The LIBRARY pane's rows: All Tracks, Artists, Albums, Genres and Folders,
/// with their live counts and no section heading — and, in Advanced mode,
/// the Flagged Tracks review after them, carrying its live flagged count.
pub(crate) fn library_rows(view: &SidebarView, advanced: bool) -> Vec<NavRow> {
    let mut rows: Vec<NavRow> = LIBRARY_ROWS
        .iter()
        .map(|(section, label, glyph)| NavRow {
            target: SidebarTarget::Section(*section),
            label: (*label).to_owned(),
            glyph: Some(*glyph),
            count: Some(count_of(view, *section)),
        })
        .collect();
    rows.push(NavRow {
        target: SidebarTarget::Folders,
        label: "Folders".to_owned(),
        glyph: Some(Icon::Folder),
        count: Some(view.folder_roots),
    });
    if advanced {
        rows.push(NavRow {
            target: SidebarTarget::Flagged,
            label: "Flagged Tracks".to_owned(),
            glyph: Some(Icon::TriangleAlert),
            count: Some(view.flagged),
        });
    }
    rows
}

/// The SMART LISTS pane's rows: the built-in kinds the advanced flag admits,
/// then the saved custom smart playlists. Custom rows carry no count (their
/// rules decide their total).
pub(crate) fn smart_list_rows(
    view: &SidebarView,
    advanced: bool,
    custom: &[CustomListRow],
) -> Vec<NavRow> {
    let mut rows: Vec<NavRow> = smart_list_kinds(advanced)
        .into_iter()
        .map(|kind| NavRow {
            target: SidebarTarget::SmartList(kind),
            label: kind.display_name().to_owned(),
            glyph: Some(smart_glyph(kind)),
            count: Some(smart_count(view, kind)),
        })
        .collect();
    rows.extend(custom.iter().map(|list| NavRow {
        target: SidebarTarget::CustomList(list.id.clone()),
        label: list.name.clone(),
        glyph: Some(Icon::Sparkles),
        count: None,
    }));
    rows
}

/// The PLAYLISTS pane's rows: every user playlist with its live entry count.
pub(crate) fn playlist_rows(view: &SidebarView) -> Vec<NavRow> {
    view.playlists
        .iter()
        .map(|playlist| NavRow {
            target: SidebarTarget::Playlist(playlist.id.clone()),
            label: playlist.name.clone(),
            glyph: None,
            count: Some(playlist.tracks),
        })
        .collect()
}

/// The rows of one tab's pane, in display order. The keyboard traversal's
/// pane cursor indexes this list.
pub(crate) fn rows_for(
    tab: LeftTab,
    view: &SidebarView,
    advanced: bool,
    custom: &[CustomListRow],
) -> Vec<NavRow> {
    match tab {
        LeftTab::Library => library_rows(view, advanced),
        LeftTab::SmartLists => smart_list_rows(view, advanced, custom),
        LeftTab::Playlists => playlist_rows(view),
        LeftTab::Duplicates => Vec::new(),
        LeftTab::Settings => settings_page_rows(),
    }
}

/// The SETTINGS pane's rows: the five pages with their own glyphs and
/// labels, no section heading and no count.
fn settings_page_rows() -> Vec<NavRow> {
    SettingsPage::ALL
        .into_iter()
        .map(|page| NavRow {
            target: SidebarTarget::SettingsPage(page),
            label: page.label().to_owned(),
            glyph: Some(crate::screens::settings::page_icon(page)),
            count: None,
        })
        .collect()
}

/// The active tab's pane rows from the live signals.
pub(crate) fn active_pane_rows(state: &UiState) -> Vec<NavRow> {
    let view = state.sidebar.get();
    let advanced = state.settings.get().flags.advanced_mode;
    let custom = state.custom_lists.get();
    rows_for(state.left_tab.get(), &view, advanced, &custom)
}

/// The pane row count the traversal's shape reads: zero while the pane is
/// folded, so hidden rows cannot be focused. The Duplicates pane's rows are
/// its Duplicate Groups, in the same shared cursor slot.
pub(crate) fn pane_row_count(state: &UiState) -> usize {
    if !state.left_pane_open.get() {
        return 0;
    }
    if state.left_tab.get() == LeftTab::Duplicates {
        return state.duplicates.get().groups.len();
    }
    active_pane_rows(state).len()
}

/// The LIBRARY row's count: the sidebar's own field per section.
fn count_of(view: &SidebarView, section: LibrarySection) -> usize {
    match section {
        LibrarySection::AllTracks => view.tracks,
        LibrarySection::Artists => view.artists,
        LibrarySection::Albums => view.albums,
        LibrarySection::Genres => view.genres,
    }
}

/// The active tab's pane: the 280 px in-flow column beside the rail. The
/// active tab owns which rows render; the pane scrolls itself.
pub fn pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> AnyElement {
    match state.left_tab.get() {
        LeftTab::Library => library_pane(model, state, focus).into_element(),
        LeftTab::SmartLists => smart_lists_pane(model, state, focus).into_element(),
        LeftTab::Playlists => playlists_pane(model, state, focus).into_element(),
        LeftTab::Duplicates => {
            crate::screens::duplicate_tracks::pane(model, state, focus).into_element()
        }
        LeftTab::Settings => settings_pane(model, state, focus).into_element(),
    }
}

/// The SETTINGS pane: the five pages with their icons and labels, the selected
/// page on the raised band, no heading and no inner rail.
fn settings_pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    pane_shell(
        palette,
        "settings-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .role(AccessibilityRole::Tablist)
            .label("Settings pages")
            .child(dynamic(move || {
                pane_rows(model, state, focus, LeftTab::Settings)
            })),
    )
}

/// The shared pane shell: 280 px of `Wall` surface with a right hairline and
/// the scrolling body as its only child.
pub(crate) fn pane_shell(
    palette: Signal<Palette>,
    test_id: &'static str,
    body: impl IntoElement,
) -> impl IntoElement {
    view()
        .w(px(tokens::SIDEBAR_W))
        .flex_col()
        .test_id(test_id)
        .bg(move || palette.get().surface)
        .border_r(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .p(px(tokens::SPACE_LG))
        .child(body)
}

/// The LIBRARY pane: its five browse rows and nothing above them.
fn library_pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    pane_shell(
        palette,
        "library-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .role(AccessibilityRole::Tablist)
            .label("Library rows")
            .child(dynamic(move || {
                pane_rows(model, state, focus, LeftTab::Library)
            })),
    )
}

/// The SMART LISTS pane: the SMART LISTS toolbar with its New control, then
/// the built-in and custom rows.
fn smart_lists_pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    pane_shell(
        palette,
        "smart-lists-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .role(AccessibilityRole::Tablist)
            .label("Smart Lists rows")
            .child(smart_lists_toolbar(state))
            .child(dynamic(move || {
                pane_rows(model, state, focus, LeftTab::SmartLists)
            })),
    )
}

/// The PLAYLISTS pane: the PLAYLISTS toolbar with its New control, the
/// inline create row while it is open, then the playlist rows.
fn playlists_pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    pane_shell(
        palette,
        "playlists-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .role(AccessibilityRole::Tablist)
            .label("Playlists rows")
            .child(playlists_header(state))
            .child(dynamic(move || create_row(model, state)))
            .child(dynamic(move || {
                pane_rows(model, state, focus, LeftTab::Playlists)
            })),
    )
}

/// One tab's pane rows in display order, indexed by the traversal's Sidebar
/// cursor slot. Rebuilt when the counts, advanced gate or rows move; the
/// selection and the traversal ride the rows' own bindings.
fn pane_rows(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    tab: LeftTab,
) -> Vec<impl IntoElement> {
    let view = state.sidebar.get();
    let advanced = state.settings.get().flags.advanced_mode;
    let custom = state.custom_lists.get();
    rows_for(tab, &view, advanced, &custom)
        .into_iter()
        .enumerate()
        .map(|(at, row)| nav_row(model, state, focus, at, row))
        .collect()
}

/// The PLAYLISTS header with the create control, the egui section header's
/// shape.
fn playlists_header(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .test_id("sidebar-section")
        .child(
            text("PLAYLISTS")
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(tab_ring(
            view()
                .on_press(move || {
                    state.playlist_creating.update(|open| *open = !*open);
                    state.playlist_error.set(None);
                })
                .test_id("playlist-create")
                .label("New playlist")
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::Plus, tokens::ICON_INLINE, move || {
                    palette.get().ink_2
                })),
            palette,
        ))
}

/// The inline create row: a name field and Create/Cancel, with the refusal
/// line under it. Rendered only while the header's plus is engaged.
fn create_row(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.playlist_creating.get() {
        return view().into_element();
    }
    let draft = state.playlist_draft;
    let write = draft;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("playlist-create-row")
        .child(tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                // The plus opens this row to be typed in: the field takes the
                // focus as it appears, so the name can be typed straight away.
                .auto_focus(true)
                .placeholder("Playlist name")
                .test_id("playlist-name")
                .label("Playlist name")
                .role_body()
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface_2)
                .text_color(move || palette.get().ink),
            palette,
        ))
        .child(
            view()
                .flex_row()
                .gap(px(tokens::SPACE_SM))
                .child(tab_ring(
                    view()
                        .on_press(move || create_playlist(model, state))
                        .test_id("playlist-create-commit")
                        .label("Create playlist")
                        .px(px(tokens::SPACE_SM))
                        .py(px(tokens::SPACE_XS))
                        .rounded(px(tokens::RADIUS_SM))
                        .bg(move || palette.get().brand_primary)
                        .child(
                            text("Create")
                                .role_label()
                                .text_color(move || palette.get().on_brand),
                        ),
                    palette,
                ))
                .child(tab_ring(
                    view()
                        .on_press(move || {
                            state.playlist_creating.set(false);
                            state.playlist_draft.set(String::new());
                            state.playlist_error.set(None);
                        })
                        .test_id("playlist-create-cancel")
                        .label("Cancel")
                        .px(px(tokens::SPACE_SM))
                        .py(px(tokens::SPACE_XS))
                        .rounded(px(tokens::RADIUS_SM))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .child(
                            text("Cancel")
                                .role_label()
                                .text_color(move || palette.get().ink_2),
                        ),
                    palette,
                )),
        )
        .child(dynamic(move || {
            crate::screens::playlists::error_line(state)
        }))
        .into_element()
}

/// Create the drafted playlist: trim, run the built-in name rule, commit,
/// then open the new list. The store's own refusal (a name another row
/// holds) is shown verbatim.
fn create_playlist(model: Stored<UiModel>, state: UiState) {
    let name = match crate::model::judged_name(&state.playlist_draft.get(), "Enter a playlist name")
    {
        Ok(name) => name,
        Err(reason) => {
            state.playlist_error.set(Some(reason));
            return;
        }
    };
    match model.with(|m| m.rt.playlists.create_playlist(&name, &[])) {
        Ok(id) => {
            state.playlist_creating.set(false);
            state.playlist_draft.set(String::new());
            state.playlist_error.set(None);
            apply(model, SidebarTarget::Playlist(id));
        }
        Err(e) => state.playlist_error.set(Some(e.to_string())),
    }
}

/// The SMART LISTS toolbar: the small-caps name and the New smart list
/// control. Folding the Smart Lists tool is the tab's job now, so no fold
/// chevron sits beside it.
fn smart_lists_toolbar(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .test_id("sidebar-section")
        .child(
            text("SMART LISTS")
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(tab_ring(
            view()
                .on_press(move || {
                    crate::screens::smart_playlists::editor::create_new(state);
                })
                .test_id("smart-list-create")
                .label("New smart list")
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::Plus, tokens::ICON_INLINE, move || {
                    palette.get().ink_2
                })),
            palette,
        ))
}

/// A nav row: the egui `tree_row`'s anatomy — leading glyph, label, the
/// live count right-aligned in muted ink — with the selection writes and
/// the two highlights. The selection band paints the egui row's selected
/// fill (`surface_3` at rest and under hover) while [`is_active`] names the
/// row; the traversal ring paints while the key map's focus names it. The
/// accessibility state carries the selection, the band's same fact.
fn nav_row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    at: usize,
    row: NavRow,
) -> impl IntoElement {
    let palette = state.palette;
    let id = row_id(&row);
    let label = row.label.clone();
    let active_target = row.target.clone();
    let active = move || is_active(state, &active_target);
    let hover_active = active.clone();
    let label_target = row.target.clone();
    let label_active = move || is_active(state, &label_target);
    let selected_a11y = active.clone();
    let press_target = row.target.clone();
    let menu_target = row.target.clone();
    let leading = row.glyph.map_or_else(
        || {
            view()
                .w(px(tokens::ICON_INLINE))
                .h(px(tokens::ICON_INLINE))
                .into_element()
        },
        |glyph| icon(glyph, tokens::ICON_INLINE, move || palette.get().ink_2).into_element(),
    );
    let mut element = view()
        .on_press(move || apply(model, press_target.clone()))
        .test_id(&id)
        .label(label)
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || {
            if active() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash()
        .hover(|s| {
            s.bg(move || {
                if hover_active() {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        })
        .child(leading)
        .child(
            text(move || row.label.clone())
                .role_body()
                .flex_1()
                .truncate()
                .text_color(move || {
                    if label_active() {
                        palette.get().ink
                    } else {
                        palette.get().ink_2
                    }
                }),
        )
        .children(row.count.map(|count| {
            text(move || count.to_string())
                .role_label()
                .text_color(move || palette.get().ink_3)
        }));
    if let SidebarTarget::CustomList(list) = menu_target {
        element = element.on_context_menu(move |event: &ContextMenuEvent| {
            custom_list_menu(model, state, list.clone(), event.page_position);
        });
    }
    element = element.role(AccessibilityRole::Tab);
    tab_ring(
        ring_when(element, move || focus.is(Slot::Sidebar(at)), palette),
        palette,
    )
}

/// A custom list row's menu, the egui row's four choices in their old order:
/// open the rule editor, copy the list, rename it in the header band, or ask
/// the header band to confirm its deletion.
fn custom_list_menu(model: Stored<UiModel>, state: UiState, id: PlaylistId, at: Point<Points>) {
    let edit_id = id.clone();
    let duplicate_id = id.clone();
    let rename_id = id.clone();
    let delete_id = id;
    let items = vec![
        MenuItem::new("Edit").on_select(move || {
            crate::screens::smart_playlists::editor::edit_list(model, state, edit_id.clone());
        }),
        MenuItem::new("Duplicate").on_select(move || {
            crate::screens::smart_playlists::duplicate(model, state, &duplicate_id);
        }),
        MenuItem::new("Rename").on_select(move || {
            crate::screens::smart_playlists::editor::close(state);
            crate::screens::smart_playlists::editor::open_list(model, state, rename_id.clone());
            crate::screens::smart_playlists::begin_rename(state, &rename_id);
        }),
        MenuItem::new("Delete")
            .destructive(true)
            .on_select(move || {
                crate::screens::smart_playlists::request_delete(model, state, &delete_id);
            }),
    ];
    drop(popup_menu_at(items, at));
}

/// Whether the row's selection is live, the egui sidebar's highlight
/// contract: a LIBRARY row only while the Library view stands in Library
/// browse mode with no list opened over it; the Folders row while Folders
/// browse mode does and no list is opened over it; a list row while the
/// Library view stands and that list is the one opened. No row is active
/// while Settings stands, whatever list was left open behind it.
fn is_active(state: UiState, target: &SidebarTarget) -> bool {
    if let SidebarTarget::SettingsPage(page) = target {
        return state.left_tab.get() == LeftTab::Settings && state.settings_page.get() == *page;
    }
    let nav = state.nav.get();
    match target {
        SidebarTarget::Section(section) => {
            nav.view_mode == ViewMode::Library
                && nav.browse_mode == BrowseMode::Library
                && nav.open.is_none()
                && nav.library_section == *section
        }
        SidebarTarget::Folders => {
            nav.view_mode == ViewMode::Library
                && nav.browse_mode == BrowseMode::Folders
                && nav.open.is_none()
        }
        SidebarTarget::Flagged => {
            nav.view_mode == ViewMode::Library && matches!(nav.open, Some(OpenedList::Flagged))
        }
        SidebarTarget::SmartList(kind) => {
            nav.view_mode == ViewMode::Library
                && matches!(&nav.open, Some(OpenedList::SmartList(open)) if open == kind)
        }
        SidebarTarget::CustomList(id) => {
            nav.view_mode == ViewMode::Library
                && matches!(&nav.open, Some(OpenedList::CustomList(open)) if open == id)
        }
        SidebarTarget::Playlist(id) => {
            nav.view_mode == ViewMode::Library
                && matches!(&nav.open, Some(OpenedList::Playlist(open)) if open == id)
        }
        SidebarTarget::SettingsPage(_) => unreachable!("handled above"),
    }
}

/// The focused row's activation, the key map's Enter and Space on a
/// sidebar row: the same write the row's press makes. In the Duplicates pane
/// the row is a Duplicate Group index.
pub(crate) fn activate(model: Stored<UiModel>, at: usize) {
    let state = model.with(|m| m.signals());
    if state.left_tab.get_untracked() == LeftTab::Duplicates {
        let len = state.duplicates.get_untracked().groups.len();
        if at < len {
            state.duplicate_selected.set(at);
        }
        return;
    }
    let rows = active_pane_rows(&state);
    if let Some(row) = rows.into_iter().nth(at) {
        apply(model, row.target);
    }
}

/// One selection: the egui frame's write set, applied through the library
/// guard, mirrored to the nav signal outside the borrow. A selection write
/// mutates no store, so the pump's sidebar rebuild cannot see it — the
/// signal is the handler's own record of what it wrote, and the pump never
/// touches it.
///
/// The list the selection opens is one value the two sides both carry, so a
/// section write clearing the open list and a list write opening one are the
/// same line — there is no second slot to forget.
pub(crate) fn apply(model: Stored<UiModel>, target: SidebarTarget) {
    let state = model.with(|m| m.signals());
    if let SidebarTarget::SettingsPage(page) = target {
        state.settings_page.set(page);
        return;
    }
    // A view switch never silently drops a dirty smart-rule or tag draft:
    // the existing discard guard asks first and the switch waits.
    if crate::shell::tool_tabs::guard_dirty_drafts(state) {
        return;
    }
    // A row press closes the rule editor: the row names the surface that
    // takes the stage back.
    crate::screens::smart_playlists::editor::close(state);
    match target {
        SidebarTarget::Section(section) => {
            select_library_target(model, state, |library| {
                land_on_library(library, false);
                library.library_section = section;
            });
            crate::screens::library::search::clear(model, state);
        }
        SidebarTarget::Folders => {
            select_library_target(model, state, |library| {
                land_on_library(library, false);
                library.browse_mode = BrowseMode::Folders;
            });
            crate::screens::library::search::clear(model, state);
        }
        SidebarTarget::Flagged => {
            open_flagged_review(model, state);
        }
        SidebarTarget::SmartList(kind) => {
            crate::shell::tool_tabs::select_smart_list(
                model,
                state,
                SmartListSelection::Builtin(kind),
            );
            crate::screens::library::search::clear(model, state);
        }
        SidebarTarget::CustomList(id) => {
            crate::shell::tool_tabs::select_smart_list(
                model,
                state,
                SmartListSelection::Custom(id),
            );
            crate::screens::library::search::clear(model, state);
        }
        SidebarTarget::Playlist(id) => {
            // A playlist row lands on the Library view (leaving Settings or
            // Folders like every other row) but keeps the typed needle.
            crate::shell::tool_tabs::select_playlist(model, state, Some(id));
        }
        SidebarTarget::SettingsPage(_) => unreachable!("handled above"),
    }
}

/// Write a Library-section or Folders selection: the Library tab becomes
/// active, its browse memory follows the write, and the stage is the view's
/// own.
fn select_library_target(
    model: Stored<UiModel>,
    state: UiState,
    write: impl FnOnce(&mut LibrarySession),
) {
    let previous = state.left_tab.get_untracked();
    if previous == LeftTab::Library {
        crate::shell::tool_tabs::remember_library_view(state);
    }
    if previous == LeftTab::Settings {
        crate::screens::settings::entered(state);
    }
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        write(&mut library);
        m.open = None;
        nav.open = None;
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    let memory = LibraryMemory::of(&nav);
    nav_signal.set(nav);
    let switched = previous != LeftTab::Library;
    state.left_tab.set(LeftTab::Library);
    state.library_memory.set(memory);
    if switched {
        crate::shell::tool_tabs::persist_layout(model, state);
    }
}

/// Open the Flagged Tracks review from its Library-pane row: the row names
/// the surface that takes the stage back, so the Library tab becomes active
/// (remembering the browse view it leaves) and the review opens over the
/// Library view — the `write_open` pattern with the review in the open slot.
/// Unlike a section write, the open list stands: the review is the stage
/// until another row or Escape replaces it.
fn open_flagged_review(model: Stored<UiModel>, state: UiState) {
    let previous = state.left_tab.get_untracked();
    if previous == LeftTab::Library {
        crate::shell::tool_tabs::remember_library_view(state);
    }
    if previous == LeftTab::Settings {
        crate::screens::settings::entered(state);
    }
    crate::screens::library::search::clear(model, state);
    crate::shell::tool_tabs::write_open(model, state, Some(OpenedList::Flagged));
    state.left_tab.set(LeftTab::Library);
    // The review is not a browse view: the tab's memory keeps whatever the
    // Library stage last showed (an all-tracks default when none stands).
    if switched_from(previous) {
        crate::shell::tool_tabs::persist_layout(model, state);
    }
}

/// Whether the tab switched and the layout must persist — the one-line test
/// the selection writes share, named so the flagged arm reads like the
/// others' `switched` locals.
fn switched_from(previous: LeftTab) -> bool {
    previous != LeftTab::Library
}

/// The shared "land on the Library view" reset, the egui frame's
/// `land_on_library`: the Library view in Library browse mode, drill-down
/// path and search filter cleared. `keep_search` is the search retarget's
/// one difference — typing moves the view to the listing its query filters
/// without discarding the needle being typed.
pub(crate) fn land_on_library(library: &mut LibrarySession, keep_search: bool) {
    library.view_mode = ViewMode::Library;
    library.browse_mode = BrowseMode::Library;
    library.reset_browser_path();
    if !keep_search {
        library.search_query.clear();
    }
}

/// A row's test id, derived from its label so the sweep of row ids stays
/// one place: "All Tracks" rows as `nav-all-tracks`. A playlist row keys
/// on its id, whose slug the name's label would only re-slug.
fn row_id(row: &NavRow) -> String {
    match &row.target {
        SidebarTarget::Playlist(id) | SidebarTarget::CustomList(id) => {
            format!("nav-list-{}", id.0)
        }
        SidebarTarget::SettingsPage(_) => {
            format!("settings-page-{}", row.label.to_lowercase())
        }
        _ => nav_id(&row.label),
    }
}

fn nav_id(label: &str) -> String {
    format!("nav-{}", label.to_lowercase().replace(' ', "-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_ids_slug_their_labels() {
        assert_eq!(nav_id("All Tracks"), "nav-all-tracks");
    }

    #[test]
    fn advanced_mode_gates_the_two_relocated_lists() {
        let core = smart_list_kinds(false);
        assert_eq!(core.len(), 4);
        assert!(!core.contains(&SmartPlaylistKind::NeverPlayed));
        let all = smart_list_kinds(true);
        assert_eq!(all.len(), 6);
    }

    #[test]
    fn pane_rows_carry_each_tabs_counts() {
        let view = SidebarView {
            flagged: 0,
            tracks: 50_000,
            artists: 120,
            albums: 300,
            genres: 9,
            folder_roots: 2,
            smart_lists: [(SmartPlaylistKind::Favorites, 41)].into(),
            playlists: [crate::model::PlaylistRow {
                id: PlaylistId("night-drive".to_owned()),
                name: "Night Drive".to_owned(),
                tracks: 12,
            }]
            .into(),
            last_scan: None,
        };
        let library = library_rows(&view, false);
        assert_eq!(library.len(), 5, "Simple mode keeps the five browse rows");
        assert_eq!(library[0].count, Some(50_000));
        assert_eq!(library[3].count, Some(9));
        assert_eq!(library[4].count, Some(2));
        let advanced = library_rows(
            &SidebarView {
                flagged: 3,
                ..view.clone()
            },
            true,
        );
        assert_eq!(advanced.len(), 6, "Advanced mode adds the flagged row");
        assert_eq!(
            advanced[5],
            NavRow {
                target: SidebarTarget::Flagged,
                label: "Flagged Tracks".to_owned(),
                glyph: Some(Icon::TriangleAlert),
                count: Some(3),
            }
        );
        let smart = smart_list_rows(&view, true, &[]);
        assert_eq!(smart.len(), 6);
        assert_eq!(
            smart[0],
            NavRow {
                target: SidebarTarget::SmartList(SmartPlaylistKind::RecentlyAdded),
                label: "Recently Added".to_owned(),
                glyph: Some(Icon::Plus),
                count: Some(0),
            }
        );
        let playlists = playlist_rows(&view);
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].label, "Night Drive");
        assert_eq!(playlists[0].count, Some(12));
    }

    #[test]
    fn smart_list_glyphs_name_their_kind() {
        assert_eq!(smart_glyph(SmartPlaylistKind::Favorites), Icon::Heart);
        assert_eq!(smart_glyph(SmartPlaylistKind::RecentlyAdded), Icon::Plus);
        assert_eq!(smart_glyph(SmartPlaylistKind::MostPlayed), Icon::ListMusic);
        assert_eq!(
            smart_glyph(SmartPlaylistKind::RecentlyPlayed),
            Icon::RefreshCw
        );
        assert_eq!(smart_glyph(SmartPlaylistKind::NeverPlayed), Icon::Music);
        assert_eq!(smart_glyph(SmartPlaylistKind::LostGems), Icon::Sparkles);
    }
}
