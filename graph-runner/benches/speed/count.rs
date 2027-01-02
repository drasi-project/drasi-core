// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a run costs beside its time: allocations, and looks at the clock of the graph.
//! The runner reads the clock once for each take of its lock, and once for each step.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use drasi_contracts::contract::GraphTime;
use drasi_graph_runner::{
    Begins, ComponentWatcher, Ended, Follower, GraphClock, Moment, Trace, Watched, Watcher,
};

static COUNTS: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(0);
static LOCKS: AtomicBool = AtomicBool::new(false);
static WATCHES: AtomicBool = AtomicBool::new(false);
static FOLLOWS: AtomicBool = AtomicBool::new(false);

pub struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn count(size: usize) {
    if COUNTS.load(Relaxed) {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
    }
}

// SAFETY: each call goes on to the allocator of the system as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: `at` came from `alloc` above, which is the one of the system.
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        // SAFETY: `at` came from `alloc` above, which is the one of the system.
        unsafe { System.realloc(at, layout, size) }
    }
}

pub fn counts_locks(counts: bool) {
    LOCKS.store(counts, Relaxed);
}

/// A clock that counts its readings, or none, so that the runner takes its own.
pub fn graph_clock() -> Option<GraphClock> {
    LOCKS.load(Relaxed).then(|| Arc::new(clock) as GraphClock)
}

fn clock() -> GraphTime {
    if COUNTS.load(Relaxed) {
        CLOCK.fetch_add(1, Relaxed);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    GraphTime::default() + now.unwrap_or_default()
}

/// A watcher that only counts, as one does that feeds metrics: the least that one costs.
struct Counts;

/// What happened to one component: a number for each port and each kind of change.
struct CountsOfIt {
    ins: Vec<In>,
    outs: Vec<Out>,
    steps: AtomicU64,
    nanoseconds: AtomicU64,
}

#[derive(Default)]
struct In {
    records: AtomicU64,
    changes: AtomicU64,
}

#[derive(Default)]
struct Out {
    records: AtomicU64,
    inserts: AtomicU64,
    updates: AtomicU64,
    deletes: AtomicU64,
}

impl Watcher for Counts {
    fn watches(&self, component: &Watched<'_>) -> Option<Arc<dyn ComponentWatcher>> {
        let (ins, outs) = (component.in_ports.iter(), component.out_ports.iter());
        Some(Arc::new(CountsOfIt {
            ins: ins.map(|_| In::default()).collect(),
            outs: outs.map(|_| Out::default()).collect(),
            steps: AtomicU64::new(0),
            nanoseconds: AtomicU64::new(0),
        }))
    }
}

impl ComponentWatcher for CountsOfIt {
    /// A record from `orders` to `email` is five adds and one time.
    fn sees(&self, moment: Moment<'_>) {
        match moment {
            Moment::Sent { port, changes } => {
                let out = &self.outs[port];
                out.records.fetch_add(1, Relaxed);
                for (kind, count) in [
                    (&out.inserts, changes.inserts),
                    (&out.updates, changes.updates),
                    (&out.deletes, changes.deletes),
                ] {
                    if count > 0 {
                        kind.fetch_add(count, Relaxed);
                    }
                }
            }
            Moment::Processed {
                port,
                notice: false,
                changes,
                ..
            } => {
                let of = &self.ins[port];
                of.records.fetch_add(1, Relaxed);
                of.changes.fetch_add(changes, Relaxed);
            }
            Moment::StepEnded { took, .. } => {
                self.steps.fetch_add(1, Relaxed);
                self.nanoseconds.fetch_add(took.as_nanos() as u64, Relaxed);
            }
            _ => {}
        }
    }

    fn wants_takes(&self) -> bool {
        false
    }

    fn wants_beginnings(&self) -> bool {
        false
    }

    fn wants_to_follow(&self) -> bool {
        FOLLOWS.load(Relaxed)
    }

    fn follows(&self, _: Begins<'_>) -> Option<Box<dyn Follower>> {
        Some(Box::new(SamplesNothing))
    }
}

/// Follows a push that is not sampled.
struct SamplesNothing;

impl Follower for SamplesNothing {
    fn trace(&self) -> Trace {
        Trace::NotSampled
    }

    fn ends(self: Box<Self>, _: Ended) {}
}

/// Each graph has a watcher, which also follows the work when `follows` says so.
pub fn watches(watches: bool, follows: bool) {
    WATCHES.store(watches || follows, Relaxed);
    FOLLOWS.store(follows, Relaxed);
}

/// The watcher of a graph, or none.
pub fn watcher() -> Option<Arc<dyn Watcher>> {
    let watches = WATCHES.load(Relaxed);
    watches.then(|| Arc::new(Counts) as Arc<dyn Watcher>)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counted {
    pub allocations: u64,
    pub bytes: u64,
    pub clock: u64,
}

pub fn begin() {
    for counter in [&ALLOCATIONS, &BYTES, &CLOCK] {
        counter.store(0, Relaxed);
    }
    COUNTS.store(true, Relaxed);
}

pub fn end() -> Counted {
    COUNTS.store(false, Relaxed);
    Counted {
        allocations: ALLOCATIONS.load(Relaxed),
        bytes: BYTES.load(Relaxed),
        clock: CLOCK.load(Relaxed),
    }
}
