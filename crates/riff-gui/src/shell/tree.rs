//! The folder tree's traversal: the rows the composition supplies and the
//! Left/Right grammar the shell walks over them.
//!
//! The shell owns the algorithm; the composition reads the tree from the
//! signal bundle and hands it over as values ([`super::Surfaces::folder_tree`]),
//! so a step enumerates only what is really there and the tree's scroll
//! region reveals a row at the offset the composition computed.

use std::path::PathBuf;

use nsh_core::prelude::*;

use super::{Dir, Slot};

/// One row of the folder tree, as the composition supplies it: the row's
/// depth, and — when it is a folder — the path its toggle writes and whether
/// it is expanded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FolderRow {
    /// The row's tree level: roots are 0.
    pub depth: usize,
    /// The folder the row names; `None` for a direct track row.
    pub folder: Option<FolderOpen>,
}

/// A folder row's identity: the path its toggle writes and its expansion.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FolderOpen {
    /// The folder's path.
    pub path: PathBuf,
    /// Whether the folder is expanded.
    pub expanded: bool,
}

/// The folder tree as the traversal sees it: the rows in display order and
/// the content offset each row is revealed at.
#[derive(Clone, PartialEq, Debug)]
pub struct FolderTree {
    /// The rows, depth-first in display order.
    pub rows: Vec<FolderRow>,
    /// The content offset each row is revealed at, in the tree's scroll
    /// region: one entry per row.
    pub offsets: Vec<f32>,
    /// The tree's whole content height: the offset a row past the last one
    /// is revealed at.
    pub content_height: f32,
}

/// What one Left/Right key in the folder tree does: move the cursor, or
/// toggle the folder the row names while the cursor stays on the row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TreeStep {
    /// The cursor lands on this slot.
    Move(Slot),
    /// The folder at this path expands or collapses; the cursor stays on `at`.
    Toggle {
        /// The folder whose expansion flips.
        path: PathBuf,
        /// The row the cursor keeps standing on.
        at: Slot,
    },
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
#[must_use]
pub fn tree_step(tree: Option<&FolderTree>, at: Option<Slot>, dir: Dir) -> Option<TreeStep> {
    if !matches!(dir, Dir::Left | Dir::Right) {
        return None;
    }
    let tree = tree?;
    let Some(Slot::Stage { column: 0, row }) = at else {
        return None;
    };
    let target = tree.rows.get(row)?;
    let stay = Slot::Stage { column: 0, row };
    match (dir, &target.folder) {
        (
            Dir::Right,
            Some(FolderOpen {
                path,
                expanded: false,
            }),
        )
        | (
            Dir::Left,
            Some(FolderOpen {
                path,
                expanded: true,
            }),
        ) => Some(TreeStep::Toggle {
            path: path.clone(),
            at: stay,
        }),
        (Dir::Right, Some(FolderOpen { expanded: true, .. })) => {
            // An expanded folder with a child row moves into it; without one
            // the cursor stays where it is.
            let into_child = tree
                .rows
                .get(row + 1)
                .is_some_and(|next| next.depth > target.depth);
            Some(TreeStep::Move(if into_child {
                Slot::Stage {
                    column: 0,
                    row: row + 1,
                }
            } else {
                stay
            }))
        }
        (Dir::Left, _) => parent_row(&tree.rows, row, target.depth).map(|parent| {
            TreeStep::Move(Slot::Stage {
                column: 0,
                row: parent,
            })
        }),
        _ => None,
    }
}

/// The nearest folder row above `row` that is shallower than `depth`: the
/// display order makes it the row's parent.
fn parent_row(rows: &[FolderRow], row: usize, depth: usize) -> Option<usize> {
    (0..row)
        .rev()
        .find(|&at| rows[at].folder.is_some() && rows[at].depth < depth)
}

/// Reveal a focused tree row in the tree's scroll region, at the offset the
/// composition computed for it. Returns `false` when the Folders stage is
/// not the active stage, so the caller keeps its listing reveal.
pub fn reveal_folder_row(tree: ElementRef, rows: Option<&FolderTree>, row: usize) -> bool {
    let Some(rows) = rows else {
        return false;
    };
    // A row past the last one — a cursor the tree has not caught up with —
    // is revealed at the tree's whole content height.
    let offset = rows
        .offsets
        .get(row)
        .copied()
        .unwrap_or(rows.content_height);
    tree.scroll_to_offset(px(offset), false);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::ChromeSlot;

    fn folder(path: &str, depth: usize, expanded: bool) -> FolderRow {
        FolderRow {
            depth,
            folder: Some(FolderOpen {
                path: PathBuf::from(path),
                expanded,
            }),
        }
    }

    fn track(depth: usize) -> FolderRow {
        FolderRow {
            depth,
            folder: None,
        }
    }

    /// A tree with a root folder (expanded), a child folder (collapsed), a
    /// track under the root and a track under the child.
    fn tree() -> FolderTree {
        FolderTree {
            rows: vec![
                folder("root", 0, true),
                folder("root/child", 1, false),
                track(2),
                track(1),
            ],
            offsets: vec![0.0, 10.0, 20.0, 30.0],
            content_height: 40.0,
        }
    }

    fn stage(row: usize) -> Slot {
        Slot::Stage { column: 0, row }
    }

    #[test]
    fn the_tree_owns_no_key_outside_left_and_right() {
        let tree = tree();
        assert_eq!(tree_step(Some(&tree), Some(stage(0)), Dir::Up), None);
        assert_eq!(tree_step(Some(&tree), Some(stage(0)), Dir::Down), None);
    }

    #[test]
    fn the_tree_declines_a_cursor_that_stands_elsewhere() {
        let tree = tree();
        assert_eq!(tree_step(Some(&tree), None, Dir::Right), None);
        assert_eq!(
            tree_step(
                Some(&tree),
                Some(Slot::Stage { column: 1, row: 0 }),
                Dir::Right
            ),
            None,
            "a column that is not the tree's is not the tree's row"
        );
        assert_eq!(
            tree_step(
                Some(&tree),
                Some(Slot::Chrome(ChromeSlot::Search)),
                Dir::Right
            ),
            None
        );
    }

    #[test]
    fn the_tree_declines_a_cursor_past_its_last_row() {
        let tree = tree();
        assert_eq!(tree_step(Some(&tree), Some(stage(9)), Dir::Right), None);
    }

    #[test]
    fn right_on_a_collapsed_folder_toggles_it_and_stays() {
        let tree = tree();
        assert_eq!(
            tree_step(Some(&tree), Some(stage(1)), Dir::Right),
            Some(TreeStep::Toggle {
                path: PathBuf::from("root/child"),
                at: Slot::Stage { column: 0, row: 1 },
            })
        );
    }

    #[test]
    fn left_on_an_expanded_folder_toggles_it_and_stays() {
        let tree = tree();
        assert_eq!(
            tree_step(Some(&tree), Some(stage(0)), Dir::Left),
            Some(TreeStep::Toggle {
                path: PathBuf::from("root"),
                at: Slot::Stage { column: 0, row: 0 },
            })
        );
    }

    #[test]
    fn right_on_an_expanded_folder_enters_its_first_child() {
        let tree = tree();
        assert_eq!(
            tree_step(Some(&tree), Some(stage(0)), Dir::Right),
            Some(TreeStep::Move(Slot::Stage { column: 0, row: 1 }))
        );
    }

    #[test]
    fn right_on_an_expanded_folder_without_a_child_stays() {
        let tree = FolderTree {
            rows: vec![folder("leaf", 0, true)],
            offsets: vec![0.0],
            content_height: 10.0,
        };
        assert_eq!(
            tree_step(Some(&tree), Some(stage(0)), Dir::Right),
            Some(TreeStep::Move(Slot::Stage { column: 0, row: 0 }))
        );
    }

    #[test]
    fn left_climbs_to_the_parent_folder_row() {
        let tree = tree();
        assert_eq!(
            tree_step(Some(&tree), Some(stage(2)), Dir::Left),
            Some(TreeStep::Move(Slot::Stage { column: 0, row: 1 }))
        );
        assert_eq!(
            tree_step(Some(&tree), Some(stage(3)), Dir::Left),
            Some(TreeStep::Move(Slot::Stage { column: 0, row: 0 }))
        );
    }

    #[test]
    fn left_on_a_top_level_folder_has_no_parent_and_declines_the_key() {
        // A collapsed top-level folder has no parent to climb to, so the
        // key falls through to the generic step.
        let tree = FolderTree {
            rows: vec![folder("root", 0, false)],
            offsets: vec![0.0],
            content_height: 10.0,
        };
        assert_eq!(tree_step(Some(&tree), Some(stage(0)), Dir::Left), None);
    }

    #[test]
    fn a_tree_that_is_not_the_stage_declines_every_key() {
        assert_eq!(tree_step(None, Some(stage(0)), Dir::Right), None);
    }
}
