//! The Track-menu effect registry: the bridge's dispatch surface for the
//! intent vocabulary.
//!
//! The bridge's row adapter and the Track-menu host hand a
//! [`TrackMenuIntent`] here instead of naming the function that owns the
//! effect. The function itself lives in the app crate — the View surfaces'
//! seams (Fidelity analyze/inspect, the Inline Tag Editor's entry point,
//! playlist reorder) and the platform adapters (reveal in folder, move to
//! Trash, the folder picker) — and the app composition installs it once at
//! mount. That is what keeps the bridge tree free of `screens::`, `shell::`
//! and `platform::` paths while the menus still apply every intent exactly as
//! before.
//!
//! The registry is engine-thread state, like every other signal in the
//! bridge: a thread-local installed once per process. A harness that never
//! installs it answers every intent with a no-op, so a headless suite that
//! only mounts the shell still compiles and runs.
//!
//! This module is the seam only. The implementations are the app crate's:
//! the app composition installs them once at mount.

use std::cell::RefCell;
use std::rc::Rc;

use nsh_core::prelude::*;
use riff_gui_model::intent::{PlatformIntent, QueueRowIntent, TrackMenuIntent};

use crate::UiModel;
use crate::state::UiState;

/// The installed implementation: one function per intent, called with the
/// engine-thread model and the signal bundle.
pub type IntentHandler = Rc<dyn Fn(Stored<UiModel>, UiState, &TrackMenuIntent)>;

/// The queue-row handler: one function per queue verb, over the upcoming
/// window position the row addresses.
pub type QueueRowHandler = Rc<dyn Fn(Stored<UiModel>, UiState, &QueueRowIntent)>;

/// The platform-effect handler: one function per platform effect a View
/// surface asks for (reveal a file in the file manager, register a library
/// path). The adapters that own the effects live in the app crate, so a
/// surface never names them.
pub type PlatformHandler = Rc<dyn Fn(Stored<UiModel>, UiState, &PlatformIntent)>;

/// The effect registry: the app composition's one dispatch surface.
///
/// Every intent the menus emit is answered here. The default handler does
/// nothing, which is the state a harness that mounts only the shell sees.
#[derive(Clone, Default)]
pub struct IntentRegistry {
    handler: Option<IntentHandler>,
    queue_handler: Option<QueueRowHandler>,
    platform_handler: Option<PlatformHandler>,
}

impl IntentRegistry {
    /// A registry that answers every intent with a no-op.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            handler: None,
            queue_handler: None,
            platform_handler: None,
        }
    }

    /// The app composition's install: the one handler that owns every effect.
    #[must_use]
    pub fn with_handler(handler: IntentHandler) -> Self {
        Self {
            handler: Some(handler),
            queue_handler: None,
            platform_handler: None,
        }
    }

    /// The queue-row verbs' handler, installed beside the Track-menu one.
    #[must_use]
    pub fn with_queue_handler(mut self, handler: QueueRowHandler) -> Self {
        self.queue_handler = Some(handler);
        self
    }

    /// The platform-effect handler, installed beside the Track-menu and
    /// queue-row ones.
    #[must_use]
    pub fn with_platform_handler(mut self, handler: PlatformHandler) -> Self {
        self.platform_handler = Some(handler);
        self
    }

    /// Apply one Track-menu intent. A registry with no handler installed does
    /// nothing.
    pub fn apply(&self, model: Stored<UiModel>, state: UiState, intent: &TrackMenuIntent) {
        if let Some(handler) = &self.handler {
            handler(model, state, intent);
        }
    }

    /// Apply one queue-row verb. A registry with no handler installed does
    /// nothing.
    pub fn apply_queue(&self, model: Stored<UiModel>, state: UiState, intent: &QueueRowIntent) {
        if let Some(handler) = &self.queue_handler {
            handler(model, state, intent);
        }
    }

    /// Apply one platform effect. A registry with no handler installed does
    /// nothing.
    pub fn apply_platform(&self, model: Stored<UiModel>, state: UiState, intent: &PlatformIntent) {
        if let Some(handler) = &self.platform_handler {
            handler(model, state, intent);
        }
    }
}

thread_local! {
    /// The one registry the app composition installed at mount. Engine-thread
    /// state, like every other signal in the bridge.
    static REGISTRY: RefCell<IntentRegistry> = const { RefCell::new(IntentRegistry::none()) };
}

/// Install the app composition's registry. Idempotent by construction: the
/// last install wins, exactly as the tray's does.
pub fn install(registry: IntentRegistry) {
    REGISTRY.with(|cell| *cell.borrow_mut() = registry);
}

/// Apply one Track-menu intent through the installed registry.
pub fn apply(model: Stored<UiModel>, state: UiState, intent: &TrackMenuIntent) {
    REGISTRY.with(|cell| cell.borrow().apply(model, state, intent));
}

/// Apply one queue-row verb through the installed registry.
pub fn apply_queue(model: Stored<UiModel>, state: UiState, intent: &QueueRowIntent) {
    REGISTRY.with(|cell| cell.borrow().apply_queue(model, state, intent));
}

/// Apply one platform effect through the installed registry.
pub fn apply_platform(model: Stored<UiModel>, state: UiState, intent: &PlatformIntent) {
    REGISTRY.with(|cell| cell.borrow().apply_platform(model, state, intent));
}

/// Whether a registry with a handler is installed. A headless harness that
/// never installs one dispatches every intent to the no-op.
#[must_use]
pub fn is_installed() -> bool {
    REGISTRY.with(|cell| cell.borrow().handler.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_uninstalled_registry_answers_every_intent_with_a_noop() {
        // The registry's default is the no-op; a harness that mounts only the
        // shell still compiles and runs.
        let registry = IntentRegistry::none();
        assert!(registry.handler.is_none());
        assert!(registry.queue_handler.is_none());
    }
}
