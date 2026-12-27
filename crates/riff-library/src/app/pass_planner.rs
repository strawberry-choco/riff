//! Shared planning for the library-wide passes: eligibility enumeration and
//! the batched work loop.
//!
//! Every library-wide pass (the `ReplayGain` Pass, the Fidelity Pass and the
//! Fingerprint Pass) starts from the Library's flat `all_track_ids` list and
//! gates each Track the same way: the pass's cancel flag is checked at every
//! Track boundary, Tracks under an unavailable Library Path are excluded
//! before any classification or analysis, and skipped Tracks are accounted.
//! Each pass keeps only what is genuinely its own: its per-Track classifier,
//! its batch size, and its apply/flush and album recompute.
//!
//! The planner also owns the batched work loop (initial progress, per-Track
//! cancel check, progress after each completed Track, flush at the batch
//! boundary, and the final flush). The three passes differ only in whether a
//! classified Track becomes a batch entry or just a counted completion, and
//! in whether a flush failure stops the loop.

use crate::app::cancel_token::CancelToken;
use crate::app::traits::RootAvailability;
use riff_persistence::errors::StoreError;
use riff_persistence::store::LibraryQueryStore;
use riff_persistence::track::TrackId;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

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
    /// True when the cancel flag stopped planning before every Track was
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

/// Where the planner reads cancellation from: the shared `AtomicBool` lever
/// the Fingerprint Pass still uses, or the [`CancelToken`] the budget-aware
/// passes use.
#[derive(Clone, Copy)]
enum CancelWatch<'a> {
    Flag(&'a AtomicBool),
    Token(&'a CancelToken),
}

impl CancelWatch<'_> {
    fn is_cancelled(self) -> bool {
        match self {
            Self::Flag(flag) => flag.load(Ordering::Relaxed),
            Self::Token(token) => token.is_cancelled(),
        }
    }
}

/// Plans library-wide eligibility: enumerates `all_track_ids`, checks the
/// cancel flag and the `RootAvailability` gate at each Track boundary, and
/// hands the remaining Tracks to the pass's `classify` closure.
pub struct PassPlanner<'a> {
    queries: &'a dyn LibraryQueryStore,
    availability: &'a dyn RootAvailability,
    cancel: CancelWatch<'a>,
    path_order: bool,
}

impl<'a> PassPlanner<'a> {
    /// A planner over `queries`, gated by `availability` and `cancel`, in
    /// the Store's listing order.
    pub fn new(
        queries: &'a dyn LibraryQueryStore,
        availability: &'a dyn RootAvailability,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            queries,
            availability,
            cancel: CancelWatch::Flag(cancel),
            path_order: false,
        }
    }

    /// A planner gated by a [`CancelToken`] instead of a bare flag, in the
    /// Store's listing order.
    pub fn with_token(
        queries: &'a dyn LibraryQueryStore,
        availability: &'a dyn RootAvailability,
        cancel: &'a CancelToken,
    ) -> Self {
        Self {
            queries,
            availability,
            cancel: CancelWatch::Token(cancel),
            path_order: false,
        }
    }

    /// Plan in path-ascending order (the Fidelity Pass analyzes in path
    /// order).
    #[must_use]
    pub fn in_path_order(mut self) -> Self {
        self.path_order = true;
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
        let mut ids = self.queries.all_track_ids()?;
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

/// What one completed Track contributed to the batched work loop.
pub enum Step<B> {
    /// Produced one batch entry: pushed to the batch, counted in progress,
    /// and flushed when the batch is full.
    Entry(B),
    /// Completed and counted in progress, but added nothing to the batch
    /// (the `ReplayGain` Pass's album-only library-wide pass).
    Counted,
    /// Did not complete (a recorded failure): not counted, nothing pushed.
    Pending,
}

/// What a pass's flush reports back to the batched work loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    /// Keep going (or, at the end of the list, done).
    Continue,
    /// Stop the loop now (a store failure was recorded and the pass must end
    /// without starting more work).
    Stop,
}

/// The outcome of one batched work loop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BatchRun {
    /// Tracks that completed (produced an entry or were counted).
    pub done: usize,
    /// True when the cancel flag stopped the loop at a Track boundary.
    pub cancelled: bool,
}

/// Run `targets` through the shared batched work loop: emit initial progress
/// `(0, total)`, check `cancel` at every Track boundary, call `step` for each
/// Track, count completed Steps in progress, push batch entries, flush at
/// `batch_size` via `flush`, and flush once more at the end.
///
/// `state` is the pass's own run state (the pass and its report) so both
/// closures can share it without borrowing conflicts; `step` handles its own
/// pass-specific work and returns what it produced, and `flush` commits the
/// batch and reports whether the loop must stop.
pub fn run_batches<T, B, S>(
    targets: &[T],
    batch_size: usize,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    state: &mut S,
    mut step: impl FnMut(&mut S, &T) -> Step<B>,
    mut flush: impl FnMut(&mut S, &mut Vec<B>) -> Flush,
) -> BatchRun {
    let total = targets.len();
    progress(0, total);
    let mut batch: Vec<B> = Vec::with_capacity(batch_size);
    let mut run = BatchRun::default();
    let mut stopped = false;
    for target in targets {
        if cancel.load(Ordering::Relaxed) {
            run.cancelled = true;
            break;
        }
        match step(state, target) {
            Step::Entry(entry) => {
                batch.push(entry);
                run.done += 1;
                progress(run.done, total);
                if batch.len() >= batch_size && flush(state, &mut batch) == Flush::Stop {
                    stopped = true;
                    break;
                }
            }
            Step::Counted => {
                run.done += 1;
                progress(run.done, total);
            }
            Step::Pending => {}
        }
    }
    if !stopped {
        flush(state, &mut batch);
    }
    run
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
        let cancel = AtomicBool::new(false);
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
    fn plan_stops_at_the_cancel_flag_and_keeps_prior_accounting() {
        let queries = listing(&["music/a.flac", "music/b.flac", "offline/hidden.flac"]);
        let availability =
            FnRootAvailability::new(|path: &Path| !path.to_string_lossy().starts_with("offline/"));
        let cancel = AtomicBool::new(false);
        let planner = PassPlanner::new(&queries, &availability, &cancel);

        let mut classified = Vec::new();
        let plan = planner
            .plan(|id| {
                classified.push(id.0.clone());
                if id.0 == "music/b.flac" {
                    cancel.store(true, Ordering::Relaxed);
                    Eligibility::Target(id.0.clone())
                } else {
                    Eligibility::Target(id.0.clone())
                }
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
        let cancel = AtomicBool::new(false);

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
    fn run_batches_counts_entries_flushes_at_size_and_handles_cancel() {
        let targets: Vec<usize> = (0..5).collect();
        let cancel = AtomicBool::new(false);
        let mut progress = Vec::new();
        let mut flushed: Vec<Vec<usize>> = Vec::new();

        let run = run_batches(
            &targets,
            2,
            &cancel,
            &mut |done, total| progress.push((done, total)),
            &mut (),
            |(), value| {
                if *value == 1 {
                    Step::Pending
                } else {
                    Step::Entry(*value)
                }
            },
            |(), batch: &mut Vec<usize>| {
                if !batch.is_empty() {
                    flushed.push(std::mem::take(batch));
                }
                Flush::Continue
            },
        );

        assert_eq!(run.done, 4, "completed entries count; Pending does not");
        assert!(!run.cancelled);
        assert_eq!(progress, vec![(0, 5), (1, 5), (2, 5), (3, 5), (4, 5)]);
        assert_eq!(flushed, vec![vec![0, 2], vec![3, 4]]);
    }

    #[test]
    fn run_batches_cancel_stops_before_the_next_target_and_flushes_the_partial_batch() {
        let targets: Vec<usize> = (0..5).collect();
        let cancel = AtomicBool::new(false);
        let mut flushed: Vec<Vec<usize>> = Vec::new();

        let run = run_batches(
            &targets,
            2,
            &cancel,
            &mut |_, _| {},
            &mut (),
            |(), value| {
                if *value == 1 {
                    cancel.store(true, Ordering::Relaxed);
                }
                Step::Entry(*value)
            },
            |(), batch: &mut Vec<usize>| {
                if !batch.is_empty() {
                    flushed.push(std::mem::take(batch));
                }
                Flush::Continue
            },
        );

        assert!(run.cancelled);
        assert_eq!(run.done, 2);
        assert_eq!(flushed, vec![vec![0, 1]]);
    }

    #[test]
    fn run_batches_flush_stop_ends_the_loop() {
        let targets: Vec<usize> = (0..5).collect();
        let cancel = AtomicBool::new(false);
        let mut flushed = 0usize;

        let run = run_batches(
            &targets,
            2,
            &cancel,
            &mut |_, _| {},
            &mut (),
            |(), value| Step::Entry(*value),
            |(), batch: &mut Vec<usize>| {
                flushed += 1;
                batch.clear();
                Flush::Stop
            },
        );

        assert_eq!(run.done, 2, "only the first full batch ran");
        assert_eq!(flushed, 1, "a Stop flush ends the pass with no final flush");
    }

    #[test]
    fn plan_returns_the_store_error_from_listing() {
        let queries = StubLibraryQueryStore::failing("store is dead");
        let availability = FnRootAvailability::new(|_path: &Path| true);
        let cancel = AtomicBool::new(false);
        let planner = PassPlanner::new(&queries, &availability, &cancel);

        let result = planner.plan(|id| Eligibility::Target(id.0.clone()));

        assert!(result.is_err(), "listing failure surfaces to the pass");
    }

    #[test]
    fn availability_gate_is_shared_by_an_always_available_planner() {
        let queries = listing(&["music/a.flac"]);
        let availability = Arc::new(crate::test_support::AlwaysAvailable);
        let cancel = AtomicBool::new(false);
        let planner = PassPlanner::new(&queries, availability.as_ref(), &cancel);

        let plan = planner
            .plan(|id| Eligibility::Target(id.0.clone()))
            .expect("listing reads");
        assert_eq!(plan.unavailable, 0);
        assert_eq!(plan.targets, vec!["music/a.flac".to_string()]);
        assert!(crate::test_support::AlwaysAvailable.is_path_available(Path::new("music/a.flac")));
    }
}
