// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Event injection for this crate's tests.
//!
//! A test injects a [`SourceChange`] into a running mock source, either
//! through [`injector`] for a source constructed in the same library, or by
//! sending the [`INJECT_CONTROL`] custom control notification, whose payload
//! is the change in its JSON form, which also reaches a dynamically loaded
//! library. Injected changes are emitted before generated ones. The source
//! accepts them only while it is started and not paused.

use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::ComponentId;
use drasi_plugin_sdk::types::models::SourceChange;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::{mpsc, watch};

use crate::component::Activity;

/// The custom control kind that injects its payload, a JSON [`SourceChange`].
pub(crate) const INJECT_CONTROL: &str = "drasi.mock.inject";

/// Bound on injected changes not yet emitted.
pub(crate) const INJECTION_CAPACITY: usize = 1024;

pub(crate) struct Shared {
    activity: watch::Receiver<Activity>,
    sender: mpsc::Sender<SourceChange>,
}

/// Injects changes into one mock source.
#[derive(Clone)]
pub(crate) struct MockInjector(Arc<Shared>);

impl MockInjector {
    /// Queues `change` for the source's next emission. Returns `false`, and
    /// queues nothing, while the source is not started, is paused, or has
    /// [`INJECTION_CAPACITY`] changes waiting.
    pub(crate) fn inject(&self, change: SourceChange) -> bool {
        *self.0.activity.borrow() == Activity::Running && self.0.sender.try_send(change).is_ok()
    }
}

/// The receiving side, owned by the source.
pub(crate) struct Injected(mpsc::Receiver<SourceChange>);

impl Injected {
    pub(crate) async fn recv(&mut self) -> SourceChange {
        match self.0.recv().await {
            Some(change) => change,
            None => std::future::pending().await,
        }
    }
}

fn registry() -> &'static Mutex<HashMap<ComponentId, Weak<Shared>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<ComponentId, Weak<Shared>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Creates the injection channel of the source `id` and registers it, so
/// that [`injector`] finds the most recently constructed source with that ID.
pub(crate) fn channel(
    id: &ComponentId,
    activity: watch::Receiver<Activity>,
) -> (MockInjector, Injected) {
    let (sender, receiver) = mpsc::channel(INJECTION_CAPACITY);
    let shared = Arc::new(Shared { activity, sender });
    // The registry holds only weak references, so it stays consistent after a
    // panic elsewhere.
    let mut registry = registry().lock_recover();
    registry.retain(|_, entry| entry.strong_count() > 0);
    registry.insert(id.clone(), Arc::downgrade(&shared));
    drop(registry);
    (MockInjector(shared), Injected(receiver))
}

/// Returns the injector of the most recently constructed live mock source
/// `id` in this library.
pub(crate) fn injector(id: &ComponentId) -> Option<MockInjector> {
    registry()
        .lock_recover()
        .get(id)
        .and_then(Weak::upgrade)
        .map(MockInjector)
}
