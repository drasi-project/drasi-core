// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph's side of an object that is built before the component can have it.
//!
//! The graph has the settings of an all-or-nothing change only from the apply (rule 58 of
//! `spec/rules/drasilib-as-a-unit.md`), so an object of it has no place in the data flow when
//! it is built. An author gets the graph's side in `build` and can keep it, so it is there
//! already, and gets what is behind it with the place.
//!
//! An object can also have the place of the active one, and then that is behind it from the
//! beginning. For both the index comes last, with the exchange: an author asks for it in
//! `build` (rule C7 of `spec/rules/computation-graph.md`), and until the exchange the active
//! object has the data, so each call of this index is refused (rules 40 and 50).

use std::sync::{Arc, RwLock};

use drasi_contracts::{
    contract::{
        graph_side::{GraphSide, StepWrites},
        Changes, Error, GraphTime, IndexHandle, PushError, Reader, Result,
    },
    sync::RwLockExt as _,
};
use drasi_graph_runner::LaterIndex;
use futures::{
    future::{ready, BoxFuture},
    stream::{once, BoxStream},
    FutureExt as _, StreamExt as _,
};

/// Until it has its place it answers as the side of a component that does not run. Its index is
/// good from the exchange on.
pub(super) struct LaterSide {
    side: RwLock<Option<Arc<dyn GraphSide>>>,
    /// The Graph Time needs no place.
    now: Box<dyn Fn() -> GraphTime + Send + Sync>,
    index: LaterIndex,
}

fn has_no_place() -> Error {
    Error::permanent("the change that brings this component is not applied yet")
}

impl LaterSide {
    pub(super) fn new(
        now: Box<dyn Fn() -> GraphTime + Send + Sync>,
        index: LaterIndex,
    ) -> Arc<Self> {
        Arc::new(Self {
            side: RwLock::new(None),
            now,
            index,
        })
    }

    /// The index that the object was built with, for the exchange.
    pub(super) fn later_index(&self) -> LaterIndex {
        self.index.clone()
    }

    /// The object gets its place, or another one before it becomes the active object.
    pub(super) fn is(&self, side: Arc<dyn GraphSide>) {
        *self.side.write_recover() = Some(side);
    }

    fn side(&self) -> Option<Arc<dyn GraphSide>> {
        self.side.read_recover().clone()
    }
}

impl GraphSide for LaterSide {
    fn push(&self, writes: StepWrites) -> BoxFuture<'static, Result<(), PushError>> {
        match self.side() {
            Some(side) => side.push(writes),
            None => ready(Err(PushError::NotRunning)).boxed(),
        }
    }

    fn check(&self, port: &str, changes: Changes) -> Result<Changes, PushError> {
        let side = self.side().ok_or(PushError::NotRunning)?;
        side.check(port, changes)
    }

    fn has_notice_port(&self, port: &str) -> bool {
        self.side().is_some_and(|side| side.has_notice_port(port))
    }

    fn check_port(&self, port: &str) -> Result<(), PushError> {
        let side = self.side().ok_or(PushError::NotRunning)?;
        side.check_port(port)
    }

    fn would_lose_a_reader(&self, port: &str) -> bool {
        let side = self.side();
        side.is_some_and(|side| side.would_lose_a_reader(port))
    }

    fn readers(&self, port: &str) -> Vec<Reader> {
        self.side().map_or_else(Vec::new, |side| side.readers(port))
    }

    fn size(&self, port: &str) -> usize {
        self.side().map_or(0, |side| side.size(port))
    }

    fn resize(&self, port: &str, records: usize) -> BoxFuture<'static, Result<()>> {
        match self.side() {
            Some(side) => side.resize(port, records),
            None => ready(Err(has_no_place())).boxed(),
        }
    }

    fn graph_time(&self) -> GraphTime {
        self.side()
            .map_or_else(|| (self.now)(), |side| side.graph_time())
    }

    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        match self.side() {
            Some(side) => side.read(map, key),
            None => ready(Err(has_no_place())).boxed(),
        }
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        match self.side() {
            Some(side) => side.entries(map),
            None => once(ready(Err(has_no_place()))).boxed(),
        }
    }

    fn index(&self) -> Result<IndexHandle> {
        self.index.handle()
    }
}
