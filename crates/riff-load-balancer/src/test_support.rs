//! Test-support fakes for the background-load subsystem.
//!
//! Test-only by convention — nothing in production constructs one. They sit
//! in this crate because the orphan rule pins the implementations of the
//! crate's ports to the crate that owns the ports.

use crate::infra::ports::{ThreadQos, ThreadQosClass};
use std::sync::Mutex;
use std::thread::{self, ThreadId};

/// In-memory [`ThreadQos`] fake: records every requested class together with
/// the thread it ran on, so tests can assert which threads requested the OS
/// background class without touching real OS scheduling.
#[derive(Default)]
pub struct RecordingThreadQos {
    calls: Mutex<Vec<(ThreadId, ThreadQosClass)>>,
}

impl RecordingThreadQos {
    /// A fresh recording fake with no calls.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every recorded request, in order, with the calling thread's id.
    #[must_use]
    pub fn calls(&self) -> Vec<(ThreadId, ThreadQosClass)> {
        self.calls.lock().unwrap().clone()
    }

    /// The requested classes, in order.
    #[must_use]
    pub fn classes(&self) -> Vec<ThreadQosClass> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, class)| *class)
            .collect()
    }

    /// Forget every recorded request.
    pub fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl ThreadQos for RecordingThreadQos {
    fn apply(&self, class: ThreadQosClass) {
        self.calls
            .lock()
            .unwrap()
            .push((thread::current().id(), class));
    }
}
