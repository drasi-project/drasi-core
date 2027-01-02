// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a change stops components when the request does not say: each of them finishes its work
//! first. A component that is removed finishes the records that wait for it. Its readers run on
//! meanwhile, and then they finish what they got (P5, P6, G4 and G5 of
//! `lib/spec/rules/computation-graph.md`, rules 34 and 62 of
//! `lib/spec/rules/drasilib-as-a-unit.md`).
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`. The clock is
//! paused in every test, so it goes on only when no task can.

use std::{
    future::IntoFuture as _,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::{prelude::*, Data, StopMode};
use drasi_lib::{
    definition::ResourceRole,
    graph::{
        LifecycleState, ResourceCleanup, ResourceEntry, ResourceHandle, ResourceSpecification,
    },
    management::{ApplyOutcome, ChangeRequest, ManagementResourceResolver, Request},
    status::{ChangeEnd, Fix, Problem},
    DrasiError,
};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};

use super::{stores, unit_change::HOUR};
use crate::support::{
    component_id,
    flowing::{self, orders, passed_on, sent, Flowing, FIRST, TIME},
    query::Plugins,
    scripted_instance::{
        builder, disposed_with, entered, hooks, in_time, push, settle, state, stopped_with, yaml,
        DEFINITION, STARTED,
    },
};

/// `big-orders` works on order 3, and 4 and 5 wait for it. `email` works on what came of order
/// 1, and what came of 2 waits. Each step ends when its gate is released.
pub(super) async fn both_work(graph: &Flowing) -> anyhow::Result<[Gate; 2]> {
    let on_one = graph.script("email").hold_step();
    graph.come_to(&["big-orders"], "orders", 1..=2).await?;
    entered(&on_one).await?;
    let on_three = graph.script("big-orders").hold_step();
    graph.come_to(&[], "orders", 3..=5).await?;
    entered(&on_three).await?;
    Ok([on_three, on_one])
}

/// Each task has done what it can when this returns, because the clock goes on only then.
pub(super) async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The request is accepted, and the graph has done what it can do before a gate is released.
pub(super) async fn accepted(change: ChangeRequest<'_, ApplyOutcome>) -> anyhow::Result<u64> {
    let accepted = in_time("the request", change.into_future()).await?;
    a_moment().await;
    Ok(accepted.revision)
}

/// The change stops the component, which still works: its gate is not released yet.
async fn finishes(graph: &Flowing, name: &str) -> anyhow::Result<()> {
    graph.got_no_hook(&[name]);
    let now = state(&graph.core, name).await?;
    assert_ne!(now, LifecycleState::Running, "{name}");
    Ok(())
}

/// The change is applied, and nobody has anything to process.
pub(super) async fn is_applied(graph: &Flowing, revision: u64) -> anyhow::Result<()> {
    let ended = in_time("the change", graph.core.settled(revision)).await?;
    assert_eq!(ended.ended, ChangeEnd::Applied);
    graph.at_rest().await
}

/// The component was told this at each `stop`, and has left with its data.
pub(super) async fn has_left(graph: &Flowing, name: &str, told: &[StopMode]) {
    let script = graph.script(name);
    assert_eq!(stopped_with(&script), told, "{name}");
    assert_eq!(disposed_with(&script), [Data::Erase], "{name}");
    let now = graph.core.component(name).await;
    let has_left = matches!(now, Err(DrasiError::NotFound { .. }));
    assert!(has_left, "{name}: {now:?}");
}

/// The reader had one `stop`, after its work, and waits for these components.
async fn waits_for(graph: &Flowing, name: &str, absent: &[&str]) -> anyhow::Result<()> {
    waits_after(graph, name, StopMode::Drain, absent).await
}

/// The reader had one `stop`, which was told this, and waits for these components.
pub(super) async fn waits_after(
    graph: &Flowing,
    name: &str,
    told: StopMode,
    absent: &[&str],
) -> anyhow::Result<()> {
    let script = graph.script(name);
    assert_eq!(stopped_with(&script), [told], "{name}");
    assert_eq!(script.count(Hook::Dispose), 0, "{name}");
    let now = state(&graph.core, name).await?;
    assert_eq!(now, LifecycleState::Blocked, "{name}");
    let causes = graph.core.needs_fixing().await?;
    let mut each = causes.iter();
    let is_absent = each.all(|it| it.problem == Problem::NotInGraph && it.holds_back == [name]);
    assert!(is_absent, "{causes:?}");
    let names: Vec<_> = causes.iter().map(|it| it.component.as_str()).collect();
    assert_eq!(names, absent);
    Ok(())
}

/// Either of the two ends its step first.
#[tokio::test(start_paused = true)]
async fn p5_g5_a_removed_component_finishes_first() -> anyhow::Result<()> {
    for email_is_first in [false, true] {
        let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
        let [model, email] = both_work(&graph).await?;
        let revision = accepted(graph.core.remove_component("big-orders")).await?;
        finishes(&graph, "big-orders").await?;
        if email_is_first {
            email.release();
            a_moment().await;
            // It runs on, for what `big-orders` still sends.
            assert_eq!(graph.got("email", "in"), sent(FIRST, 1, orders(1..=2)));
            graph.all_run(&["email"]).await?;
        }
        model.release();
        a_moment().await;
        email.release();
        is_applied(&graph, revision).await?;
        assert_eq!(graph.got("big-orders", "in"), sent(FIRST, 1, orders(1..=5)));
        assert_eq!(graph.got("email", "in"), sent(FIRST, 1, orders(1..=5)));
        has_left(&graph, "big-orders", &[StopMode::Drain]).await;
        waits_for(&graph, "email", &["big-orders"]).await?;
        graph.shut_down().await?;
    }
    Ok(())
}

/// The change also adds `audit`, and is open until that has started. The removal comes after its
/// end (rule 34), so both work on what comes meanwhile.
#[tokio::test(start_paused = true)]
async fn u5_p5_a_removed_component_finishes_first_in_a_whole_change() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let start = graph.script("audit").hold(Hook::Start);
    let audit = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let mut after = yaml(&format!("{DEFINITION}{audit}"))?;
    after.continuous_models.clear();
    let revision = accepted(graph.core.apply(after).all_or_nothing(HOUR)).await?;
    entered(&start).await?;
    let [model, email] = both_work(&graph).await?;
    a_moment().await;
    let is_open = || anyhow::Ok(graph.core.configuration()?.open_change().is_some());
    assert!(is_open()?);
    graph.got_no_hook(&["big-orders", "email"]);

    start.release();
    a_moment().await;
    assert!(!is_open()?);
    finishes(&graph, "big-orders").await?;
    graph.all_run(&["email"]).await?;
    model.release();
    email.release();
    is_applied(&graph, revision).await?;
    assert_eq!(graph.got("email", "in"), sent(FIRST, 1, orders(1..=5)));
    has_left(&graph, "big-orders", &[StopMode::Drain]).await;
    graph.all_run(&["orders", "audit"]).await?;
    waits_for(&graph, "email", &["big-orders"]).await?;
    graph.shut_down().await
}

/// What is removed finishes from the senders to the readers, and nothing that was sent is lost.
#[tokio::test(start_paused = true)]
async fn uf6_p5_g5_a_sender_and_its_reader_leave_in_one_change() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let [model, email] = both_work(&graph).await?;
    let both = Request::removal("orders").remove("big-orders");
    let revision = accepted(graph.core.apply(both)).await?;
    finishes(&graph, "big-orders").await?;
    graph.all_run(&["email"]).await?;
    model.release();
    email.release();
    is_applied(&graph, revision).await?;
    for name in ["big-orders", "email"] {
        let got = graph.got(name, "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=5)), "{name}");
    }
    for name in ["orders", "big-orders"] {
        has_left(&graph, name, &[StopMode::Drain]).await;
    }
    waits_for(&graph, "email", &["big-orders"]).await?;
    graph.shut_down().await
}

/// `joined` reads `orders`, and also what `big-orders` makes of them.
const SHORT_CUT: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  joined:
    { kind: test.reaction/scripted, config: { inputs: [all, big] }, bootstrap: none,
      inputs: [{ from: orders, toPort: all }, { from: big-orders, toPort: big }] }
";

/// A change removes both senders of `reader`. `busy` works on order 1 with two behind it, and the
/// other one has nothing to do any more. The reader is not stopped before both have finished.
async fn both_senders_leave(
    definition: &str,
    [busy, other]: [&str; 2],
    reader: &str,
) -> anyhow::Result<Flowing> {
    let graph = Flowing::open(Scripts::new(), definition).await?;
    let step = graph.script(busy).hold_step();
    graph.come_to(&[reader], "orders", 1..=3).await?;
    entered(&step).await?;
    let both = Request::removal(busy).remove(other);
    let revision = accepted(graph.core.apply(both)).await?;
    finishes(&graph, busy).await?;
    graph.all_run(&[reader]).await?;
    step.release();
    is_applied(&graph, revision).await?;
    assert_eq!(graph.got(busy, "in"), sent(FIRST, 1, orders(1..=3)));
    let mut both = [busy, other];
    both.sort_unstable();
    for name in both {
        has_left(&graph, name, &[StopMode::Drain]).await;
    }
    waits_for(&graph, reader, &both).await?;
    Ok(graph)
}

/// The busy one and the other one.
const EACH_IS_BUSY: [[&str; 2]; 2] = [["big-orders", "rush-orders"], ["rush-orders", "big-orders"]];

/// The shop with an ID for each of the two models. The graph ends the two in the order of their
/// IDs, so the busy one is the last in one of [`EACH_IS_BUSY`], and in each run in the same one.
fn shop() -> String {
    let mut shop = flowing::DEFINITION.to_owned();
    for (number, name) in (1..).zip(["big-orders", "rush-orders"]) {
        let with_its_id = format!("{name}: {{ id: {}, kind", component_id(number));
        shop = shop.replacen(&format!("{name}: {{ kind"), &with_its_id, 1);
    }
    shop + "instance: { allowExternalComponentIds: true }\n"
}

/// The reader has processed what the sender that ended first had sent.
#[tokio::test(start_paused = true)]
async fn p5_g5_a_reader_of_two_removed_senders_has_one_stop_after_both() -> anyhow::Result<()> {
    let (shop, [big, rush]) = (shop(), EACH_IS_BUSY);
    for (definition, senders, reader, port) in [
        (&shop[..], big, "all-orders", "rush"),
        (&shop, rush, "all-orders", "big"),
        (SHORT_CUT, ["big-orders", "orders"], "joined", "all"),
    ] {
        let graph = both_senders_leave(definition, senders, reader).await?;
        let got = graph.got(reader, port);
        assert_eq!(got, sent(FIRST, 1, orders(1..=3)), "{senders:?}");
        graph.shut_down().await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn p5_g5_a_reader_of_two_removed_senders_gets_the_output_of_both() -> anyhow::Result<()> {
    for senders in EACH_IS_BUSY {
        let shop = both_senders_leave(&shop(), senders, "all-orders").await?;
        for port in ["big", "rush"] {
            let got = shop.got("all-orders", port);
            assert_eq!(got, sent(FIRST, 1, orders(1..=3)), "{port}: {senders:?}");
        }
        let passed_on = passed_on(&shop.script("all-orders"), &[]);
        assert_eq!(shop.got("email", "in"), passed_on);
        shop.got_no_hook(&["orders", "email", "audit"]);
        shop.shut_down().await?;
    }
    Ok(())
}

/// The `stop` of `big-orders` had failed for good before the change, and it stays in the graph
/// until a person asks again (P8).
#[tokio::test(start_paused = true)]
async fn p5_g5_a_removed_sender_whose_stop_had_failed_before_holds_no_reader_back(
) -> anyhow::Result<()> {
    let shop = Flowing::open(Scripts::new(), &shop()).await?;
    let in_use = Error::permanent("it is in use");
    shop.script("big-orders").fail_next(Hook::Stop, in_use);
    let stopped = in_time("the stop", shop.core.stop_component("big-orders")).await;
    assert!(stopped.is_err());
    // `all-orders` waits for `big-orders`, with what came of each order on the other way (S1).
    shop.come_to(&["rush-orders"], "orders", 1..=2).await?;
    a_moment().await;
    assert_eq!(shop.got("all-orders", "rush"), []);

    let both = Request::removal("big-orders").remove("rush-orders");
    let revision = accepted(shop.core.apply(both)).await?;
    is_applied(&shop, revision).await?;
    let got = shop.got("all-orders", "rush");
    assert_eq!(got, sent(FIRST, 1, orders(1..=2)));
    has_left(&shop, "rush-orders", &[StopMode::Drain]).await;
    shop.shut_down().await
}

/// The same for the short cut: `orders` has ended, and `big-orders` still sends.
#[tokio::test(start_paused = true)]
async fn p5_g5_a_reader_of_a_removed_sender_and_of_its_reader_runs_on() -> anyhow::Result<()> {
    let graph = both_senders_leave(SHORT_CUT, ["big-orders", "orders"], "joined").await?;
    for port in ["all", "big"] {
        let got = graph.got("joined", port);
        assert_eq!(got, sent(FIRST, 1, orders(1..=3)), "{port}");
    }
    graph.shut_down().await
}

/// `big-orders` stays in the graph until a person asks again (P8), and takes nothing more.
#[tokio::test(start_paused = true)]
async fn p5_p8_a_removed_component_whose_stop_fails_for_good_has_finished() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let [model, email] = both_work(&graph).await?;
    let in_use = Error::permanent("it is in use");
    graph.script("big-orders").fail_next(Hook::Stop, in_use);
    let revision = accepted(graph.core.remove_component("big-orders")).await?;
    finishes(&graph, "big-orders").await?;
    model.release();
    email.release();
    is_applied(&graph, revision).await?;
    // It is in the graph still.
    push(&graph.script("orders"), 6).await?;
    graph.at_rest().await?;
    for name in ["big-orders", "email"] {
        let got = graph.got(name, "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=5)), "{name}");
        let told = stopped_with(&graph.script(name));
        assert_eq!(told, [StopMode::Drain], "{name}");
    }
    let now = state(&graph.core, "email").await?;
    assert_eq!(now, LifecycleState::Blocked);
    let causes = graph.core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [it] if it.component == "big-orders"
            && matches!(it.problem, Problem::CleanUpFailed { .. })
            && it.fix == Fix::Retry
            && it.holds_back.iter().any(|held| held == "email")),
        "{causes:?}"
    );

    in_time("the retry", graph.core.retry_component("big-orders")).await?;
    graph.at_rest().await?;
    has_left(&graph, "big-orders", &[StopMode::Drain; 2]).await;
    waits_for(&graph, "email", &["big-orders"]).await?;
    graph.shut_down().await
}

/// The step of `big-orders` never ends, so the limit cuts it. After that `email` has as long for
/// its own work.
#[tokio::test(start_paused = true)]
async fn p5_g4_a_drain_of_a_removal_that_reaches_its_limit_ends() -> anyhow::Result<()> {
    let limit = Duration::from_millis(500);
    let with_a_limit = format!("{DEFINITION}instance: {{ cleanupTimeoutMs: 500 }}\n");
    let graph = Flowing::open(Scripts::new(), &with_a_limit).await?;
    let [_never_ends, email] = both_work(&graph).await?;
    let began = tokio::time::Instant::now();
    let revision = accepted(graph.core.remove_component("big-orders")).await?;
    finishes(&graph, "big-orders").await?;
    in_time("the limit", async {
        while state(&graph.core, "email").await? == LifecycleState::Running {
            a_moment().await;
        }
        anyhow::Ok(())
    })
    .await?;
    let cut_after = began.elapsed();
    assert!(cut_after >= limit, "it was cut after {cut_after:?}");
    email.release();
    is_applied(&graph, revision).await?;
    let ended_after = began.elapsed();
    assert!(ended_after < 2 * limit, "it ended after {ended_after:?}");
    assert_eq!(graph.got("email", "in"), sent(FIRST, 1, orders(1..=2)));
    has_left(&graph, "big-orders", &[StopMode::Abort]).await;
    waits_for(&graph, "email", &["big-orders"]).await?;
    graph.shut_down().await
}

/// The identity provider of `big-orders`. It keeps the hooks that `big-orders` had got when it
/// was closed.
pub(super) struct Corp {
    pub(super) user: Script,
    pub(super) closed_after: Mutex<Vec<Hook>>,
}

#[async_trait]
impl ResourceCleanup for Corp {
    async fn shutdown(&self) -> anyhow::Result<()> {
        *self.closed_after.lock().expect("the hooks") = hooks(&self.user);
        Ok(())
    }
}

pub(super) struct Host(pub(super) Arc<Corp>);

#[async_trait]
impl ManagementResourceResolver for Host {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let handle = ResourceHandle::new(specification.purpose, self.0.clone());
        Ok(handle.with_cleanup(self.0.clone()))
    }
}

/// `email` is not stopped: its sender stays in the graph, and waits for the provider.
#[tokio::test(start_paused = true)]
async fn p6_g4_a_user_of_a_resource_that_leaves_finishes_first() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let corp = Arc::new(Corp {
        user: scripts.script("big-orders"),
        closed_after: Mutex::default(),
    });
    let kind = "test.identity-provider/corp";
    let kinds = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
    let host = Plugins::new(Arc::new(Host(corp.clone()))).providers(kinds);
    let uses = "big-orders: { identity: corp, config: { needs: [identity] }, kind";
    let without = DEFINITION.replacen("big-orders: { kind", uses, 1);
    let with = format!("{without}identityProviders: {{ corp: {{ kind: {kind} }} }}\n");
    let core = builder(&scripts, &with)
        .with_plugins(&host)
        .with_graph_clock(Arc::new(|| GraphTime::from_millis(TIME)));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let graph = Flowing { scripts, core };

    let [model, email] = both_work(&graph).await?;
    let revision = accepted(graph.core.apply(yaml(&without)?)).await?;
    finishes(&graph, "big-orders").await?;
    model.release();
    email.release();
    is_applied(&graph, revision).await?;
    for name in ["big-orders", "email"] {
        let got = graph.got(name, "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=5)), "{name}");
    }
    let model = graph.script("big-orders");
    assert_eq!(stopped_with(&model), [StopMode::Drain]);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    let closed_after = corp.closed_after.lock().expect("the hooks").clone();
    let its_end = [&STARTED[..], &[Hook::Stop, Hook::Dispose]].concat();
    assert_eq!(closed_after, its_end);
    let now = state(&graph.core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Pending);
    graph.all_run(&["orders", "email"]).await?;
    graph.got_no_hook(&["orders", "email"]);
    graph.shut_down().await
}
