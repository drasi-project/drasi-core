// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, VecDeque},
    ops::Bound,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, MutexGuard},
};

use drasi_contracts::{
    contract::{Error, Result},
    sync::MutexExt,
};
use futures_util::{
    future::{ready, BoxFuture},
    stream::{poll_fn, BoxStream},
    StreamExt,
};
use im::OrdMap;

use crate::session::text;

/// What a step wrote to the state, by map and key. `None` removes the value.
pub type StateWrites = BTreeMap<(String, String), Option<Vec<u8>>>;

/// The state of one component, to read.
pub trait StateRead: Send + Sync + 'static {
    /// Reads one value. `map` is empty for the values that are in no map.
    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>>;

    /// Reads every value of one map, as they are at the call, in the order of the
    /// keys.
    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>>;
}

/// Where the state of one component of a memory graph is kept (C7).
///
/// The state goes with the step, both or neither (C6). So [`Self::write`]
/// cannot fail and cannot wait: the runner calls it under the lock of the flow,
/// just before the flow takes the step.
///
/// A logged graph has no store of its own for a component: the runner keeps the state in
/// memory, and the write of each step has what the step changed.
///
/// A panic of a store is a failure of its component, with
/// [`Failure::State`](crate::Failure::State). The step does not count then. After a panic
/// in [`Self::write`] or [`Self::clear`] nobody knows what the store has, so only an
/// object that begins again can run ([`RunnerError::Torn`](crate::RunnerError::Torn)).
pub trait StateStore: StateRead {
    /// The state as it is now, whatever is written later. A reader that starts
    /// gets it together with its place in the buffer (B4), so this too is called
    /// under the lock of the flow and cannot wait. Its cost must not grow with the
    /// state.
    fn snapshot(&self) -> Arc<dyn StateRead>;

    /// Takes the writes of one step, all of them.
    fn write(&self, writes: StateWrites);

    /// Throws everything away: the component begins again (B6, G6). The runner
    /// takes a snapshot before it and drops that one later, so a store in memory
    /// does not free a large state under the lock.
    fn clear(&self);
}

/// The store of a component as the runner calls it: a panic of the store is an
/// error, and does not poison the lock that the runner holds.
#[derive(Clone)]
pub(crate) struct Store(Arc<dyn StateStore>);

impl Store {
    /// The store of the host, or else one in memory.
    pub(crate) fn new(store: Option<Arc<dyn StateStore>>) -> Self {
        Self(store.unwrap_or_else(|| Arc::new(MemoryState::default())))
    }

    /// Both are one store.
    pub(crate) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn call<T>(&self, call: impl FnOnce(&dyn StateStore) -> T) -> Result<T> {
        catch_unwind(AssertUnwindSafe(|| call(&*self.0))).map_err(|panic| {
            let text = text(&*panic);
            Error::permanent(format!("a panic of the state store: {text}"))
        })
    }

    pub(crate) fn reads(&self) -> Arc<dyn StateRead> {
        self.0.clone()
    }

    pub(crate) fn snapshot(&self) -> Result<Arc<dyn StateRead>> {
        self.call(StateStore::snapshot)
    }

    pub(crate) fn write(&self, writes: StateWrites) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        self.call(|store| store.write(writes))
    }

    /// Returns what was thrown away too, to drop without the lock.
    pub(crate) fn clear(&self) -> (Option<Arc<dyn StateRead>>, Result<()>) {
        match self.snapshot() {
            Ok(old) => (Some(old), self.call(StateStore::clear)),
            Err(error) => (None, Err(error)),
        }
    }
}

type Map = OrdMap<Arc<str>, Arc<[u8]>>;

/// The values by map and key. A clone shares everything, and a change of one
/// copies only the few nodes of the tree on the way to it.
type Values = OrdMap<Arc<str>, Map>;

/// The state of one component in memory.
#[derive(Debug, Default)]
pub struct MemoryState {
    values: Mutex<Values>,
}

impl MemoryState {
    /// Each change is one insert or one removal, so the maps are whole after a
    /// panic.
    fn values(&self) -> MutexGuard<'_, Values> {
        self.values.lock_recover()
    }
}

/// How many entries are read from the tree at once.
const ENTRIES: usize = 64;

/// The entries of a map in the order of the keys. A key and a value are copied
/// when the stream comes to them.
fn entries(map: Map) -> impl Iterator<Item = (String, Vec<u8>)> {
    let mut next: VecDeque<(Arc<str>, Arc<[u8]>)> = VecDeque::new();
    let mut last: Option<Arc<str>> = None;
    std::iter::from_fn(move || {
        if next.is_empty() {
            let from = match &last {
                Some(last) => Bound::Excluded(&**last),
                None => Bound::Unbounded,
            };
            let entries = map.range::<_, str>((from, Bound::Unbounded));
            next.extend(
                entries
                    .take(ENTRIES)
                    .map(|(key, bytes)| (key.clone(), bytes.clone())),
            );
        }
        let (key, bytes) = next.pop_front()?;
        let entry = (key.to_string(), bytes.to_vec());
        last = Some(key);
        Some(entry)
    })
}

impl StateRead for MemoryState {
    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        let value = self.values().get(map).and_then(|map| map.get(key)).cloned();
        Box::pin(ready(Ok(value.map(|bytes| bytes.to_vec()))))
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        let map = self.values().get(map).cloned().unwrap_or_default();
        let mut entries = entries(map);
        poll_fn(move |_| std::task::Poll::Ready(entries.next().map(Ok))).boxed()
    }
}

impl StateStore for MemoryState {
    fn snapshot(&self) -> Arc<dyn StateRead> {
        let values = Mutex::new(self.values().clone());
        Arc::new(Self { values })
    }

    fn write(&self, writes: StateWrites) {
        let mut values = self.values();
        for ((map, key), value) in writes {
            match (value, values.get_mut(&*map)) {
                (Some(bytes), Some(map)) => {
                    map.insert(key.into(), bytes.into());
                }
                (Some(bytes), None) => {
                    values.insert(map.into(), Map::unit(key.into(), bytes.into()));
                }
                (None, Some(map)) => {
                    map.remove(&*key);
                }
                (None, None) => {}
            }
        }
    }

    fn clear(&self) {
        *self.values() = Values::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRIES: usize = 100_000;

    fn write(state: &MemoryState, key: usize, value: Option<&[u8]>) {
        let place = ("orders".to_owned(), format!("{key:06}"));
        state.write([(place, value.map(<[u8]>::to_vec))].into());
    }

    fn large() -> MemoryState {
        let state = MemoryState::default();
        let writes = (0..ENTRIES).map(|key| {
            let place = ("orders".to_owned(), format!("{key:06}"));
            (place, Some(b"a".to_vec()))
        });
        state.write(writes.collect());
        state
    }

    /// How many of the values have been copied: a copy of a tree node has one
    /// more reference to each of its values.
    fn copies(state: &MemoryState) -> usize {
        let values = state.values();
        let orders = values.get("orders").expect("the map");
        let references = orders.values().map(|value| Arc::strong_count(value) - 1);
        references.sum()
    }

    #[tokio::test]
    async fn c7_a_write_after_a_snapshot_and_a_read_of_a_map_copy_almost_nothing() {
        let state = large();
        let before = state.snapshot();
        write(&state, 7, Some(b"b"));
        write(&state, ENTRIES, Some(b"b"));
        assert!(copies(&state) < 1_000, "{}", copies(&state));
        let mut entries = state.entries("orders");
        assert!(copies(&state) < 1_000, "{}", copies(&state));
        write(&state, 0, None);

        // Each reads the state of the moment at which it was asked for.
        let mut read = Vec::new();
        while let Some(entry) = entries.next().await {
            read.push(entry.expect("an entry"));
        }
        assert_eq!(read.len(), ENTRIES + 1);
        assert!(read.is_sorted_by(|a, b| a.0 < b.0));
        assert_eq!(read[7], ("000007".to_owned(), b"b".to_vec()));
        assert_eq!(before.entries("orders").count().await, ENTRIES);
        assert_eq!(state.entries("orders").count().await, ENTRIES);
        let old = before.read("orders", "000007").await.expect("a read");
        assert_eq!(old.as_deref(), Some(&b"a"[..]));
    }
}
