//! A cancellable token tree shared by library workers.
//!
//! One root token is cancelled at shutdown and by cancel-all actions; every
//! service, scan root, and pass run holds a descendant. Cancelling a token
//! cancels it and all of its descendants recursively, while a sibling branch
//! keeps running. Cancellation is idempotent and a child created from an
//! already-cancelled parent starts cancelled.
//!
//! A node holds its children weakly, so short-lived children (one scan root,
//! one pass run) do not leak through the long-lived parent. The cancellation
//! bit is an atomic, so checking it from a wait loop costs no lock.

use riff_persistence::sync::MutexExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// A node in the cancel tree. Clones of a [`CancelToken`] share one node.
#[derive(Debug)]
struct CancelNode {
    cancelled: AtomicBool,
    children: Mutex<Vec<Weak<CancelNode>>>,
}

impl CancelNode {
    fn new(cancelled: bool) -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(cancelled),
            children: Mutex::new(Vec::new()),
        })
    }

    /// Mark this node cancelled and cascade into every live child.
    ///
    /// The flag is set while the children lock is held, and [`CancelToken::child`]
    /// checks it under the same lock before registering. That pairing means a
    /// child racing with a parent's cancellation either starts cancelled or is
    /// already registered and gets swept by the cascade.
    fn cancel_cascade(&self) {
        let mut live_children = Vec::new();
        {
            let mut children = self.children.lock_or_recover();
            self.cancelled.store(true, Ordering::SeqCst);
            children.retain(|child| {
                if let Some(child) = child.upgrade() {
                    live_children.push(child);
                    true
                } else {
                    false
                }
            });
        }
        for child in live_children {
            child.cancel_cascade();
        }
    }
}

/// A cloneable handle to one node of the cancel tree.
///
/// Clones share state: cancelling any clone cancels the same node and its
/// descendants.
#[derive(Clone, Debug)]
pub struct CancelToken {
    node: Arc<CancelNode>,
}

impl CancelToken {
    /// A fresh, uncancelled root token.
    #[must_use]
    pub fn new() -> Self {
        Self {
            node: CancelNode::new(false),
        }
    }

    /// A child of this token.
    ///
    /// The child is independent until this token is cancelled. If this token
    /// is already cancelled, the child starts cancelled too.
    #[must_use]
    pub fn child(&self) -> Self {
        let mut children = self.node.children.lock_or_recover();
        if self.node.cancelled.load(Ordering::SeqCst) {
            return Self {
                node: CancelNode::new(true),
            };
        }
        let node = CancelNode::new(false);
        children.push(Arc::downgrade(&node));
        Self { node }
    }

    /// Cancel this token and every descendant.
    ///
    /// Idempotent; safe to call concurrently.
    pub fn cancel(&self) {
        self.node.cancel_cascade();
    }

    /// Whether this token has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.node.cancelled.load(Ordering::SeqCst)
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::CancelToken;

    #[test]
    fn cancelling_a_parent_cancels_children_and_grandchildren() {
        let root = CancelToken::new();
        let child = root.child();
        let grandchild = child.child();
        let sibling = root.child();

        assert!(!root.is_cancelled());
        root.cancel();

        assert!(root.is_cancelled());
        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());
        assert!(sibling.is_cancelled());
    }

    #[test]
    fn cancelling_a_child_leaves_parent_and_siblings_running() {
        let root = CancelToken::new();
        let child = root.child();
        let grandchild = child.child();
        let sibling = root.child();
        let sibling_child = sibling.child();

        child.cancel();

        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());
        assert!(!root.is_cancelled());
        assert!(!sibling.is_cancelled());
        assert!(!sibling_child.is_cancelled());
    }

    #[test]
    fn cancellation_is_idempotent() {
        let root = CancelToken::new();
        let child = root.child();

        root.cancel();
        root.cancel();
        child.cancel();
        root.cancel();

        assert!(root.is_cancelled());
        assert!(child.is_cancelled());
    }

    #[test]
    fn a_child_of_a_cancelled_parent_starts_cancelled() {
        let root = CancelToken::new();
        root.cancel();

        let child = root.child();
        assert!(child.is_cancelled());
        let grandchild = child.child();
        assert!(grandchild.is_cancelled());
    }

    #[test]
    fn independent_roots_are_isolated() {
        let left = CancelToken::new();
        let right = CancelToken::new();

        left.cancel();

        assert!(left.is_cancelled());
        assert!(!right.is_cancelled());
        assert!(!right.child().is_cancelled());
    }
}
