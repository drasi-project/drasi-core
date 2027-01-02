// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The smallest controller that a case needs: it builds a component, starts it, and
//! never stops it.

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use drasi_contracts::contract::{
    graph_side, Component, ComponentId, ComponentObject, ComponentType, InstanceId,
};
use drasi_graph_runner::{ComponentPlan, Event, Input, Options, Runner, Start, StartedBy};
use serde_json::{json, Value};
use tokio::{runtime::Handle, sync::mpsc::UnboundedReceiver};

use crate::{
    count,
    parts::{Case, Email, Orders, Pass},
};

pub fn id(name: &str) -> ComponentId {
    ComponentId::predictable([("name", name)])
}

pub struct Graph {
    pub case: Arc<Case>,
    pub runner: Runner,
    pub instance: InstanceId,
    events: UnboundedReceiver<Event>,
}

impl Graph {
    pub fn new() -> Self {
        let options = Options {
            clock: count::graph_clock(),
            watcher: count::watcher(),
            ..Options::default()
        };
        let (runner, events) = Runner::new(Handle::current(), options).expect("a runner");
        Self {
            case: Case::new(),
            runner,
            instance: InstanceId::new("bench"),
            events,
        }
    }

    // ---- The three calls that make a component work

    pub fn add<C: Component>(
        &self,
        name: &str,
        settings: &Value,
        change: impl FnOnce(&mut ComponentPlan),
    ) {
        let ports = kind::<C>().ports(settings).expect("the ports");
        let mut plan = ComponentPlan::new(id(name), name, kind::<C>().kind().role(), ports);
        plan.start = Start::Empty;
        change(&mut plan);
        self.runner.add(plan).expect("a new component");
    }

    pub fn connect(&self, reader: &str, in_port: &str, sender: &str) {
        let input = Input {
            reader: id(reader),
            in_port: in_port.to_owned(),
            sender: id(sender),
            out_port: "out".to_owned(),
        };
        self.runner.connect(&input).expect("a connection");
    }

    pub fn object<C: Component>(&self, name: &str, settings: &Value) -> ComponentObject {
        let side = self.runner.graph_side(&id(name)).expect("a side");
        let build = graph_side::build(id(name), self.instance.clone(), name, None, side);
        kind::<C>().build(settings, &build).expect("an object")
    }

    pub async fn starts<C: Component>(&self, name: &str, settings: &Value) {
        let object = self.object::<C>(name, settings);
        let built = self.runner.built(&id(name), object, false, None);
        let mut built = built.map_err(|refused| refused.error).expect("built");
        built.hooks().start().await.expect("`start`");
        let runs = self.runner.runs(built, StartedBy::Person);
        runs.map_err(|refused| refused.error).expect("it runs");
    }

    // ---- The components of the cases, all Running

    pub async fn source(&self, name: &str, settings: Value) {
        self.add::<Orders>(name, &settings, |_| {});
        self.starts::<Orders>(name, &settings).await;
    }

    pub async fn model(&self, name: &str, sender: &str, writes: bool) {
        let settings = json!({"inputs": [sender], "writes": writes});
        self.add::<Pass>(name, &settings, |_| {});
        self.connect(name, sender, sender);
        self.starts::<Pass>(name, &settings).await;
    }

    pub async fn reaction(&self, name: &str, senders: &[String], window: Duration) {
        self.reaction_with(name, json!({"inputs": senders}), senders, |plan| {
            plan.reorder_window = window;
        })
        .await;
    }

    pub async fn reaction_with(
        &self,
        name: &str,
        settings: Value,
        senders: &[String],
        change: impl FnOnce(&mut ComponentPlan),
    ) {
        self.add::<Email>(name, &settings, change);
        for sender in senders {
            self.connect(name, sender, sender);
        }
        self.starts::<Email>(name, &settings).await;
    }

    /// Nothing has failed. A record that a full buffer dropped is a failure too.
    pub fn is_well(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            if let Event::Failed {
                component, failure, ..
            } = event
            {
                panic!("{component} failed: {failure:?}");
            }
        }
    }
}

pub fn kind<C: Component>() -> ComponentType {
    ComponentType::of::<C>().expect("a kind")
}

pub fn buffer(records: usize) -> NonZeroUsize {
    NonZeroUsize::new(records).expect("a size")
}
