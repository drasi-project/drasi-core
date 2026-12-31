// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    cell::Cell,
    collections::BTreeMap,
    fmt::Display,
    future::{ready, Ready},
    pin::Pin,
    sync::{Arc, Mutex},
};

use drasi_core_types::sync::MutexExt;
use futures_util::{stream, stream::BoxStream, StreamExt};
use serde::{de::DeserializeOwned, Serialize};

use super::{graph_side::GraphSide, Error, Result};

thread_local! {
    /// Whether the codec of the state runs in this thread.
    static STORED: Cell<bool> = const { Cell::new(false) };
}

/// Returns whether a value is written in its stored form, which keeps the type of
/// each value. Only the codec of the state says so: a reaction can write to a file in
/// a binary format too, and that is the outside.
pub(super) fn is_stored() -> bool {
    STORED.get()
}

/// Runs the codec of the state.
fn stored<T>(codec: impl FnOnce() -> T) -> T {
    /// Puts back what was there, after a panic too.
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            STORED.set(self.0);
        }
    }
    let _before = Before(STORED.replace(true));
    codec()
}

/// A value of the state as its bytes, or why it has none.
pub(super) fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, String> {
    stored(|| rmp_serde::to_vec_named(value)).map_err(|error| error.to_string())
}

fn decode<T: DeserializeOwned>(map: &str, key: &str, bytes: &[u8]) -> Result<T> {
    stored(|| rmp_serde::from_slice(bytes)).map_err(|error| {
        let place = place_of(map, key);
        let wanted = std::any::type_name::<T>();
        Error::permanent(format!(
            "the stored value of {place} is not a {wanted}: {error}"
        ))
    })
}

fn place_of(map: &str, key: &str) -> impl Display {
    match map {
        "" => format!("`{key}`"),
        map => format!("`{key}` in the map `{map}`"),
    }
}

type Writes = BTreeMap<(String, String), Option<Vec<u8>>>;

/// The state of a component in one step: what it reads and writes is a part of
/// the step (Rule C6). It has the calls of [`StateMap`] for a component that
/// needs no names.
pub struct State(StateMap);

impl State {
    pub(super) fn new(graph: Arc<dyn GraphSide>) -> Self {
        Self(StateMap {
            graph,
            writes: Arc::new(Mutex::new(Some(Writes::new()))),
            name: String::new(),
        })
    }

    /// Ends the step for every map of it.
    pub(super) fn into_writes(self) -> Writes {
        self.0.writes.lock_recover().take().unwrap_or_default()
    }

    /// A map of the state, by its name. A step can use several at once, and each
    /// shows what the step wrote.
    pub fn map(&self, name: &str) -> StateMap {
        StateMap {
            graph: self.0.graph.clone(),
            writes: self.0.writes.clone(),
            name: name.to_owned(),
        }
    }

    /// [`StateMap::get`] for a value that is in no map.
    ///
    /// # Errors
    ///
    /// Returns an error of the store, or a permanent error when the value does
    /// not fit `T`.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.0.get(key).await
    }

    /// [`StateMap::entries`] for the values that are in no map.
    pub fn entries<T: DeserializeOwned + Send + 'static>(
        &self,
    ) -> BoxStream<'static, Result<(String, T)>> {
        self.0.entries()
    }

    /// [`StateMap::put`] for a value that is in no map.
    ///
    /// # Errors
    ///
    /// Returns a permanent error for a value that cannot be stored.
    pub fn put(&mut self, key: &str, value: impl Serialize) -> Ready<Result<()>> {
        self.0.put(key, value)
    }

    /// [`StateMap::remove`] for a value that is in no map.
    ///
    /// # Errors
    ///
    /// Returns an error of the store.
    pub fn remove(&mut self, key: &str) -> Ready<Result<()>> {
        self.0.remove(key)
    }
}

/// A map in the state of a component, in one step.
pub struct StateMap {
    graph: Arc<dyn GraphSide>,
    /// What the step wrote in all maps. None after its end.
    writes: Arc<Mutex<Option<Writes>>>,
    name: String,
}

impl StateMap {
    /// Runs `work` on the writes of the step.
    fn in_step<T>(&self, work: impl FnOnce(&mut Writes) -> T) -> Result<T> {
        match &mut *self.writes.lock_recover() {
            Some(writes) => Ok(work(writes)),
            None => Err(Error::permanent(
                "the step has ended, and its state with it",
            )),
        }
    }

    /// Reads a value, as this step has it.
    ///
    /// # Errors
    ///
    /// Returns an error of the store, or a permanent error when the value does
    /// not fit `T`.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let place = (self.name.clone(), key.to_owned());
        let bytes = match self.in_step(|writes| writes.get(&place).cloned())? {
            Some(written) => written,
            None => self.graph.read(&self.name, key).await?,
        };
        bytes
            .map(|bytes| decode(&self.name, key, &bytes))
            .transpose()
    }

    /// Every key of this map with its value, as the step has them at the call, in the
    /// order of the keys: `a10` comes before `a2`.
    pub fn entries<T: DeserializeOwned + Send + 'static>(
        &self,
    ) -> BoxStream<'static, Result<(String, T)>> {
        let written = self.in_step(|writes| {
            let of_map = writes.iter().filter(|((map, _), _)| *map == self.name);
            let of_map = of_map.map(|((_, key), value)| (key.clone(), value.clone()));
            of_map.collect::<BTreeMap<_, _>>()
        });
        let written = match written {
            Ok(written) => written,
            Err(ended) => return stream::iter([Err(ended)]).boxed(),
        };
        let stored = self.graph.entries(&self.name);
        decoded(&self.name, in_order(stored, written))
    }

    /// Stores a value. It takes the value itself or a reference to it, as
    /// [`super::Push::with_state`] does.
    ///
    /// The value is written into the step at once, and nothing waits: the graph stores it
    /// with the rest of the step.
    ///
    /// # Errors
    ///
    /// Returns a permanent error for a value that cannot be stored.
    pub fn put(&mut self, key: &str, value: impl Serialize) -> Ready<Result<()>> {
        ready(match encode(&value) {
            Ok(bytes) => self.write(key, Some(bytes)),
            Err(why) => Err(Error::permanent(format!(
                "the value of {} cannot be stored: {why}",
                place_of(&self.name, key)
            ))),
        })
    }

    /// Removes a value. There may be none.
    ///
    /// # Errors
    ///
    /// Returns an error of the store.
    pub fn remove(&mut self, key: &str) -> Ready<Result<()>> {
        ready(self.write(key, None))
    }

    fn write(&self, key: &str, value: Option<Vec<u8>>) -> Result<()> {
        let place = (self.name.clone(), key.to_owned());
        self.in_step(|writes| writes.insert(place, value))?;
        Ok(())
    }
}

/// The stored entries with what a step wrote, in the order of the keys. Both come in it.
fn in_order(
    stored: BoxStream<'static, Result<(String, Vec<u8>)>>,
    written: BTreeMap<String, Option<Vec<u8>>>,
) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
    let from = (stored.peekable(), written);
    let merged = stream::unfold(from, |(mut stored, mut written)| async move {
        loop {
            let next = Pin::new(&mut stored).peek().await;
            let is_written = match (next, written.first_key_value()) {
                (Some(Err(_)), _) | (_, None) => false,
                (None, Some(_)) => true,
                (Some(Ok((key, _))), Some((new, _))) => new <= key,
            };
            if !is_written {
                let entry = stored.next().await?;
                return Some((entry, (stored, written)));
            }
            let (key, value) = written.pop_first()?;
            // What the step wrote goes before what was stored with the same key.
            let same = |entry: &Result<(String, _)>| matches!(entry, Ok((old, _)) if *old == key);
            Pin::new(&mut stored).next_if(same).await;
            if let Some(value) = value {
                return Some((Ok((key, value)), (stored, written)));
            }
        }
    });
    merged.boxed()
}

fn decoded<T: DeserializeOwned + Send + 'static>(
    map: &str,
    entries: BoxStream<'static, Result<(String, Vec<u8>)>>,
) -> BoxStream<'static, Result<(String, T)>> {
    let map = map.to_owned();
    let entries = entries.map(move |entry| {
        let (key, bytes) = entry?;
        let value = decode(&map, &key, &bytes)?;
        Ok((key, value))
    });
    entries.boxed()
}

/// The state of a component, to read only.
#[derive(Clone)]
pub struct StateView {
    graph: Arc<dyn GraphSide>,
    name: String,
}

impl StateView {
    pub(super) fn new(graph: Arc<dyn GraphSide>) -> Self {
        Self {
            graph,
            name: String::new(),
        }
    }

    /// Reads a value.
    ///
    /// # Errors
    ///
    /// Returns an error of the store, or a permanent error when the value does
    /// not fit `T`.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let stored = self.graph.read(&self.name, key).await?;
        stored
            .map(|bytes| decode(&self.name, key, &bytes))
            .transpose()
    }

    /// A map of the state, by its name.
    pub fn map(&self, name: &str) -> StateView {
        Self {
            graph: self.graph.clone(),
            name: name.to_owned(),
        }
    }

    /// Every key of this map with its value, in the order of the keys: `a10` comes
    /// before `a2`.
    pub fn entries<T: DeserializeOwned + Send + 'static>(
        &self,
    ) -> BoxStream<'static, Result<(String, T)>> {
        decoded(&self.name, self.graph.entries(&self.name))
    }
}
