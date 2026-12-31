// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::contract::{Error, GraphTime, Result};
use drasi_lib::GraphClock;

/// The Graph Time at which each test graph begins: 2020-01-01T00:00:00Z.
pub const BEGINNING: GraphTime = GraphTime::from_millis(1_577_836_800_000);

/// The clock of a test graph, which only the test moves.
#[derive(Clone)]
pub(crate) struct TestClock(Arc<AtomicU64>);

impl TestClock {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicU64::new(BEGINNING.as_millis())))
    }

    pub(crate) fn for_the_graph(&self) -> GraphClock {
        let time = self.0.clone();
        Arc::new(move || GraphTime::from_millis(time.load(SeqCst)))
    }

    /// The Graph Time never goes back (C8).
    pub(crate) fn set(&self, time: GraphTime) -> Result<()> {
        let was = GraphTime::from_millis(self.0.fetch_max(time.as_millis(), SeqCst));
        if was > time {
            return Err(Error::permanent(format!(
                "the Graph Time is {was} and never goes back: it cannot be {time}"
            )));
        }
        Ok(())
    }

    pub(crate) fn advance(&self, by: Duration) {
        let now = GraphTime::from_millis(self.0.load(SeqCst));
        self.0.fetch_max((now + by).as_millis(), SeqCst);
    }
}
