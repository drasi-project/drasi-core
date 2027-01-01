// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the data flow keeps of a sender that has left the graph (P5, K2, G5), in a memory graph
//! and in a logged one: `orders` leaves, which `big-orders` reads.

use std::{
    future::{Future, IntoFuture as _},
    sync::Arc,
    time::Duration,
};

use drasi_scripted_components::{Hook, ScriptedStateStore, Scripts};

use crate::{
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::{ComponentId, LifecycleState},
    management::Request,
    test_fixtures::scripted::{self, handle, wait_state},
    DrasiLib,
};

const ORDERS: &str = "version: 1\nsources: { orders: { kind: test.source/scripted } }\n";
const RETURNS: &str = "version: 1\nsources: { returns: { kind: test.source/scripted } }\n";
const LOGGED: &str = "stateStores: { disk: { kind: drasi.state-store/application } }
graph: { kind: logged, stateStore: disk, stepsBehind: 0 }\n";

/// `big-orders` with this input.
fn big_orders(input: &str) -> String {
    format!(
        "version: 1\ncontinuousModels:\n  big-orders: {{ kind: test.continuous-model/scripted, \
         bootstrap: none, inputs: [{input}] }}\n"
    )
}

async fn in_time<T>(work: impl Future<Output = T>) -> T {
    // The calls of a whole instance are large.
    let done = tokio::time::timeout(Duration::from_secs(20), Box::pin(work)).await;
    done.expect("it ends in its time")
}

struct Shop {
    scripts: Scripts,
    core: DrasiLib,
}

impl Shop {
    /// The user has stopped `big-orders`, which has run, so it takes no new place at `orders`.
    async fn with_a_stopped_reader(is_logged: bool) -> Self {
        let scripts = Scripts::new();
        let text = big_orders("orders").replace("version: 1\n", ORDERS);
        let mut builder = scripted::builder(&scripts);
        if is_logged {
            let disk = ScriptedStateStore::new(&Scripts::new().script("disk"));
            builder = builder
                .with_state_store("disk", Arc::new(disk))
                .with_definition_yaml(text + LOGGED);
            builder.runs_a_logged_graph = true;
        } else {
            builder = builder.with_definition_yaml(text);
        }
        let core = in_time(builder.build()).await.unwrap();
        in_time(core.start()).await.unwrap();
        wait_state(&core, "big-orders", LifecycleState::Running).await;
        in_time(core.stop_component("big-orders")).await.unwrap();
        Self { scripts, core }
    }

    async fn gets(&self, text: &str) {
        let definition = GraphDefinition::from_yaml(text).unwrap();
        self.rests_after(Request::merge(definition)).await;
    }

    async fn rests_after(&self, request: Request) {
        let change = in_time(self.core.apply(request).into_future()).await;
        in_time(self.core.settled(change.unwrap().revision))
            .await
            .unwrap();
        in_time(self.core.idle()).await.unwrap();
    }

    /// Returns the ID that `orders` had.
    async fn orders_leaves(&self) -> ComponentId {
        let id = handle(&self.core, "orders").id().clone();
        let without = Request::merge(GraphDefinition::default()).remove("orders");
        self.rests_after(without).await;
        wait_state(&self.core, "big-orders", LifecycleState::Blocked).await;
        id
    }

    fn is_in_the_flow(&self, id: &ComponentId) -> bool {
        let graph = self.core.graph_control().unwrap();
        graph.registry_snapshot().flow.flow_of(id).is_some()
    }

    fn builds(&self) -> usize {
        self.scripts.script("big-orders").count(Hook::Build)
    }

    async fn shuts_down(self) {
        in_time(self.core.shutdown()).await.result.unwrap();
    }
}

#[tokio::test]
async fn p5_k2_the_flow_has_a_sender_that_is_away_as_long_as_a_reader_waits_for_it() {
    for is_logged in [false, true] {
        let shop = Shop::with_a_stopped_reader(is_logged).await;
        let mut old = Vec::new();
        for _ in 1..=3 {
            let id = shop.orders_leaves().await;
            assert!(shop.is_in_the_flow(&id), "{is_logged}");
            shop.gets(ORDERS).await;
            assert_eq!(shop.builds(), 1, "{is_logged}");
            old.push(id);
        }
        // A later change asks again when the store had no room for it (L2).
        shop.gets(RETURNS).await;
        assert!(!old.iter().any(|id| shop.is_in_the_flow(id)), "{is_logged}");
        shop.shuts_down().await;
    }
}

/// `big-orders` names another sender, or leaves too.
#[tokio::test]
async fn p5_k2_g5_the_flow_has_nothing_of_a_sender_that_nobody_waits_for() {
    for is_logged in [false, true] {
        for leaves in [false, true] {
            let what = format!("{is_logged} {leaves}");
            let shop = Shop::with_a_stopped_reader(is_logged).await;
            shop.orders_leaves().await;
            shop.gets(ORDERS).await;
            let id = shop.orders_leaves().await;
            assert!(shop.is_in_the_flow(&id), "{what}");
            if leaves {
                let without = Request::merge(GraphDefinition::default()).remove("big-orders");
                shop.rests_after(without).await;
            } else {
                shop.gets(&big_orders("returns")).await;
                assert_eq!(shop.builds(), 2, "{what}");
            }
            // A later change asks again when the store had no room for it (L2).
            shop.gets(RETURNS).await;
            assert!(!shop.is_in_the_flow(&id), "{what}");
            shop.shuts_down().await;
        }
    }
}
