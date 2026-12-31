// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};

use drasi_contracts::contract::{Error, InstanceId, Result};
use tokio::{sync::Notify, time::timeout};

use crate::{world::World, Call, Script};

/// How long a wait of a script lasts before it fails.
pub const WAIT: Duration = Duration::from_secs(20);

static INSTANCES: Mutex<BTreeMap<InstanceId, Scripts>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The scripts of the components of one instance, and the record of every call.
///
/// A scripted component finds its script by the id of its instance and by its
/// own name. The scripts stay until the process ends, so a new object of a
/// component goes on with the same script. Tests that run in one process each
/// need an instance id of their own, which [`Scripts::new`] gives.
///
/// ```
/// # use drasi_scripted_components::Scripts;
/// let audit = Scripts::of("shop").script("audit");
/// assert!(audit.calls().is_empty());
/// ```
#[derive(Clone)]
pub struct Scripts(Arc<Shared>);

struct Shared {
    instance: InstanceId,
    world: Mutex<World>,
    changed: Notify,
}

impl Scripts {
    /// The scripts of an instance with a new id, which no other test of this
    /// process has. Give [`Scripts::instance`] to the instance.
    #[allow(clippy::new_without_default)] // Each call gives another instance.
    pub fn new() -> Self {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        Self::of(&format!("scripted-{number}"))
    }

    /// The scripts of the instance with this id, in this process.
    pub fn of(instance: &str) -> Self {
        let instance = InstanceId::new(instance);
        let mut instances = INSTANCES.lock().unwrap_or_else(PoisonError::into_inner);
        let scripts = instances.entry(instance.clone()).or_insert_with(|| {
            Self(Arc::new(Shared {
                instance,
                world: Mutex::default(),
                changed: Notify::new(),
            }))
        });
        scripts.clone()
    }

    /// The id of the instance.
    pub fn instance(&self) -> &InstanceId {
        &self.0.instance
    }

    /// The script of the component with this name. It can be written before the
    /// component is built.
    pub fn script(&self, component: &str) -> Script {
        Script::new(self.clone(), component)
    }

    /// Every call on every component so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.world().calls.clone()
    }

    /// This moment, for [`Scripts::calls_since`].
    pub fn mark(&self) -> usize {
        self.world().calls.len()
    }

    /// The calls after a mark.
    pub fn calls_since(&self, mark: usize) -> Vec<Call> {
        self.world().calls.get(mark..).unwrap_or_default().to_vec()
    }

    /// Waits until the calls so far are as `done` says.
    ///
    /// # Errors
    ///
    /// Returns an error with `what` and the calls, after [`WAIT`].
    pub async fn wait_for(&self, what: &str, done: impl Fn(&[Call]) -> bool) -> Result<()> {
        self.wait(what, |world| done(&world.calls).then_some(()))
            .await
    }

    pub(crate) async fn wait<T>(
        &self,
        what: &str,
        found: impl Fn(&mut World) -> Option<T>,
    ) -> Result<T> {
        let waited = timeout(WAIT, async {
            loop {
                let changed = self.0.changed.notified();
                if let Some(found) = found(&mut self.world()) {
                    return found;
                }
                changed.await;
            }
        });
        waited.await.map_err(|_| {
            let calls = self.calls();
            let calls: Vec<_> = calls.iter().map(|call| format!("\n  {call}")).collect();
            let calls = calls.concat();
            Error::permanent(format!("waited {WAIT:?} for {what}; the calls:{calls}"))
        })
    }

    /// The data is whole after each change, so a panic elsewhere does no harm.
    pub(crate) fn world(&self) -> MutexGuard<'_, World> {
        self.0.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the world, and wakes everything that waits for a change.
    pub(crate) fn change<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        let result = change(&mut self.world());
        self.0.changed.notify_waiters();
        result
    }

    /// Ends at the next change after the call.
    pub(crate) fn changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.0.changed.notified()
    }
}
