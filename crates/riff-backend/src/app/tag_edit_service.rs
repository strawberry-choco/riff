//! The Tag Edit Service: persists one user Tag Edit as ONE durable Store
//! change and reports a single combined outcome (ADR 0006, ADR 0024).
//!
//! Tag Edit is Store-only: the imported base tags stay in the Application
//! Store, the user's edit is recorded as per-field overrides, and no file is
//! written anywhere. `ReplayGain` rides the same Store commit; the
//! [`MetadataWriter`](crate::app::traits::MetadataWriter) port belongs to the
//! explicit Tag Export and nothing here calls it.
//!
//! The module splits into two halves wired over unbounded crossbeam channels:
//!
//! - [`TagEditService`] is the front-end seam the UI holds as
//!   `Box<dyn TagEdits>`: it submits intent and polls outcomes. It never
//!   blocks and never touches disk.
//! - [`TagEditWorker`] is the blocking back-end that owns the save flow:
//!   committing the edit through the Library mutation port's `apply_tag_edit`
//!   flow (which bumps the session generation per ADR 0002) and reporting
//!   one [`TagEditOutcome`].
//!
//! Threading follows the Audio Engine pattern: nothing here spawns threads.
//! The composition root constructs both halves and runs
//! [`TagEditWorker::run`] on its own dedicated thread; the UI keeps only the
//! boxed front-end handle.

use crate::app::store::LibraryMutationStore;
use crate::app::traits::{ReplayGainTags, TagEdit};
use crate::app::worker_channel::{WorkerChannel, WorkerEndpoint, Workflow, worker_channel};
use crate::domain::TrackId;
use riff_persistence::messages::{CommonKey, DetailMessage};
use riff_persistence::store::TagEditCommit;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::app::WORKER_POLL;

/// One requested Tag Edit: the Track's identity and the edit itself. Pure
/// application-layer DTO.
#[derive(Debug, Clone)]
pub struct TagEditRequest {
    /// Identity of the edited Track in the Application Store.
    pub track_id: TrackId,
    /// The requested edit; absent fields are left alone, `Set` fields write
    /// the user's value, and `Clear` fields remove it.
    pub edit: TagEdit,
    /// The requested `ReplayGain` facts, when the edit carries any. These
    /// are Store analysis facts and ride the same one durable store change as
    /// the descriptive edit.
    pub replaygain: ReplayGainTags,
}

/// The single outcome of one submitted Tag Edit: either the durable Store
/// change landed (or there was nothing to change), or it failed with a keyed
/// sentence over its opaque detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagEditOutcome {
    /// The edit persisted in the Store (or was already in effect).
    Saved,
    /// Nothing durable happened; the message is fit to show in the still-open
    /// Tag Edit dialog.
    Failed { message: DetailMessage },
}

/// Seam between the UI and the background Tag Edit save flow (ADR 0006):
/// send intent, poll outcomes. Implemented by the real front-end over
/// channels and by mocks in tests; injected boxed.
pub trait TagEdits: Send {
    /// Enqueue one Tag Edit for background processing. Never blocks.
    fn submit(&self, request: TagEditRequest);

    /// Drain at most one completed outcome, oldest first. Non-blocking:
    /// `None` means nothing has finished yet.
    fn poll(&self) -> Option<TagEditOutcome>;
}

/// Front-end of the Tag Edit Service: what the UI holds (boxed as
/// `Box<dyn TagEdits>`). Pairs with a [`TagEditWorker`] over channels.
pub struct TagEditService {
    channel: WorkerChannel<TagEditRequest, TagEditOutcome>,
}

impl TagEditService {
    /// Wire a matched ([`TagEditService`], [`TagEditWorker`]) pair over fresh
    /// unbounded channels. Box the returned service as the UI's
    /// `Box<dyn TagEdits>` handle and run the worker on its own thread
    /// (`worker.run()`), exactly like the Audio Engine. `stop` is the
    /// Composition Root's shutdown request for that thread.
    #[must_use]
    pub fn new(
        library_mutations: Box<dyn LibraryMutationStore + Send>,
        stop: Arc<AtomicBool>,
    ) -> (Self, TagEditWorker) {
        let (channel, endpoint) = worker_channel();
        (
            Self { channel },
            TagEditWorker {
                endpoint,
                library_mutations,
                stop,
            },
        )
    }
}

impl TagEdits for TagEditService {
    fn submit(&self, request: TagEditRequest) {
        self.channel.submit(request);
    }

    fn poll(&self) -> Option<TagEditOutcome> {
        self.channel.poll()
    }
}

/// Blocking back-end of the Tag Edit Service: processes submitted edits one
/// at a time, in submission order, and publishes one combined outcome each.
/// Spawns nothing; the composition root runs it on the dedicated tag-edit
/// thread.
pub struct TagEditWorker {
    endpoint: WorkerEndpoint<TagEditRequest, TagEditOutcome>,
    library_mutations: Box<dyn LibraryMutationStore + Send>,
    /// Cooperative stop request from the Composition Root; see [`Self::run`].
    stop: Arc<AtomicBool>,
}

impl TagEditWorker {
    /// Process submitted edits until a stop request arrives or every
    /// [`TagEditService`] front end is dropped. Spawns nothing; run this on
    /// the dedicated tag-edit thread.
    ///
    /// The receive polls on [`WORKER_POLL`] instead of blocking so the stop
    /// flag can be observed while no edit is submitted — the worker's normal
    /// state. A stop is honored between edits: the edit in flight always
    /// finishes and reports its outcome, because a half-applied durable
    /// change is exactly what this service exists to prevent.
    pub fn run(self) {
        let Self {
            endpoint,
            mut library_mutations,
            stop,
        } = self;
        endpoint.serve(&stop, WORKER_POLL, |request| {
            Workflow::Emit(process(request, library_mutations.as_mut()))
        });
    }
}

/// The save flow for one request, collapsed into one outcome: commit the
/// edit (and its sparse `ReplayGain` facts) to the Store in one transaction.
fn process(
    request: TagEditRequest,
    library_mutations: &mut dyn LibraryMutationStore,
) -> TagEditOutcome {
    match library_mutations.apply_tag_edit(&request.track_id, &request.edit, &request.replaygain) {
        Ok(TagEditCommit::Applied | TagEditCommit::Unchanged) => TagEditOutcome::Saved,
        Ok(TagEditCommit::TrackUnknown) => TagEditOutcome::Failed {
            message: DetailMessage::new(CommonKey::TrackNoLongerInLibrary, ""),
        },
        Err(e) => {
            tracing::error!("Failed to persist tag edit for {:?}: {e}", request.track_id);
            TagEditOutcome::Failed {
                message: e.to_detail(),
            }
        }
    }
}
