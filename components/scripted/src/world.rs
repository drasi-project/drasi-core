// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the scripts of one instance hold.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};

use drasi_contracts::contract::{Changes, Loss, OutPort, Outputs, Record, Result};

use crate::{state_store::Disk, Call, Hook, Keep, Outcome};

pub(crate) type Test = Arc<dyn Fn(&Record) -> bool + Send + Sync>;
pub(crate) type Make = Arc<dyn Fn(&Record) -> Changes + Send + Sync>;

#[derive(Default)]
pub(crate) struct World {
    pub calls: Vec<Call>,
    pub objects: u64,
    pub components: BTreeMap<String, Lines>,
}

impl World {
    pub fn lines(&mut self, component: &str) -> &mut Lines {
        self.components.entry(component.to_owned()).or_default()
    }
}

/// The script of one component, and what it needs to follow it.
#[derive(Default)]
pub(crate) struct Lines {
    /// How many times each hook was called.
    pub made: BTreeMap<Hook, u64>,
    /// The number of the call of `run` that has not ended.
    pub running: Option<u64>,
    /// `run` was called since the last start or resume, and no stop or pause since.
    pub run_begun: bool,
    /// The outcome of a call, by the hook and the number of the call.
    pub outcomes: BTreeMap<(Hook, u64), Outcome>,
    pub records_per_second: Option<f64>,
    pub push_when: Option<Test>,
    pub sends: BTreeMap<String, Make>,
    pub keep: Keep,
    pub loses: Option<Result<Loss>>,
    pub most: Option<usize>,
    /// What the next step asks: a port, a key, and how long after the Graph Time
    /// of the step. No time withdraws the notice.
    pub notices: VecDeque<(String, String, Option<std::time::Duration>)>,
    pub run_pushes: VecDeque<(String, Changes)>,
    pub present: Option<(Option<u64>, Changes)>,
    /// The data for a port, or for every port without data of its own.
    pub provided: BTreeMap<Option<String>, Changes>,
    pub handles: Weak<Handles>,
    /// What a state store has, from the first use of it.
    pub disk: Option<Arc<Disk>>,
}

impl Lines {
    /// The number of the call that the next line of a script is for. A `run`
    /// that has not ended can still be scripted.
    pub fn next_call(&self, hook: Hook) -> u64 {
        match self.running {
            Some(number) if hook == Hook::Run => number,
            _ => self.made.get(&hook).copied().unwrap_or_default() + 1,
        }
    }
}

/// What the object that worked last got from the graph. The object owns it, so a script
/// does not hold a graph that has ended.
#[derive(Default)]
pub(crate) struct Handles {
    pub outputs: Mutex<Option<Outputs>>,
    pub ports: Mutex<BTreeMap<String, Arc<OutPort>>>,
}
