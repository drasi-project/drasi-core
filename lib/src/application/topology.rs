// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::contract::{prelude::*, ComponentObject, Item};

use super::{only_drasi_lib, Builds, NoSettings, Program};
use crate::graph::{topology_items, GraphInspection, GraphInspector};

const OUT: &str = "out";
/// The map of the state with what the source has sent: every item, by its id.
const ITEMS: &str = "items";

/// The source that sends the graph itself as graph data: `drasi.source/topology`.
///
/// Each record has what changed between two publications of the graph. The source goes
/// to the last one, so it can pass over what lies between; the history of the
/// inspector ([`GraphInspector::history`]) has each of them.
pub(super) struct Topology(GraphInspector);

#[component("drasi/topology")]
impl Source for Topology {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output(OUT);
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        only_drasi_lib()
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut publications = self.0.subscribe();
        let sent = out.state().map(ITEMS).entries::<Item>();
        let mut sent: BTreeMap<String, Item> = sent.try_collect().await?;
        loop {
            let now: Arc<GraphInspection> = publications.borrow_and_update().clone();
            let items = topology_items(&now);
            let changes = changes(&sent, &items);
            if !changes.is_empty() {
                let state = out.state_to_write();
                let mut stored = state.map(ITEMS);
                for change in &changes {
                    match change.item() {
                        Some(item) => stored.put(change.id(), item).await?,
                        None => stored.remove(change.id()).await?,
                    }
                }
                out.push(OUT, changes).and_state(state).await?;
                sent = items;
            }
            if publications.changed().await.is_err() {
                // The graph has ended.
                return Ok(());
            }
        }
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        let items = state.map(ITEMS).entries::<Item>();
        Ok(Present::from(
            items.map_ok(|(_, item)| Change::insert(item)),
        ))
    }
}

/// What changed. A relation comes after the nodes that it joins, and goes before them.
fn changes(before: &BTreeMap<String, Item>, now: &BTreeMap<String, Item>) -> Changes {
    let is_relation = |change: &Change| {
        let item = change.item().or(change.before());
        matches!(item, Some(Item::Relation(_)))
    };
    let mut changes: Changes = { now.iter() }
        .filter_map(|(id, item)| match before.get(id) {
            Some(before) if before == item => None,
            Some(before) => Some(Change::update(item.clone()).with_before(before.clone())),
            None => Some(Change::insert(item.clone())),
        })
        .collect();
    changes.sort_by_key(is_relation);
    let gone = before.iter().filter(|(id, _)| !now.contains_key(*id));
    let mut gone: Changes = gone
        .map(|(id, item)| Change::delete(id).with_before(item.clone()))
        .collect();
    gone.sort_by_key(|change| !is_relation(change));
    changes.extend(gone);
    changes
}

/// Builds the topology sources.
pub(super) struct Topologies(pub(super) Program);

impl Builds for Topologies {
    fn build(&self, _: &serde_json::Value, _: &Build, _: StateView) -> Result<ComponentObject> {
        let instance = self.0.instance()?;
        Ok(Topology(instance.inspector.clone()).into_object())
    }
}
