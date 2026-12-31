//! Shared planning for the library-wide passes: eligibility enumeration.
//!
//! Every library-wide pass (the `ReplayGain` Pass, the Fidelity Pass and the
//! Fingerprint Pass) starts from the Library's flat `all_track_ids` list and
//! gates each Track the same way: the pass's [`CancelToken`] is checked at
//! every Track boundary, Tracks under an unavailable Library Path are
//! excluded before any classification or analysis, and skipped Tracks are
//! accounted. Each pass keeps only what is genuinely its own: its per-Track
//! classifier, its batch size, and its apply/flush and album recompute.

use crate::app::traits::RootAvailability;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_persistence::errors::StoreError;
use riff_persistence::store::LibraryQueryStore;
use riff_persistence::track::TrackId;
use std::path::{Path, PathBuf};

/// One Track's classification by its pass.
pub enum Eligibility<T> {
    /// Eligible: the pass will do work on this Track.
    Target(T),
    /// Ineligible: counted as skipped by this pass.
    Skipped,
    /// Ignored with no accounting (for example, a Track whose row vanished
    /// between the listing read and the per-Track resolve).
    Ignored,
}

/// The result of planning one library-wide pass over the Library's Track ids.
pub struct Plan<T> {
    /// Eligible Targets in the order the Store listed them (or path order,
    /// when the planner was asked to sort by path).
    pub targets: Vec<T>,
    /// Tracks whose pass classifier marked them ineligible.
    pub classified_skipped: usize,
    /// Tracks excluded by the `RootAvailability` gate. Counted separately
    /// because the Fidelity Pass reports unavailable Tracks as excluded
    /// rather than as fresh skips.
    pub unavailable: usize,
    /// True when the cancel token stopped planning before every Track was
    /// classified.
    pub cancelled: bool,
}

impl<T> Plan<T> {
    /// Every Track this pass skipped: unavailable plus classifier skips.
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.unavailable + self.classified_skipped
    }
}

/// Plans library-wide eligibility: enumerates `all_track_ids`, checks the
/// cancel token and the `RootAvailability` gate at each Track boundary, and
/// hands the remaining Tracks to the pass's `classify` closure.
pub struct PassPlanner<'a> {
    queries: &'a dyn LibraryQueryStore,
    availability: &'a dyn RootAvailability,
    cancel: &'a CancelToken,
    path_order: bool,
    scope: Option<PathBuf>,
}

impl<'a> PassPlanner<'a> {
    /// A planner over `queries`, gated by `availability` and `cancel`, in
    /// the Store's listing order.
    pub fn new(
        queries: &'a dyn LibraryQueryStore,
        availability: &'a dyn RootAvailability,
        cancel: &'a CancelToken,
    ) -> Self {
        Self {
            queries,
            availability,
            cancel,
            path_order: false,
            scope: None,
        }
    }

    /// Plan in path-ascending order (the Fidelity Pass analyzes in path
    /// order).
    #[must_use]
    pub fn in_path_order(mut self) -> Self {
        self.path_order = true;
        self
    }

    /// Plan only the Tracks under `root` (folder-prefix membership through
    /// the store's policy-key read), or the whole library when `None`.
    #[must_use]
    pub fn in_scope(mut self, root: Option<PathBuf>) -> Self {
        self.scope = root;
        self
    }

    /// Enumerate and classify every eligible Track.
    ///
    /// # Errors
    ///
    /// Returns the Store's error from the `all_track_ids` read; the caller
    /// turns it into its report failure.
    pub fn plan<T>(
        &self,
        mut classify: impl FnMut(&TrackId) -> Eligibility<T>,
    ) -> Result<Plan<T>, StoreError> {
        let mut ids = match self.scope.as_deref() {
            Some(root) => self.queries.track_ids_in_folder_tree(root)?,
            None => self.queries.all_track_ids()?,
        };
        if self.path_order {
            ids.sort_by(|a, b| a.0.cmp(&b.0));
        }
        let mut plan = Plan {
            targets: Vec::new(),
            classified_skipped: 0,
            unavailable: 0,
            cancelled: false,
        };
        for id in ids {
            if self.cancel.is_cancelled() {
                plan.cancelled = true;
                break;
            }
            if !self.availability.is_path_available(Path::new(&id.0)) {
                // Tracks under an unavailable Library Path are excluded
                // before any classification, decode, or stamp read; they are
                // never failures.
                plan.unavailable += 1;
                continue;
            }
            match classify(&id) {
                Eligibility::Target(target) => plan.targets.push(target),
                Eligibility::Skipped => plan.classified_skipped += 1,
                Eligibility::Ignored => {}
            }
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::FnRootAvailability;
    use riff_persistence::test_support::StubLibraryQueryStore;
    use std::sync::Arc;

    fn ids(paths: &[&str]) -> Vec<TrackId> {
        paths.iter().map(|p| TrackId((*p).to_string())).collect()
    }

    fn listing(paths: &[&str]) -> StubLibraryQueryStore {
        let all = ids(paths);
        StubLibraryQueryStore::empty().with_all_track_ids(move || all.clone())
    }

    #[test]
    fn plan_counts_unavailable_and_classified_skips_separately() {
        let queries = listing(&[
            "music/online.flac",
            "offline/hidden.flac",
            "music/fresh.flac",
        ]);
        let availability =
            FnRootAvailability::new(|path: &Path| !path.to_string_lossy().starts_with("offline/"));
        let cancel = CancelToken::new();
        let planner = PassPlanner::new(&queries, &availability, &cancel);

        let plan = planner
            .plan(|id| {
                if id.0.ends_with("fresh.flac") {
                    Eligibility::Skipped
                } else {
                    Eligibility::Target(id.0.clone())
                }
            })
            .expect("listing reads");

        assert_eq!(plan.targets, vec!["music/online.flac".to_string()]);
        assert_eq!(plan.unavailable, 1, "availability gate owns its count");
        assert_eq!(plan.classified_skipped, 1, "classifier skips counted too");
        assert_eq!(plan.skipped(), 2);
        assert!(!plan.cancelled);
    }

    #[test]
    fn plan_stops_at_the_cancel_token_and_keeps_prior_accounting() {
        let queries = listing(&["music/a.flac", "music/b.flac", "offline/hidden.flac"]);
        let availability =
            FnRootAvailability::new(|path: &Path| !path.to_string_lossy().starts_with("offline/"));
        let cancel = CancelToken::new();
        let planner = PassPlanner::new(&queries, &availability, &cancel);

        let mut classified = Vec::new();
        let plan = planner
            .plan(|id| {
                classified.push(id.0.clone());
                if id.0 == "music/b.flac" {
                    cancel.cancel();
                }
                Eligibility::Target(id.0.clone())
            })
            .expect("listing reads");

        assert!(plan.cancelled, "cancel during planning is reported");
        assert_eq!(
            plan.targets,
            vec!["music/a.flac".to_string(), "music/b.flac".to_string()],
            "the third Track is never classified after cancel"
        );
        assert_eq!(classified, vec!["music/a.flac", "music/b.flac"]);
        assert_eq!(plan.unavailable, 0, "unavailable list not reached");
    }

    #[test]
    fn plan_sorted_by_path_orders_classification_inputs() {
        let queries = listing(&["music/b.flac", "music/a.flac"]);
        let availability = FnRootAvailability::new(|_path: &Path| true);
        let cancel = CancelToken::new();

        let plan = PassPlanner::new(&queries, &availability, &cancel)
            .in_path_order()
            .plan(|id| Eligibility::Target(id.0.clone()))
            .expect("listing reads");

        assert_eq!(
            plan.targets,
            vec!["music/a.flac".to_string(), "music/b.flac".to_string()]
        );
    }

    #[test]
    fn plan_returns_the_store_error_from_listing() {
        let queries = StubLibraryQueryStore::failing("store is dead");
        let availability = FnRootAvailability::new(|_path: &Path| true);
        let cancel = CancelToken::new();
        let planner = PassPlanner::new(&queries, &availability, &cancel);

        let result = planner.plan(|id| Eligibility::Target(id.0.clone()));

        assert!(result.is_err(), "listing failure surfaces to the pass");
    }

    #[test]
    fn availability_gate_is_shared_by_an_always_available_planner() {
        let queries = listing(&["music/a.flac"]);
        let availability = Arc::new(crate::test_support::AlwaysAvailable);
        let cancel = CancelToken::new();
        let planner = PassPlanner::new(&queries, availability.as_ref(), &cancel);

        let plan = planner
            .plan(|id| Eligibility::Target(id.0.clone()))
            .expect("listing reads");
        assert_eq!(plan.unavailable, 0);
        assert_eq!(plan.targets, vec!["music/a.flac".to_string()]);
        assert!(crate::test_support::AlwaysAvailable.is_path_available(Path::new("music/a.flac")));
    }
}
