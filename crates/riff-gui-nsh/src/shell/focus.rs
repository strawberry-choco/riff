//! The one focus model: which chrome controls are on screen, the segments
//! the arrows walk, and the clamp that keeps the cursor on a live row.
//!
//! The shape is read from the same signals the surfaces render from, so a
//! step enumerates only what is really there: the search field always, the
//! Advanced-only Stop, the queue toggle only while it has a panel, the
//! sidebar's rows as the fold leaves them, and the stage's columns with the
//! row count the listing publishes. A segment with no rows is never a
//! landing target.

use riff_backend::app::state::{BrowseMode, ViewMode};

use crate::bridge::state::UiState;
use crate::model::{LeftTab, NavView, OpenedList, RightTab, stage_plan_parts};

use super::sidebar;

/// The chrome controls the cursor can stand on, in paint order. Later
/// screens add availability rules here rather than in the key map: a step
/// walks the shape's own vector, so a control that is not rendered cannot
/// be landed on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChromeSlot {
    Search,
    Info,
    Previous,
    Play,
    Next,
    Stop,
    Shuffle,
    Repeat,
    Queue,
    Mute,
    Expand,
    Shortcuts,
    Toast,
}

impl ChromeSlot {
    /// Every chrome control, in paint order — the order the cursor walks.
    /// The bars paint the slots up to `Shortcuts`; the stack's `Toast` slot
    /// is appended after them.
    pub(crate) const ALL: [Self; 13] = [
        Self::Search,
        Self::Info,
        Self::Previous,
        Self::Play,
        Self::Next,
        Self::Stop,
        Self::Shuffle,
        Self::Repeat,
        Self::Queue,
        Self::Mute,
        Self::Expand,
        Self::Shortcuts,
        Self::Toast,
    ];
}

/// The chrome controls available in one state, in paint order. `Stop` is
/// Advanced-only; the queue toggle is drawn on every screen but Now
/// Playing, which shows the queue inline; the toast slot exists only while
/// the stack has a card.
pub(crate) fn chrome_slots(advanced: bool, now_playing: bool, toast: bool) -> Vec<ChromeSlot> {
    ChromeSlot::ALL
        .into_iter()
        .filter(|slot| match slot {
            ChromeSlot::Stop => advanced,
            ChromeSlot::Queue => !now_playing,
            ChromeSlot::Toast => toast,
            _ => true,
        })
        .collect()
}

/// One cursor position. The segments are one enum rather than separate
/// signals kept exclusive by hand, so a step writes one handle and every
/// leaf asks the one question it has — "does the cursor stand on my slot?".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Slot {
    Chrome(ChromeSlot),
    /// A left-rail tab's index in the rail's visual order.
    Rail(usize),
    /// A pane row's index in the active tab's display order.
    Sidebar(usize),
    /// A right-rail tab's index in the fixed order: 0 = Properties,
    /// 1 = Fidelity.
    RightRail(usize),
    /// A stage row: `column` is the stage plan's index (0 = leftmost), `row`
    /// the listing's row.
    Stage {
        column: usize,
        row: usize,
    },
    /// A row of the Up Next segment: 0 is the pinned current row. The queue
    /// surface is live exactly while its rows are drawn — the floating panel
    /// on every screen but Now Playing, that screen's inline block always —
    /// so the segment exists only when [`Shape::queue_rows`] is non-zero.
    Queue(usize),
}

/// One arrow's direction. Up/Left step back, Down/Right forward; the side
/// pairs differ only at the segment edges.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Everything a step needs, read from live signals at the moment of the
/// step. Row counts are per segment; an empty segment is never a target.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct Shape {
    /// The chrome slots on screen, in paint order.
    pub chrome: Vec<ChromeSlot>,
    /// The left rail's tab count; every tab is always visible.
    pub rail_tabs: usize,
    /// The active pane's row count; zero while the pane is folded.
    pub sidebar_rows: usize,
    /// The right rail's tab count; Properties and Fidelity are always there.
    pub right_rail_tabs: usize,
    /// Row count per stage column, indexed by the
    /// [`crate::model::stage_plan_parts`] position the column is drawn in
    /// (0 = leftmost). A single-listing stage — the flat list, an album's
    /// Tracks — is column 0. Empty = no stage segment. A column with zero
    /// rows stays in the vector (the plan still has it) but is skipped by
    /// the steps, so a browse plan's blank middle never becomes a target.
    pub stage: Vec<usize>,
    /// The queue segment's row count; 0 = no queue segment.
    pub queue_rows: usize,
}

/// The shape of what is on screen now: the chrome's availability, the
/// sidebar's row count, and the stage's row count per column.
///
/// The Library stage's row counts. The opened lists publish their single
/// column: a playlist's entry count, a smart list's track count, a custom
/// list's total. A Library browse stage publishes its plan's full vector, one
/// entry per [`stage_plan_parts`] column in plan order: the entity columns'
/// counts from the pump's `columns` batches and the Tracks column's from the
/// listing total. A stage whose read has not landed yet counts as zero rows,
/// so the cursor cannot land where the loading block stands. A flat stage is
/// the plan's single column. The folders stage
/// publishes its flattened target cache: one single-listing column whose
/// count the tree and the cursor share. Every other surface reports no stage
/// rows.
pub(crate) fn shape(state: &UiState) -> Shape {
    let nav = state.nav.get();
    let flags = state.settings.get().flags;
    let tab = state.left_tab.get();
    let toast = !state.toasts.get().is_empty();
    // The active tab owns the stage family: Settings, Now Playing and the
    // smart-list editor take the stage without rows, so a list left open
    // behind them must not publish rows the cursor can land on. The
    // Duplicates tab publishes its selected group's single Tracks column.
    let stage_rows = if nav.view_mode != ViewMode::Library || state.smart_editing.get() {
        Vec::new()
    } else {
        match tab {
            LeftTab::Library => match nav.browse_mode {
                BrowseMode::Folders => vec![state.folder_targets.get().len()],
                BrowseMode::Library => {
                    // The Flagged review is the Library tab's single-column
                    // listing while it stands: its rows keep the track
                    // verbs, so they answer the cursor like the flat
                    // listing's. The gate is the branch table's
                    // (`NavView::flagged_open`): an open Flagged view that
                    // Advanced mode turned off fell back to the browse
                    // stage, and this shape reads the same plan it paints.
                    if nav.flagged_open(flags.advanced_mode) {
                        return Shape {
                            chrome: chrome_slots(
                                flags.advanced_mode,
                                nav.view_mode == ViewMode::NowPlaying,
                                toast,
                            ),
                            rail_tabs: state.left_tool_order.get().len(),
                            sidebar_rows: sidebar::pane_row_count(state),
                            right_rail_tabs: RightTab::ALL.len(),
                            stage: vec![state.flagged.get().coverage.flagged],
                            queue_rows: queue_rows(state, &nav),
                        };
                    }
                    let plan =
                        stage_plan_parts(nav.browse_mode, nav.library_section, &nav.browser_path);
                    plan.iter()
                        .map(|kind| state.stage_row_count(kind))
                        .collect()
                }
            },
            LeftTab::SmartLists => match nav.open.as_ref() {
                Some(OpenedList::SmartList(_)) => vec![
                    state
                        .smart_list_detail
                        .get()
                        .map_or(0, |detail| detail.tracks.len()),
                ],
                Some(OpenedList::CustomList(_)) => vec![state.custom_list_total.get()],
                _ => Vec::new(),
            },
            LeftTab::Playlists => match nav.open.as_ref() {
                Some(OpenedList::Playlist(_)) => {
                    vec![
                        state
                            .playlist_detail
                            .get()
                            .map_or(0, |detail| detail.rows.len()),
                    ]
                }
                _ => Vec::new(),
            },
            LeftTab::Duplicates => {
                let view = state.duplicates.get();
                let len = view.groups.len();
                if len == 0 {
                    Vec::new()
                } else {
                    let selected = state.duplicate_selected.get().min(len - 1);
                    vec![
                        view.groups
                            .get(selected)
                            .map_or(0, |group| group.tracks.len()),
                    ]
                }
            }
            LeftTab::Settings => Vec::new(),
        }
    };
    Shape {
        chrome: chrome_slots(
            flags.advanced_mode,
            nav.view_mode == ViewMode::NowPlaying,
            toast,
        ),
        rail_tabs: state.left_tool_order.get().len(),
        sidebar_rows: sidebar::pane_row_count(state),
        right_rail_tabs: RightTab::ALL.len(),
        stage: stage_rows,
        queue_rows: queue_rows(state, &nav),
    }
}

/// The queue segment's live row count: the floating panel on every screen
/// but Now Playing, and that screen's inline block always. The pinned
/// current row exists only while something plays, so with no current track
/// the segment starts at the first upcoming row.
fn queue_rows(state: &UiState, nav: &NavView) -> usize {
    if nav.view_mode == ViewMode::NowPlaying || state.queue_open.get() {
        let playback = state.playback.get();
        usize::from(playback.current.is_some()) + playback.up_next.len()
    } else {
        0
    }
}

/// Steps the cursor one arrow. The current position is normalized first, so
/// a stale slot (a control that just left the screen, a row past a shrunken
/// listing) moves from where it really is.
#[allow(clippy::too_many_lines)]
pub(crate) fn step(at: Option<Slot>, dir: Dir, shape: &Shape) -> Option<Slot> {
    let Some(at) = at else {
        return shape.chrome.first().copied().map(Slot::Chrome);
    };
    let at = normalize(Some(at), shape)?;
    match at {
        Slot::Chrome(slot) => {
            let chrome = &shape.chrome;
            let index = chrome.iter().position(|known| *known == slot).unwrap_or(0);
            match dir {
                Dir::Up | Dir::Left => Some(Slot::Chrome(
                    chrome[(index + chrome.len() - 1) % chrome.len()],
                )),
                Dir::Down | Dir::Right => {
                    if index + 1 < chrome.len() {
                        Some(Slot::Chrome(chrome[index + 1]))
                    } else if shape.rail_tabs > 0 {
                        Some(Slot::Rail(0))
                    } else if shape.sidebar_rows > 0 {
                        Some(Slot::Sidebar(0))
                    } else {
                        Some(Slot::Chrome(chrome[0]))
                    }
                }
            }
        }
        Slot::Rail(row) => match dir {
            Dir::Up => Some(Slot::Rail(previous(row, shape.rail_tabs))),
            Dir::Down => Some(Slot::Rail(next(row, shape.rail_tabs))),
            Dir::Left => Some(Slot::Chrome(shape.chrome.first().copied()?)),
            Dir::Right => {
                if shape.sidebar_rows > 0 {
                    Some(Slot::Sidebar(0))
                } else if let Some((column, _)) = first_non_empty(&shape.stage) {
                    Some(Slot::Stage { column, row: 0 })
                } else if shape.right_rail_tabs > 0 {
                    Some(Slot::RightRail(0))
                } else {
                    Some(Slot::Rail(row))
                }
            }
        },
        Slot::Sidebar(row) => match dir {
            Dir::Up => Some(Slot::Sidebar(previous(row, shape.sidebar_rows))),
            Dir::Down => Some(Slot::Sidebar(next(row, shape.sidebar_rows))),
            Dir::Left => {
                if shape.rail_tabs > 0 {
                    Some(Slot::Rail(row.min(shape.rail_tabs - 1)))
                } else {
                    Some(Slot::Chrome(shape.chrome.first().copied()?))
                }
            }
            Dir::Right => {
                let Some((column, rows)) = last_non_empty(&shape.stage) else {
                    return if shape.right_rail_tabs > 0 {
                        Some(Slot::RightRail(0))
                    } else {
                        Some(Slot::Sidebar(row))
                    };
                };
                Some(Slot::Stage {
                    column,
                    row: row.min(rows - 1),
                })
            }
        },
        Slot::Stage { column, row } => match dir {
            Dir::Up => Some(Slot::Stage {
                column,
                row: previous(row, shape.stage[column]),
            }),
            Dir::Down => Some(Slot::Stage {
                column,
                row: next(row, shape.stage[column]),
            }),
            Dir::Left => {
                if let Some((column, rows)) = non_empty_before(&shape.stage, column) {
                    Some(Slot::Stage {
                        column,
                        row: row.min(rows - 1),
                    })
                } else if shape.sidebar_rows > 0 {
                    Some(Slot::Sidebar(row.min(shape.sidebar_rows - 1)))
                } else if shape.rail_tabs > 0 {
                    Some(Slot::Rail(row.min(shape.rail_tabs - 1)))
                } else {
                    Some(Slot::Chrome(shape.chrome.first().copied()?))
                }
            }
            Dir::Right => {
                if let Some((column, rows)) = non_empty_after(&shape.stage, column) {
                    Some(Slot::Stage {
                        column,
                        row: row.min(rows - 1),
                    })
                } else if shape.right_rail_tabs > 0 {
                    Some(Slot::RightRail(0))
                } else {
                    Some(Slot::Chrome(shape.chrome.first().copied()?))
                }
            }
        },
        Slot::RightRail(row) => match dir {
            Dir::Up => Some(Slot::RightRail(previous(row, shape.right_rail_tabs))),
            Dir::Down => Some(Slot::RightRail(next(row, shape.right_rail_tabs))),
            Dir::Left => {
                if let Some((column, rows)) = last_non_empty(&shape.stage) {
                    Some(Slot::Stage {
                        column,
                        row: row.min(rows - 1),
                    })
                } else if shape.sidebar_rows > 0 {
                    Some(Slot::Sidebar(row.min(shape.sidebar_rows - 1)))
                } else if shape.rail_tabs > 0 {
                    Some(Slot::Rail(row.min(shape.rail_tabs - 1)))
                } else {
                    Some(Slot::Chrome(shape.chrome.first().copied()?))
                }
            }
            Dir::Right => Some(Slot::Chrome(shape.chrome.first().copied()?)),
        },
        Slot::Queue(row) => match dir {
            Dir::Up => Some(Slot::Queue(previous(row, shape.queue_rows))),
            Dir::Down => Some(Slot::Queue(next(row, shape.queue_rows))),
            Dir::Left => {
                if shape.sidebar_rows > 0 {
                    Some(Slot::Sidebar(row.min(shape.sidebar_rows - 1)))
                } else if shape.rail_tabs > 0 {
                    Some(Slot::Rail(row.min(shape.rail_tabs - 1)))
                } else {
                    Some(Slot::Chrome(shape.chrome.first().copied()?))
                }
            }
            Dir::Right => Some(Slot::Chrome(shape.chrome.first().copied()?)),
        },
    }
}

/// Clamps or clears a cursor against the shape. The normalize effect's one
/// rule: an unavailable chrome slot moves to its nearest available
/// neighbour; a row past the end clamps to the last row; a stage column
/// past the plan or an empty column clamps to the nearest column with rows;
/// a segment that lost all its rows clears the cursor.
pub(crate) fn normalize(at: Option<Slot>, shape: &Shape) -> Option<Slot> {
    match at? {
        Slot::Chrome(slot) => {
            if shape.chrome.contains(&slot) {
                Some(Slot::Chrome(slot))
            } else {
                Some(Slot::Chrome(nearest_chrome(slot, &shape.chrome)?))
            }
        }
        Slot::Rail(row) => (shape.rail_tabs > 0).then(|| Slot::Rail(row.min(shape.rail_tabs - 1))),
        Slot::Sidebar(row) => {
            (shape.sidebar_rows > 0).then(|| Slot::Sidebar(row.min(shape.sidebar_rows - 1)))
        }
        Slot::RightRail(row) => {
            (shape.right_rail_tabs > 0).then(|| Slot::RightRail(row.min(shape.right_rail_tabs - 1)))
        }
        Slot::Stage { column, row } => {
            let (column, rows) = nearest_column(column, &shape.stage)?;
            Some(Slot::Stage {
                column,
                row: row.min(rows - 1),
            })
        }
        Slot::Queue(row) => {
            (shape.queue_rows > 0).then(|| Slot::Queue(row.min(shape.queue_rows - 1)))
        }
    }
}

/// The nearest available chrome slot by paint order, preferring the earlier
/// neighbour on a tie: when Stop is absent, Next wins over Shuffle.
fn nearest_chrome(slot: ChromeSlot, chrome: &[ChromeSlot]) -> Option<ChromeSlot> {
    let at = ChromeSlot::ALL
        .iter()
        .position(|known| *known == slot)
        .unwrap_or(0);
    for distance in 1..ChromeSlot::ALL.len() {
        if let Some(before) = at.checked_sub(distance)
            && chrome.contains(&ChromeSlot::ALL[before])
        {
            return Some(ChromeSlot::ALL[before]);
        }
        if let Some(after) = ChromeSlot::ALL.get(at + distance)
            && chrome.contains(after)
        {
            return Some(*after);
        }
    }
    chrome.first().copied()
}

/// The column to clamp `column` onto: itself while it has rows, else the
/// nearest column that does, preferring the earlier one on a tie.
fn nearest_column(column: usize, stage: &[usize]) -> Option<(usize, usize)> {
    if let Some(rows) = stage.get(column).filter(|rows| **rows > 0) {
        return Some((column, *rows));
    }
    for distance in 1..stage.len() {
        if let Some(before) = column.checked_sub(distance)
            && let Some(rows) = stage.get(before).filter(|rows| **rows > 0)
        {
            return Some((before, *rows));
        }
        if let Some(rows) = stage.get(column + distance).filter(|rows| **rows > 0) {
            return Some((column + distance, *rows));
        }
    }
    None
}

fn last_non_empty(stage: &[usize]) -> Option<(usize, usize)> {
    stage
        .iter()
        .enumerate()
        .rev()
        .find(|(_, rows)| **rows > 0)
        .map(|(column, rows)| (column, *rows))
}

fn first_non_empty(stage: &[usize]) -> Option<(usize, usize)> {
    stage
        .iter()
        .enumerate()
        .find(|(_, rows)| **rows > 0)
        .map(|(column, rows)| (column, *rows))
}

fn non_empty_before(stage: &[usize], column: usize) -> Option<(usize, usize)> {
    (0..column)
        .rev()
        .find(|at| stage.get(*at).is_some_and(|rows| *rows > 0))
        .map(|at| (at, stage[at]))
}

fn non_empty_after(stage: &[usize], column: usize) -> Option<(usize, usize)> {
    (column + 1..stage.len())
        .find(|at| stage[*at] > 0)
        .map(|at| (at, stage[at]))
}

fn previous(row: usize, rows: usize) -> usize {
    (row + rows - 1) % rows
}

fn next(row: usize, rows: usize) -> usize {
    (row + 1) % rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_shape() -> Shape {
        Shape {
            chrome: chrome_slots(false, false, false),
            rail_tabs: 5,
            sidebar_rows: 3,
            right_rail_tabs: 2,
            stage: vec![3],
            queue_rows: 3,
        }
    }

    #[test]
    fn the_chrome_order_is_the_paint_order_with_the_conditional_slots() {
        assert_eq!(
            chrome_slots(false, false, false),
            vec![
                ChromeSlot::Search,
                ChromeSlot::Info,
                ChromeSlot::Previous,
                ChromeSlot::Play,
                ChromeSlot::Next,
                ChromeSlot::Shuffle,
                ChromeSlot::Repeat,
                ChromeSlot::Queue,
                ChromeSlot::Mute,
                ChromeSlot::Expand,
                ChromeSlot::Shortcuts,
            ]
        );
        assert_eq!(chrome_slots(false, false, false).len(), 11);
        assert_eq!(chrome_slots(true, false, false).len(), 12);
        assert_eq!(chrome_slots(false, true, false).len(), 10);
        assert_eq!(
            chrome_slots(false, false, true).last().copied(),
            Some(ChromeSlot::Toast),
            "the toast slot is appended after Shortcuts"
        );
        assert_eq!(chrome_slots(false, false, true).len(), 12);
        assert_eq!(chrome_slots(true, true, true).len(), 12);
        assert_eq!(
            chrome_slots(true, false, false)[5],
            ChromeSlot::Stop,
            "Stop sits between Next and Shuffle"
        );
    }

    #[test]
    fn the_chrome_wraps_in_both_directions() {
        let mut shape = base_shape();
        shape.sidebar_rows = 0;
        shape.rail_tabs = 0;
        assert_eq!(
            step(None, Dir::Down, &shape),
            Some(Slot::Chrome(ChromeSlot::Search))
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Shortcuts)), Dir::Down, &shape),
            Some(Slot::Chrome(ChromeSlot::Search))
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Search)), Dir::Up, &shape),
            Some(Slot::Chrome(ChromeSlot::Shortcuts))
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Search)), Dir::Left, &shape),
            Some(Slot::Chrome(ChromeSlot::Shortcuts))
        );
        assert_eq!(
            step(
                Some(Slot::Chrome(ChromeSlot::Shortcuts)),
                Dir::Right,
                &shape
            ),
            Some(Slot::Chrome(ChromeSlot::Search))
        );
    }

    #[test]
    fn the_chrome_hands_off_to_the_rail_and_the_rail_to_the_pane() {
        let shape = base_shape();
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Shortcuts)), Dir::Down, &shape),
            Some(Slot::Rail(0))
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Search)), Dir::Up, &shape),
            Some(Slot::Chrome(ChromeSlot::Shortcuts))
        );
        assert_eq!(
            step(Some(Slot::Rail(4)), Dir::Down, &shape),
            Some(Slot::Rail(0))
        );
        assert_eq!(
            step(Some(Slot::Rail(0)), Dir::Up, &shape),
            Some(Slot::Rail(4))
        );
        assert_eq!(
            step(Some(Slot::Rail(1)), Dir::Right, &shape),
            Some(Slot::Sidebar(0)),
            "Right enters the open pane's first row"
        );
        assert_eq!(
            step(Some(Slot::Sidebar(2)), Dir::Left, &shape),
            Some(Slot::Rail(2)),
            "Left from a pane row returns to the rail"
        );
        assert_eq!(
            step(
                Some(Slot::Rail(1)),
                Dir::Right,
                &Shape {
                    sidebar_rows: 0,
                    ..shape.clone()
                }
            ),
            Some(Slot::Stage { column: 0, row: 0 }),
            "a folded pane sends Right to the stage"
        );
        assert_eq!(
            step(
                Some(Slot::Stage { column: 0, row: 1 }),
                Dir::Left,
                &Shape {
                    sidebar_rows: 0,
                    ..shape
                }
            ),
            Some(Slot::Rail(1)),
            "a folded pane sends Stage Left to the rail"
        );
    }

    #[test]
    fn stepping_skips_a_slot_that_is_not_on_screen() {
        let mut shape = base_shape();
        shape.chrome = chrome_slots(false, false, false);
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Next)), Dir::Down, &shape),
            Some(Slot::Chrome(ChromeSlot::Shuffle)),
            "Stop is absent outside Advanced mode"
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Repeat)), Dir::Down, &shape),
            Some(Slot::Chrome(ChromeSlot::Queue))
        );

        shape.chrome = chrome_slots(false, true, false);
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Repeat)), Dir::Down, &shape),
            Some(Slot::Chrome(ChromeSlot::Mute)),
            "the queue toggle is absent on Now Playing"
        );
        assert_eq!(
            step(Some(Slot::Chrome(ChromeSlot::Mute)), Dir::Up, &shape),
            Some(Slot::Chrome(ChromeSlot::Repeat))
        );
    }

    #[test]
    fn the_sidebar_wraps_and_enters_the_last_stage_column() {
        let shape = Shape {
            chrome: chrome_slots(false, false, false),
            rail_tabs: 5,
            sidebar_rows: 3,
            right_rail_tabs: 2,
            stage: vec![2, 0, 4],
            queue_rows: 0,
        };
        assert_eq!(
            step(Some(Slot::Sidebar(2)), Dir::Down, &shape),
            Some(Slot::Sidebar(0))
        );
        assert_eq!(
            step(Some(Slot::Sidebar(0)), Dir::Up, &shape),
            Some(Slot::Sidebar(2))
        );
        assert_eq!(
            step(Some(Slot::Sidebar(1)), Dir::Right, &shape),
            Some(Slot::Stage { column: 2, row: 1 }),
            "the last non-empty column, the sidebar's row clamped"
        );
        assert_eq!(
            step(
                Some(Slot::Sidebar(9)),
                Dir::Right,
                &Shape {
                    sidebar_rows: 10,
                    ..shape.clone()
                }
            ),
            Some(Slot::Stage { column: 2, row: 3 }),
            "a row past the stage clamps to its last row"
        );
        assert_eq!(
            step(Some(Slot::Sidebar(1)), Dir::Left, &shape),
            Some(Slot::Rail(1))
        );
        assert_eq!(
            step(
                Some(Slot::Sidebar(1)),
                Dir::Right,
                &Shape {
                    stage: vec![0, 0],
                    ..shape.clone()
                }
            ),
            Some(Slot::RightRail(0)),
            "no stage rows crosses from the pane to the right rail"
        );
        let stageless = Shape {
            sidebar_rows: 0,
            stage: Vec::new(),
            ..shape.clone()
        };
        assert_eq!(
            step(Some(Slot::Rail(1)), Dir::Right, &stageless),
            Some(Slot::RightRail(0)),
            "a folded pane and no stage rows crosses from the rail to the right rail"
        );
        assert_eq!(
            step(
                Some(Slot::RightRail(0)),
                Dir::Left,
                &Shape {
                    sidebar_rows: 0,
                    ..stageless
                }
            ),
            Some(Slot::Rail(0)),
            "Left from the right rail falls back to the rail when no pane or stage row exists"
        );
        assert_eq!(
            step(Some(Slot::RightRail(0)), Dir::Left, &shape),
            Some(Slot::Stage { column: 2, row: 0 }),
            "Left from the right rail returns to the stage's last non-empty column"
        );
    }

    #[test]
    fn the_stage_wraps_within_its_column_and_skips_empty_columns() {
        let shape = Shape {
            chrome: chrome_slots(false, false, false),
            rail_tabs: 5,
            sidebar_rows: 3,
            right_rail_tabs: 2,
            stage: vec![2, 0, 4],
            queue_rows: 0,
        };
        assert_eq!(
            step(Some(Slot::Stage { column: 2, row: 3 }), Dir::Down, &shape),
            Some(Slot::Stage { column: 2, row: 0 })
        );
        assert_eq!(
            step(Some(Slot::Stage { column: 2, row: 0 }), Dir::Up, &shape),
            Some(Slot::Stage { column: 2, row: 3 })
        );
        assert_eq!(
            step(Some(Slot::Stage { column: 2, row: 0 }), Dir::Left, &shape),
            Some(Slot::Stage { column: 0, row: 0 }),
            "the empty middle column is skipped"
        );
        assert_eq!(
            step(Some(Slot::Stage { column: 0, row: 1 }), Dir::Right, &shape),
            Some(Slot::Stage { column: 2, row: 1 })
        );
        assert_eq!(
            step(
                Some(Slot::Stage { column: 0, row: 1 }),
                Dir::Left,
                &Shape {
                    stage: vec![4],
                    ..shape.clone()
                }
            ),
            Some(Slot::Sidebar(1)),
            "the first column hands off to the sidebar"
        );
        assert_eq!(
            step(
                Some(Slot::Stage { column: 0, row: 3 }),
                Dir::Left,
                &Shape {
                    stage: vec![4],
                    sidebar_rows: 2,
                    ..shape.clone()
                }
            ),
            Some(Slot::Sidebar(1)),
            "the stage row clamps onto the sidebar's last row"
        );
    }

    #[test]
    fn the_right_rail_hands_off_with_the_stage_and_chrome() {
        let shape = Shape {
            chrome: chrome_slots(false, false, false),
            rail_tabs: 5,
            sidebar_rows: 3,
            right_rail_tabs: 2,
            stage: vec![2, 0, 4],
            queue_rows: 0,
        };
        assert_eq!(
            step(Some(Slot::Stage { column: 2, row: 0 }), Dir::Right, &shape),
            Some(Slot::RightRail(0)),
            "the last stage column hands off to the Properties tab"
        );
        assert_eq!(
            step(Some(Slot::RightRail(0)), Dir::Left, &shape),
            Some(Slot::Stage { column: 2, row: 0 }),
            "Left from the right rail returns to the stage"
        );
        assert_eq!(
            step(Some(Slot::RightRail(0)), Dir::Down, &shape),
            Some(Slot::RightRail(1)),
            "Down walks from Properties to Fidelity"
        );
        assert_eq!(
            step(Some(Slot::RightRail(1)), Dir::Down, &shape),
            Some(Slot::RightRail(0)),
            "Down wraps from Fidelity back to Properties"
        );
        assert_eq!(
            step(Some(Slot::RightRail(0)), Dir::Up, &shape),
            Some(Slot::RightRail(1)),
            "Up wraps from Properties to Fidelity"
        );
        assert_eq!(
            step(Some(Slot::RightRail(1)), Dir::Up, &shape),
            Some(Slot::RightRail(0)),
            "Up walks from Fidelity to Properties"
        );
        assert_eq!(
            step(Some(Slot::RightRail(1)), Dir::Left, &shape),
            Some(Slot::Stage { column: 2, row: 1 }),
            "Left from Fidelity returns to the stage"
        );
        assert_eq!(
            step(Some(Slot::RightRail(1)), Dir::Right, &shape),
            Some(Slot::Chrome(ChromeSlot::Search)),
            "Right from the last right tab returns to the chrome"
        );
        assert_eq!(
            step(
                Some(Slot::Stage { column: 0, row: 1 }),
                Dir::Right,
                &Shape {
                    right_rail_tabs: 0,
                    stage: vec![4],
                    ..shape
                }
            ),
            Some(Slot::Chrome(ChromeSlot::Search)),
            "without a right rail the last stage column returns to chrome"
        );
    }

    #[test]
    fn the_queue_segment_steps_and_hands_off() {
        let shape = base_shape();
        assert_eq!(
            step(Some(Slot::Queue(2)), Dir::Down, &shape),
            Some(Slot::Queue(0))
        );
        assert_eq!(
            step(Some(Slot::Queue(0)), Dir::Up, &shape),
            Some(Slot::Queue(2))
        );
        assert_eq!(
            step(Some(Slot::Queue(2)), Dir::Left, &shape),
            Some(Slot::Sidebar(2))
        );
        assert_eq!(
            step(Some(Slot::Queue(0)), Dir::Right, &shape),
            Some(Slot::Chrome(ChromeSlot::Search))
        );
    }

    #[test]
    fn normalize_clamps_rows_and_clears_dead_segments() {
        let mut shape = base_shape();
        assert_eq!(
            normalize(Some(Slot::Sidebar(9)), &shape),
            Some(Slot::Sidebar(2))
        );
        assert_eq!(normalize(Some(Slot::Rail(9)), &shape), Some(Slot::Rail(4)));
        assert_eq!(
            normalize(Some(Slot::RightRail(0)), &shape),
            Some(Slot::RightRail(0))
        );
        assert_eq!(
            normalize(Some(Slot::RightRail(9)), &shape),
            Some(Slot::RightRail(1)),
            "a past-the-end right-rail tab clamps to Fidelity"
        );
        assert_eq!(
            normalize(Some(Slot::Stage { column: 0, row: 9 }), &shape),
            Some(Slot::Stage { column: 0, row: 2 })
        );
        assert_eq!(
            normalize(Some(Slot::Queue(9)), &shape),
            Some(Slot::Queue(2))
        );

        shape.sidebar_rows = 0;
        shape.right_rail_tabs = 0;
        shape.stage.clear();
        shape.queue_rows = 0;
        assert_eq!(normalize(Some(Slot::Sidebar(3)), &shape), None);
        assert_eq!(normalize(Some(Slot::RightRail(0)), &shape), None);
        assert_eq!(
            normalize(Some(Slot::Stage { column: 0, row: 0 }), &shape),
            None
        );
        assert_eq!(normalize(Some(Slot::Queue(0)), &shape), None);
    }

    #[test]
    fn normalize_clamps_a_shrunk_or_emptied_stage() {
        let shape = Shape {
            chrome: chrome_slots(false, false, false),
            rail_tabs: 5,
            sidebar_rows: 3,
            right_rail_tabs: 2,
            stage: vec![0, 2, 0],
            queue_rows: 0,
        };
        assert_eq!(
            normalize(Some(Slot::Stage { column: 2, row: 4 }), &shape),
            Some(Slot::Stage { column: 1, row: 1 }),
            "an empty column moves to the nearest one with rows"
        );
        assert_eq!(
            normalize(
                Some(Slot::Stage { column: 0, row: 0 }),
                &Shape {
                    stage: vec![0],
                    ..shape
                }
            ),
            None,
            "no rows at all clears the stage segment"
        );
    }

    #[test]
    fn normalize_moves_an_unavailable_chrome_slot_to_its_neighbour() {
        let shape = Shape {
            chrome: chrome_slots(false, false, false),
            ..base_shape()
        };
        assert_eq!(
            normalize(Some(Slot::Chrome(ChromeSlot::Stop)), &shape),
            Some(Slot::Chrome(ChromeSlot::Next)),
            "outside Advanced mode Stop clamps backwards"
        );

        let now_playing = Shape {
            chrome: chrome_slots(false, true, false),
            ..base_shape()
        };
        assert_eq!(
            normalize(Some(Slot::Chrome(ChromeSlot::Queue)), &now_playing),
            Some(Slot::Chrome(ChromeSlot::Repeat)),
            "on Now Playing the queue toggle clamps to its previous neighbour"
        );
        assert_eq!(
            normalize(Some(Slot::Chrome(ChromeSlot::Play)), &now_playing),
            Some(Slot::Chrome(ChromeSlot::Play))
        );
    }
}
