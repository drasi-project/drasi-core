// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! T1 of `lib/spec/rules/computation-graph.md` while DrasiLib confirms an update: the store has
//! recorded that the graph has carried it out, and the graph hears of it. A request that comes
//! then is answered for what it asks, also while the component works or a hook of it runs.
//! Through the public API of DrasiLib only.
//!
//! `orders` feeds `big-orders`, which gets a new setting, and `email` reads `big-orders`.

use std::{future::IntoFuture as _, sync::Arc, time::Duration};

use drasi_contracts::contract::Error;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt as _},
    graph::LifecycleState,
    management::{ApplyOutcome, Request},
    status::Started,
    DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};
use tokio::task::JoinHandle;

use super::new_data_path::ids;
use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{
        builder, called, entered, in_time, push, settle, state, yaml, ALL, DEFINITION,
    },
};

const ORDERS: &str = "version: 1\nsources: { orders: { kind: test.source/scripted } }\n";

/// Each task that can go on has gone on when this returns, because the clock is paused.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// `big-orders` with these settings.
fn big_orders(settings: &str) -> anyhow::Result<Request> {
    let entry = format!("bootstrap: none, inputs: [orders], config: {{ {settings} }}");
    Ok(Request::merge(yaml(&format!(
        "version: 1\ncontinuousModels:\n  big-orders: {{ kind: test.continuous-model/scripted, {entry} }}"
    ))?))
}

struct Shop {
    scripts: Scripts,
    store: KeptStore,
    core: Arc<DrasiLib>,
}

impl Shop {
    async fn opens() -> anyhow::Result<Self> {
        let (scripts, store) = (Scripts::new(), KeptStore::default());
        let core = builder(&scripts, DEFINITION).with_configuration_store(Arc::new(store.clone()));
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        Ok(Self {
            scripts,
            store,
            core: Arc::new(core),
        })
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    async fn asks(&self, request: impl Into<Request>) -> anyhow::Result<()> {
        in_time("the request", self.core.apply(request).into_future()).await?;
        Ok(())
    }

    /// A request that changes nothing.
    fn asks_for_nothing(&self) -> JoinHandle<drasi_lib::Result<ApplyOutcome>> {
        let core = self.core.clone();
        tokio::spawn(async move {
            let orders = GraphDefinition::from_yaml(ORDERS).expect("a definition");
            core.apply(Request::merge(orders)).await
        })
    }

    fn starts_big_orders(&self) -> JoinHandle<drasi_lib::Result<Started>> {
        let core = self.core.clone();
        tokio::spawn(async move { core.start_component("big-orders").await })
    }

    /// The graph hears that an update is recorded, and an operation has the object. A request is
    /// taken, and the user sees no error of this.
    async fn takes_a_request(&self, what: &str) -> anyhow::Result<()> {
        assert_eq!(self.core.status().await?.error, None, "{what}");
        let live = "version: 1\nsources: { orders: { kind: test.source/scripted, \
                    config: { liveSetting: 1 } } }";
        self.asks(Request::merge(yaml(live)?)).await?;
        assert_eq!(self.core.status().await?.error, None, "{what}");
        Ok(())
    }

    /// The store and the graph have nothing left to do, and an order goes through.
    async fn is_whole(&self, what: &str) -> anyhow::Result<()> {
        settle(&self.core).await?;
        for name in ALL {
            let now = state(&self.core, name).await?;
            assert_eq!(now, LifecycleState::Running, "{what}: {name}");
        }
        self.has_nothing_pending(what).await?;
        push(&self.script("orders"), 9).await?;
        in_time("the order", self.core.idle()).await?;
        let last = ids(&self.script("email")).pop();
        assert_eq!(last.as_deref(), Some("9"), "{what}");
        Ok(())
    }

    async fn has_nothing_pending(&self, what: &str) -> anyhow::Result<()> {
        let stored = self.store.stored().load()?.pending_updates;
        assert_eq!(stored, [], "{what}");
        let of_the_graph = self.core.configuration()?.pending_updates;
        assert_eq!(of_the_graph, [], "{what}");
        assert_eq!(self.core.status().await?.error, None, "{what}");
        Ok(())
    }

    async fn shuts_down(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }
}

/// What the next object of `big-orders` does when the graph hears that the update is recorded.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Next {
    Starts,
    HasALongStep,
}

/// The object that has the new setting of `big-orders` panics before the store has the end of
/// this update, and the user starts `big-orders`, so it gets another object. Then the store has
/// the update, and the graph hears of it while the other object does `next`. It goes on with the
/// gate.
async fn another_object(next: Next) -> anyhow::Result<(Shop, Gate)> {
    let shop = Shop::opens().await?;
    let (core, store) = (&shop.core, &shop.store);
    let (orders, model) = (shop.script("orders"), shop.script("big-orders"));

    let builds = model.hold(Hook::Initialize);
    shop.asks(big_orders("keptSetting: 1")?).await?;
    entered(&builds).await?;
    // The store is slow with a request that changes nothing, so the end of the update waits.
    let receipts = store.hold_receipts().await;
    let nothing = shop.asks_for_nothing();
    a_moment().await;
    model.panic_next(Hook::Step);
    builds.release();
    called(&model, Hook::Start, 2).await?;
    push(&orders, 1).await?;
    a_moment().await;
    assert_eq!(state(core, "big-orders").await?, LifecycleState::Failed);

    let builds = model.hold(Hook::Initialize);
    let goes_on = model.hold(match next {
        Next::Starts => Hook::Start,
        Next::HasALongStep => Hook::Step,
    });
    let starts = shop.starts_big_orders();
    a_moment().await;
    let completions = store.hold_completions().await;
    drop(receipts);
    in_time("the request", nothing).await??;
    entered(&builds).await?;
    a_moment().await;
    builds.release();
    if next == Next::HasALongStep {
        in_time("the start", starts).await??;
        push(&orders, 2).await?;
    }
    entered(&goes_on).await?;
    drop(completions);
    a_moment().await;
    Ok((shop, goes_on))
}

#[tokio::test(start_paused = true)]
async fn t1_a_request_is_taken_while_an_earlier_update_is_confirmed() -> anyhow::Result<()> {
    for next in [Next::Starts, Next::HasALongStep] {
        let what = format!("{next:?}");
        let (shop, goes_on) = another_object(next).await?;
        shop.takes_a_request(&what).await?;
        goes_on.release();
        shop.is_whole(&what).await?;
        assert_eq!(shop.script("big-orders").objects().len(), 3, "{what}");
        shop.shuts_down().await?;
    }
    Ok(())
}

/// What comes of the object that an operation had when the graph heard of the update.
#[derive(Clone, Copy, Debug)]
enum Then {
    Fails,
    IsReplaced,
    Leaves,
}

#[tokio::test(start_paused = true)]
async fn t1_an_update_is_confirmed_whatever_comes_of_the_object() -> anyhow::Result<()> {
    for then in [Then::Fails, Then::IsReplaced, Then::Leaves] {
        let what = format!("{then:?}");
        let (shop, goes_on) = another_object(Next::HasALongStep).await?;
        let model = shop.script("big-orders");
        match then {
            Then::Fails => {
                model.fail_next(Hook::Step, Error::permanent("a bad order"));
                push(&shop.script("orders"), 3).await?;
                goes_on.release();
                a_moment().await;
                settle(&shop.core).await?;
                let failed = state(&shop.core, "big-orders").await?;
                assert_eq!(failed, LifecycleState::Failed);
                shop.has_nothing_pending(&what).await?;
                in_time("the start", shop.core.start_component("big-orders")).await?;
            }
            Then::IsReplaced => {
                shop.asks(big_orders("keptSetting: 2")?).await?;
                goes_on.release();
            }
            Then::Leaves => {
                let without = Request::merge(GraphDefinition::default()).remove("big-orders");
                shop.asks(without).await?;
                goes_on.release();
                settle(&shop.core).await?;
                assert!(shop.core.component("big-orders").await.is_err());
                shop.has_nothing_pending(&what).await?;
                shop.asks(big_orders("keptSetting: 2")?).await?;
            }
        }
        shop.is_whole(&what).await?;
        shop.shuts_down().await?;
    }
    Ok(())
}

/// The object that has the new setting of `big-orders` panics, and `email` starts with a setting
/// that it got by the same change. So the graph is asked what is complete only when the next
/// object of `big-orders` runs, which the user has started.
#[tokio::test(start_paused = true)]
async fn g6_an_update_gives_a_component_one_object() -> anyhow::Result<()> {
    for setting in ["keptSetting: 1", "setting: 1"] {
        let shop = Shop::opens().await?;
        let (core, store) = (&shop.core, &shop.store);
        let (model, email) = (shop.script("big-orders"), shop.script("email"));
        let both = DEFINITION
            .replace("[orders]", &format!("[orders], config: {{ {setting} }}"))
            .replace("[big-orders]", "[big-orders], config: { setting: 1 }");
        let (builds, emails) = (model.hold(Hook::Initialize), email.hold(Hook::Start));
        shop.asks(yaml(&both)?).await?;
        entered(&builds).await?;
        let receipts = store.hold_receipts().await;
        let nothing = shop.asks_for_nothing();
        a_moment().await;
        model.panic_next(Hook::Step);
        builds.release();
        called(&model, Hook::Start, 2).await?;
        entered(&emails).await?;
        push(&shop.script("orders"), 1).await?;
        a_moment().await;
        assert_eq!(state(core, "big-orders").await?, LifecycleState::Failed);

        let starts = shop.starts_big_orders();
        a_moment().await;
        drop(receipts);
        in_time("the request", nothing).await??;
        called(&model, Hook::Start, 3).await?;
        emails.release();
        in_time("the start", starts).await??;
        shop.is_whole(setting).await?;
        assert_eq!(model.objects().len(), 3, "{setting}: {:?}", model.hooks());
        shop.shuts_down().await?;
    }
    Ok(())
}
