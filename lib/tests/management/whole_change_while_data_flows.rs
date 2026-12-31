// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change of a host while data flows (UF1 to UF5 of
//! `lib/spec/rules/computation-graph.md`, rules 33, 34 and 52 to 61 of
//! `lib/spec/rules/drasilib-as-a-unit.md`; `lib/spec/unit_flow.qnt`,
//! `lib/spec/unit_change.qnt`), through the public API of DrasiLib only. The best-effort
//! changes are in `change_while_data_flows.rs`.
//!
//! There are two graphs of six components: the shop of [`crate::support::flowing`], and
//! [`CONTAINERS`]. A gate holds the change in one phase while items come:
//!
//! - it is prepared: `initialize` of a new object waits;
//! - it is in the switch: `stop` of the old object waits;
//! - it is applied and still open: `start` of another component of the change waits, one that
//!   nothing under test reads.
//!
//! While a change is open the graph is not idle, so an item that comes then is awaited at the
//! readers that no gate holds.

use std::{future::IntoFuture as _, time::Duration};

use drasi_contracts::contract::{prelude::*, Data, StopMode};
use drasi_lib::{
    graph::LifecycleState,
    status::{ChangeEnd, ChangeStatus, LogSelector, PutBackReason},
    DrasiError,
};
use drasi_scripted_components::{Hook, Scripts};
use futures::FutureExt as _;

use super::unit_change::{put_back, settled, withdraw, HOUR};
use crate::support::{
    flowing::{
        counting, counts, orders, passed_on, sent, steps_of, Expected, Flowing, Got, DEFINITION,
        FIRST, SECOND, SMALL_BUFFER, THIRD,
    },
    scripted_instance::{
        called, disposed_with, entered, hooks, in_time, stopped_with, yaml, STARTED,
    },
    wait_status,
};

/// The graph of the tutorial "High Risk Containers": a chain, a join of two inputs and a
/// fan-out. `pod-containers` reads `k8s`, `high-risk-containers` joins it with `devops`, and
/// two reactions read the join.
const CONTAINERS: &str = "
version: 1
sources:
  k8s: { kind: test.source/scripted }
  devops: { kind: test.source/scripted }
continuousModels:
  pod-containers: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [k8s] }
  high-risk-containers:
    { kind: test.continuous-model/scripted, config: { inputs: [pods, risks] }, bootstrap: none,
      inputs: [{ from: pod-containers, toPort: pods }, { from: devops, toPort: risks }] }
reactions:
  dashboard: { kind: test.reaction/scripted, bootstrap: none, inputs: [high-risk-containers] }
  discord-alerts: { kind: test.reaction/scripted, bootstrap: none, inputs: [high-risk-containers] }
";

const ALL_CONTAINERS: [&str; 6] = [
    "k8s",
    "devops",
    "pod-containers",
    "high-risk-containers",
    "dashboard",
    "discord-alerts",
];

const AUDIT: &str = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";

/// `definition`, in which each of these components has a new value of this setting:
/// `keptSetting` needs a new object that keeps the data, and `setting` loses the data.
fn with_settings(definition: &str, changes: &[(&str, &str)]) -> String {
    let mut text = definition.to_owned();
    for (name, setting) in changes {
        let kind = "/scripted, ";
        let entry = text.find(&format!("  {name}:")).expect("the entry");
        let after = entry + text[entry..].find(kind).expect("its kind") + kind.len();
        // `config` of this entry, or a new one.
        let config = "config: { ";
        let (at, new) = match text[after..].starts_with(config) {
            true => (after + config.len(), format!("{setting}: 2, ")),
            false => (after, format!("config: {{ {setting}: 2 }}, ")),
        };
        text.insert_str(at, &new);
    }
    text
}

/// `definition` without this component, whose entry is one line.
fn without(definition: &str, name: &str) -> String {
    let entry = format!("  {name}: {{");
    let lines = definition.lines();
    let left: Vec<_> = lines.filter(|line| !line.starts_with(&entry)).collect();
    assert_eq!(left.len() + 1, definition.lines().count(), "{name}");
    left.join("\n") + "\n"
}

/// `definition` with this entry in this section.
fn with_entry(definition: &str, section: &str, entry: &str) -> String {
    let section = format!("{section}:\n");
    assert!(definition.contains(&section), "{section}");
    definition.replacen(&section, &format!("{section}  {entry}\n"), 1)
}

/// The shop with a buffer of two orders at `orders`.
fn small() -> String {
    DEFINITION.replacen("orders: { kind", SMALL_BUFFER, 1)
}

impl Flowing {
    /// The host sends the whole definition as one all-or-nothing change.
    async fn change_whole(&self, definition: &str, limit: Duration) -> anyhow::Result<u64> {
        let change = self.core.apply(yaml(definition)?).all_or_nothing(limit);
        let accepted = in_time("the request", change.into_future()).await?;
        Ok(accepted.revision)
    }

    /// The change is accepted, and has not ended.
    async fn is_open(&self, revision: u64) -> anyhow::Result<()> {
        let status = self.core.status().await?;
        let expected = (ChangeStatus::Changing, revision, None);
        let is = (
            status.change,
            status.accepted_revision,
            status.applied_revision,
        );
        assert_eq!(is, expected);
        Ok(())
    }

    /// The change is put back in the store. A hook can still be held then.
    async fn goes_back(&self, revision: u64) {
        let mut told = Box::pin(self.core.watch());
        in_time("the put-back", async {
            while let Some(status) = told.next().await {
                if status.accepted_revision > revision {
                    return;
                }
            }
            panic!("the instance has ended");
        })
        .await;
    }

    async fn is_applied(&self, revision: u64) -> anyhow::Result<()> {
        assert_eq!(
            settled(&self.core, revision).await?.ended,
            ChangeEnd::Applied
        );
        Ok(())
    }

    async fn is_put_back(&self, revision: u64, reason: PutBackReason) -> anyhow::Result<()> {
        let ended = settled(&self.core, revision).await?.ended;
        assert_eq!(ended, put_back(revision + 1, reason));
        Ok(())
    }

    /// The change was put back because this component failed. Returns the cause.
    async fn failed(&self, revision: u64, name: &str) -> anyhow::Result<String> {
        let ended = settled(&self.core, revision).await?.ended;
        match ended {
            ChangeEnd::PutBack {
                revision: back,
                reason: PutBackReason::Failed { component, cause },
            } => {
                assert_eq!((back, component.as_str()), (revision + 1, name));
                Ok(cause)
            }
            other => panic!("another end: {other:?}"),
        }
    }

    /// `reader` has its place at the new beginning of `sender`, and one at each other input.
    async fn has_begun_again(&self, sender: &str, reader: &str) -> anyhow::Result<()> {
        in_time("the new beginning", async {
            loop {
                let inputs = self.core.component_metrics(reader).await?.inputs;
                let places = inputs.iter().all(|input| input.position.is_some());
                let begins = |input: &drasi_lib::status::InputMetrics| {
                    input.from == sender && input.position == Some(0)
                };
                if places && inputs.iter().any(begins) {
                    return Ok(());
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    }

    /// How many lines of the log of `big-orders` say that the error of its lost place ended.
    async fn ends_of_the_error(&self) -> anyhow::Result<usize> {
        let of = LogSelector::Component("big-orders".to_owned());
        let mut log = Box::pin(self.core.logs(of).await?);
        let mut count = 0;
        while let Some(Some(line)) = log.next().now_or_never() {
            count += usize::from(line.message.contains("ends the error"));
        }
        Ok(count)
    }

    /// The hooks of this object of the component, without its work.
    fn hooks_of(&self, name: &str, object: u64) -> Vec<Hook> {
        let hooks = self.script(name).hooks().into_iter();
        let its = hooks.filter(|(_, of)| *of == object);
        its.map(|(hook, _)| hook).collect()
    }

    /// The object of the component is built and prepared, and has done nothing else.
    fn is_only_prepared(&self, name: &str) {
        let script = self.script(name);
        let object = *script.objects().last().expect("an object");
        let calls = script.calls().into_iter();
        let its = calls.filter(|call| call.object == object);
        let its: Vec<_> = its.map(|call| call.hook).collect();
        assert_eq!(its, [Hook::Build, Hook::Initialize], "{name}");
    }

    /// The component has left the graph, and its data is erased.
    fn is_gone(&self, name: &str) {
        let entry = self.core.component_entry(name);
        assert!(matches!(entry, Err(DrasiError::NotFound { .. })), "{name}");
        let disposed = disposed_with(&self.script(name));
        assert_eq!(disposed, [Data::Erase], "{name}");
    }

    async fn containers() -> anyhow::Result<Self> {
        Self::open(Scripts::new(), CONTAINERS).await
    }

    /// `high-risk-containers` got these from its two senders, and the reactions `readers` got
    /// each of them in one epoch, without a gap.
    fn containers_got(&self, pods: Vec<String>, risks: Vec<String>, readers: &[&str]) {
        let join = "high-risk-containers";
        assert_eq!(self.got(join, "pods"), sent(FIRST, 1, pods), "pods");
        assert_eq!(self.got(join, "risks"), sent(FIRST, 1, risks), "risks");
        let passed_on = passed_on(&self.script(join), &[]);
        for name in readers {
            assert_eq!(self.got(name, "in"), passed_on, "{name}");
        }
    }
}

/// Every reader of the shop got the orders 1 to `last` in one epoch, and `big-orders` counted
/// them all.
fn without_a_gap(last: usize) -> Expected {
    Expected {
        big: sent(FIRST, 1, counts(1..=last)),
        rush: sent(FIRST, 1, orders(1..=last)),
        audit: sent(FIRST, 1, orders(1..=last)),
        again: vec![],
    }
}

// ---------------------------------------------------------------------
// The change is applied.
// ---------------------------------------------------------------------

/// Rules 58 and 61, UF2 (`aComponentThatKeepsItsDataGoesOn`,
/// `aReaderGetsEachRecordOnceAndInOrder`): an order comes in each phase, and the count goes on
/// over all of them.
#[tokio::test]
async fn u5_uf2_a_change_that_keeps_the_data_loses_no_order() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let [build, stop] = [Hook::Initialize, Hook::Stop].map(|hook| model.hold(hook));
    let other = shop.script("audit").hold(Hook::Start);
    let kept = [("big-orders", "keptSetting"), ("audit", "keptSetting")];
    let revision = shop
        .change_whole(&with_settings(DEFINITION, &kept), HOUR)
        .await?;

    // Prepared.
    entered(&build).await?;
    shop.come(3..=3).await?;
    shop.reach(&shop.script("email"), 6).await?;
    shop.is_only_prepared("big-orders");
    build.release();
    // In the switch.
    entered(&stop).await?;
    shop.come_to(&["rush-orders"], "orders", 4..=4).await?;
    stop.release();
    // Applied, and open.
    entered(&other).await?;
    shop.reach(&shop.script("email"), 8).await?;
    shop.come_to(&["big-orders", "rush-orders"], "orders", 5..=5)
        .await?;
    shop.reach(&shop.script("email"), 10).await?;
    shop.is_open(revision).await?;
    other.release();
    shop.is_applied(revision).await?;
    shop.flow(6..=6).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), orders(4..=6));
    shop.only_have_new_objects(&["big-orders", "audit"]);
    shop.ends_with(without_a_gap(6)).await
}

/// UF2, B7, A6 (`aNewObjectBeginsAgain`, `onlyANewObjectBeginsAgain`): order 4 comes while the
/// old `big-orders` stops. With `bootstrap: none` it is lost to `big-orders`, and to
/// `all-orders`, which begins again behind it.
#[tokio::test]
async fn u5_uf2_a_change_that_loses_the_data_begins_again_once() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=3).await?;
    let stop = model.hold(Hook::Stop);
    let lost = with_settings(DEFINITION, &[("big-orders", "setting")]);
    let revision = shop.change_whole(&lost, HOUR).await?;
    entered(&stop).await?;
    shop.come(4..=4).await?;
    stop.release();
    shop.is_applied(revision).await?;
    shop.flow(5..=6).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=3));
    assert_eq!(steps_of(&model, new), orders(5..=6));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(Expected {
        big: [sent(FIRST, 1, counts(1..=3)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=3)), sent(FIRST, 5, orders(5..=6))].concat(),
        audit: sent(FIRST, 1, orders(1..=6)),
        again: vec![(6, SECOND)],
    })
    .await
}

// ---------------------------------------------------------------------
// The change is put back.
// ---------------------------------------------------------------------

/// Rule 58 (`aWithdrawalPutsTheChangeBack`, `putBackErasesNoData`): the change would lose the
/// data of `high-risk-containers`, and is withdrawn before it is applied.
#[tokio::test]
async fn u5_uf2_a_put_back_before_the_apply_loses_nothing() -> anyhow::Result<()> {
    let graph = Flowing::containers().await?;
    let join = "high-risk-containers";
    let reactions = ["dashboard", "discord-alerts"];
    graph.flow_from("k8s", 1..=2).await?;
    graph.flow_from("devops", 11..=11).await?;
    let build = graph.script(join).hold(Hook::Initialize);
    let lost = with_settings(CONTAINERS, &[(join, "setting")]);
    let revision = graph.change_whole(&lost, HOUR).await?;
    entered(&build).await?;
    graph.come_to(&reactions, "k8s", 3..=3).await?;
    graph.come_to(&reactions, "devops", 12..=12).await?;
    graph.is_only_prepared(join);
    withdraw(&graph.core, revision).await?;
    graph.come_to(&reactions, "k8s", 4..=4).await?;
    build.release();
    graph
        .is_put_back(revision, PutBackReason::Withdrawn)
        .await?;
    graph.flow_from("k8s", 5..=5).await?;
    graph.flow_from("devops", 13..=13).await?;

    graph.is_whole(&ALL_CONTAINERS).await?;
    let [first, new] = graph.both_objects(join);
    assert_eq!(graph.hooks_of(join, first), STARTED);
    let of_new = graph.hooks_of(join, new);
    assert_eq!(of_new, [Hook::Build, Hook::Initialize, Hook::Dispose]);
    graph.got_no_hook(&["k8s", "devops", "pod-containers", "dashboard", "discord-alerts"]);
    graph.containers_got(orders(1..=5), orders(11..=13), &reactions);
    graph.shut_down().await
}

/// Rules 54, 55 and 61, C2 (`theOldObjectIsKeptWhileTheChangeIsOpen`,
/// `aFailureWithTheNewSettingsPutsTheChangeBack`): the new `big-orders` did order 3 and fails
/// at order 4. The old object goes on with order 4, and with the count.
#[tokio::test]
async fn u5_uf2_a_switch_back_goes_on_where_the_new_object_stopped() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let other = shop.script("audit").hold(Hook::Start);
    let kept = [("big-orders", "keptSetting"), ("audit", "keptSetting")];
    let revision = shop
        .change_whole(&with_settings(DEFINITION, &kept), HOUR)
        .await?;
    entered(&other).await?;
    called(&model, Hook::Start, 2).await?;
    shop.come_to(&["email"], "orders", 3..=3).await?;
    shop.reach(&shop.script("email"), 6).await?;
    shop.is_open(revision).await?;
    model.fail_step(1, Error::permanent("no such size"));
    shop.come_to(&["rush-orders"], "orders", 4..=4).await?;
    shop.goes_back(revision).await;
    other.release();
    let cause = shop.failed(revision, "big-orders").await?;
    assert!(cause.contains("no such size"), "{cause}");
    shop.at_rest().await?;
    shop.flow(5..=5).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(
        steps_of(&model, old),
        [orders(1..=2), orders(4..=5)].concat()
    );
    assert_eq!(steps_of(&model, new), orders(3..=3));
    shop.only_have_new_objects(&["big-orders", "audit"]);
    shop.ends_with(without_a_gap(5)).await
}

/// Rule 61, UF2: the data was lost in the switch, so it is lost once more in the switch back.
#[tokio::test]
async fn u5_uf2_a_switch_back_after_lost_data_begins_again() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let other = shop.script("audit").hold(Hook::Start);
    let changes = [("big-orders", "setting"), ("audit", "keptSetting")];
    let revision = shop
        .change_whole(&with_settings(DEFINITION, &changes), HOUR)
        .await?;
    entered(&other).await?;
    called(&model, Hook::Start, 2).await?;
    shop.has_begun_again("big-orders", "all-orders").await?;
    shop.come_to(&["big-orders", "rush-orders"], "orders", 3..=3)
        .await?;
    shop.reach(&shop.script("email"), 6).await?;
    shop.is_open(revision).await?;
    withdraw(&shop.core, revision).await?;
    other.release();
    shop.is_put_back(revision, PutBackReason::Withdrawn).await?;
    shop.at_rest().await?;
    shop.flow(4..=5).await?;

    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(
        steps_of(&model, old),
        [orders(1..=2), orders(4..=5)].concat()
    );
    assert_eq!(steps_of(&model, new), orders(3..=3));
    shop.only_have_new_objects(&["big-orders", "audit"]);
    shop.ends_with(Expected {
        big: [
            sent(FIRST, 1, counts(1..=2)),
            sent(SECOND, 1, counts(1..=1)),
            sent(THIRD, 1, counts(1..=2)),
        ]
        .concat(),
        rush: sent(FIRST, 1, orders(1..=5)),
        audit: sent(FIRST, 1, orders(1..=5)),
        again: vec![(4, SECOND), (6, THIRD)],
    })
    .await
}

/// Rules 33 and 52 (`timeLimit`, `everyChangeEnds`): the new `pod-containers` does not start
/// before the limit. `high-risk-containers` waits for it meanwhile, also with what `devops`
/// sends (S1), and misses nothing.
#[tokio::test(start_paused = true)]
async fn u5_uf2_the_time_limit_puts_a_switch_back_under_flow() -> anyhow::Result<()> {
    let graph = Flowing::containers().await?;
    let changed = "pod-containers";
    let reactions = ["dashboard", "discord-alerts"];
    graph.flow_from("k8s", 1..=2).await?;
    graph.flow_from("devops", 11..=11).await?;
    let start = graph.script(changed).hold(Hook::Start);
    let kept = with_settings(CONTAINERS, &[(changed, "keptSetting")]);
    let limit = Duration::from_secs(10);
    let began = tokio::time::Instant::now();
    let revision = graph.change_whole(&kept, limit).await?;
    entered(&start).await?;
    graph.come_to(&[], "k8s", 3..=4).await?;
    graph.come_to(&[], "devops", 12..=13).await?;
    graph.waits("devops", "high-risk-containers").await?;
    graph.is_open(revision).await?;
    assert!(began.elapsed() < limit);
    graph.goes_back(revision).await;
    assert!(began.elapsed() >= limit);
    for name in reactions {
        assert_eq!(graph.script(name).records().len(), 3, "{name}");
    }
    start.release();
    graph
        .is_put_back(revision, PutBackReason::TimeLimit)
        .await?;
    graph.at_rest().await?;
    graph.flow_from("k8s", 5..=5).await?;
    graph.flow_from("devops", 14..=14).await?;

    graph.is_whole(&ALL_CONTAINERS).await?;
    // The new object can work on what waited, between the end of its `start` and its `stop`.
    assert_eq!(graph.got(changed, "in"), sent(FIRST, 1, orders(1..=5)));
    let [old, new] = graph.both_objects(changed);
    let of_old = steps_of(&graph.script(changed), old);
    assert_eq!(of_old[..2], orders(1..=2));
    assert_eq!(of_old.last().map(String::as_str), Some("5"));
    assert_eq!(graph.hooks_of(changed, new)[..3], STARTED);
    graph.got_no_hook(&["k8s", "devops", "high-risk-containers", "dashboard", "discord-alerts"]);
    graph.containers_got(orders(1..=5), orders(11..=14), &reactions);
    graph.shut_down().await
}

// ---------------------------------------------------------------------
// One component is added, and one is removed.
// ---------------------------------------------------------------------

/// Rule 57, P11, UF3, G10 (`aNewNodeWaitsForItsChange`): `audit` is added and `email` is
/// removed. Order 5 comes while the change is applied, so `audit` can have it or not. From its
/// first order on it has no gap.
#[tokio::test]
async fn u5_g10_an_added_reader_gets_nothing_before_the_apply() -> anyhow::Result<()> {
    let before = without(DEFINITION, "audit");
    let shop = Flowing::open(Scripts::new(), &before).await?;
    shop.flow(1..=2).await?;
    let build = shop.script("audit").hold(Hook::Initialize);
    let after = with_entry(&without(&before, "email"), "reactions", AUDIT);
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&build).await?;
    shop.come_to(&["rush-orders"], "orders", 3..=4).await?;
    shop.reach(&shop.script("email"), 8).await?;
    shop.is_only_prepared("audit");
    build.release();
    shop.come_to(&["rush-orders"], "orders", 5..=5).await?;
    shop.is_applied(revision).await?;
    shop.flow(6..=7).await?;

    let stay = ["orders", "big-orders", "rush-orders", "all-orders"];
    shop.is_whole(&stay).await?;
    shop.all_run(&["audit"]).await?;
    shop.got_no_hook(&stay);
    shop.got_no_hook(&["audit"]);
    let audit = shop.got("audit", "in");
    let first = if audit.len() == 3 { 5 } else { 6 };
    assert_eq!(audit, sent(FIRST, first, orders(first as usize..=7)));
    for port in ["big", "rush"] {
        let got = shop.got("all-orders", port);
        assert_eq!(got, sent(FIRST, 1, orders(1..=7)), "{port}");
    }
    let passed_on = passed_on(&shop.script("all-orders"), &[]);
    let email = shop.got("email", "in");
    assert!(email.len() >= 8, "{email:?}");
    assert_eq!(email, passed_on[..email.len()]);
    shop.is_gone("email");
    shop.shut_down().await
}

/// Rule 34, G4 (`removalsAreLast`): `email` works on one record and has one more to read when
/// the change ends. It gets both, and is stopped once, with a drain.
#[tokio::test]
async fn u5_g4_a_removed_reader_gets_everything_up_to_its_removal() -> anyhow::Result<()> {
    let before = without(DEFINITION, "audit");
    let shop = Flowing::open(Scripts::new(), &before).await?;
    let (model, email) = (shop.script("big-orders"), shop.script("email"));
    shop.flow(1..=2).await?;
    let start = model.hold(Hook::Start);
    let other = shop.script("audit").hold(Hook::Start);
    let after = with_settings(&without(&before, "email"), &[("big-orders", "keptSetting")]);
    let after = with_entry(&after, "reactions", AUDIT);
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&start).await?;
    shop.come_to(&["rush-orders"], "orders", 3..=3).await?;
    assert_eq!(hooks(&email), STARTED);
    let step = email.hold_step();
    start.release();
    entered(&other).await?;
    shop.reach(&shop.script("all-orders"), 6).await?;
    entered(&step).await?;
    shop.is_open(revision).await?;
    assert_eq!(hooks(&email), STARTED);
    other.release();
    // `email` is in no configuration any more, so its state cannot be read. The removal begins
    // when the change has ended.
    in_time("the end of the change", async {
        while shop.core.configuration()?.open_change().is_some() {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    })
    .await?;
    assert_eq!(hooks(&email), STARTED);
    step.release();
    shop.is_applied(revision).await?;
    shop.flow(4..=4).await?;

    let stay = ["orders", "big-orders", "rush-orders", "all-orders", "audit"];
    shop.is_whole(&stay).await?;
    let passed_on = passed_on(&shop.script("all-orders"), &[]);
    assert_eq!(shop.got("email", "in"), passed_on[..6]);
    assert_eq!(stopped_with(&email), [StopMode::Drain]);
    shop.is_gone("email");
    let calls = shop.scripts.calls();
    let place = |name: &str, hook| {
        let found = calls
            .iter()
            .rposition(|call| call.component == name && call.hook == hook);
        found.expect("the call")
    };
    assert!(place("big-orders", Hook::Start) < place("email", Hook::Stop));
    for port in ["big", "rush"] {
        let got = shop.got("all-orders", port);
        assert_eq!(got, sent(FIRST, 1, orders(1..=4)), "{port}");
    }
    shop.got_no_hook(&["orders", "rush-orders", "all-orders", "audit"]);
    shop.shut_down().await
}

/// Rule 57 (`noNodeWaitsForAChangeThatEnded`): the change adds `audit` and removes
/// `dashboard`. It is withdrawn while `audit` starts.
#[tokio::test]
async fn u5_a_put_back_takes_the_added_reader_and_keeps_the_removed_one() -> anyhow::Result<()> {
    let graph = Flowing::containers().await?;
    let reactions = ["dashboard", "discord-alerts"];
    graph.flow_from("k8s", 1..=1).await?;
    graph.flow_from("devops", 11..=11).await?;
    let start = graph.script("audit").hold(Hook::Start);
    let audit = AUDIT.replace("[orders]", "[high-risk-containers]");
    let after = with_entry(&without(CONTAINERS, "dashboard"), "reactions", &audit);
    let revision = graph.change_whole(&after, HOUR).await?;
    entered(&start).await?;
    graph.come_to(&reactions, "k8s", 2..=2).await?;
    graph.come_to(&reactions, "devops", 12..=12).await?;
    graph.is_open(revision).await?;
    withdraw(&graph.core, revision).await?;
    graph.come_to(&reactions, "k8s", 3..=3).await?;
    start.release();
    graph
        .is_put_back(revision, PutBackReason::Withdrawn)
        .await?;
    graph.flow_from("k8s", 4..=4).await?;
    graph.flow_from("devops", 13..=13).await?;

    graph.is_whole(&ALL_CONTAINERS).await?;
    graph.got_no_hook(&ALL_CONTAINERS);
    graph.is_gone("audit");
    graph.containers_got(orders(1..=4), orders(11..=13), &reactions);
    graph.shut_down().await
}

/// UF3, G10 (`aPlaceIsTakenOnlyWhenEachSenderHasAnObject`): the change adds the source
/// `returns` and the reaction `desk`, which reads `returns` and `orders`.
#[tokio::test]
async fn u5_g10_an_added_source_and_its_reader_wait_for_each_other() -> anyhow::Result<()> {
    let shop = counting(DEFINITION).await?;
    shop.flow(1..=2).await?;
    let build = shop.script("returns").hold(Hook::Initialize);
    let returns = "returns: { kind: test.source/scripted }";
    let desk = "desk: { kind: test.reaction/scripted, config: { inputs: [new, back] }, \
        bootstrap: none, inputs: [{ from: orders, toPort: new }, { from: returns, toPort: back }] }";
    let after = with_entry(DEFINITION, "sources", returns);
    let after = with_entry(&after, "reactions", desk);
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&build).await?;
    called(&shop.script("desk"), Hook::Initialize, 1).await?;
    shop.come(3..=4).await?;
    shop.is_only_prepared("desk");
    shop.is_only_prepared("returns");
    build.release();
    shop.is_applied(revision).await?;
    shop.flow(5..=6).await?;
    shop.flow_from("returns", 1..=2).await?;

    shop.all_run(&["returns", "desk"]).await?;
    shop.got_no_hook(&["returns", "desk"]);
    shop.only_have_new_objects(&[]);
    assert_eq!(shop.got("desk", "new"), sent(FIRST, 5, orders(5..=6)));
    assert_eq!(shop.got("desk", "back"), sent(FIRST, 1, orders(1..=2)));
    shop.ends_with(without_a_gap(6)).await
}

// ---------------------------------------------------------------------
// A slow reader. Every push returns: a sender never waits for a reader (S3).
// ---------------------------------------------------------------------

/// The buffer of `orders` holds two orders. Two have come, and four more come while
/// `big-orders` stops for the change of this setting. Returns the revision of the change.
async fn pushed_off(setting: &str) -> anyhow::Result<(Flowing, u64)> {
    let shop = counting(&small()).await?;
    shop.flow(1..=2).await?;
    let stop = shop.script("big-orders").hold(Hook::Stop);
    let after = with_settings(&small(), &[("big-orders", setting)]);
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&stop).await?;
    shop.come(3..=6).await?;
    stop.release();
    Ok((shop, revision))
}

/// What the readers got when `big-orders` lost its place after order 2, and began again
/// before order 7. `all-orders` got the orders up to `rush` from `rush-orders` meanwhile, and
/// then waited (S1).
fn began_again_before_7(rush: usize) -> Expected {
    Expected {
        big: [sent(FIRST, 1, counts(1..=2)), sent(SECOND, 1, counts(1..=2))].concat(),
        rush: [sent(FIRST, 1, orders(1..=rush)), sent(FIRST, 7, orders(7..=8))].concat(),
        audit: sent(FIRST, 1, orders(1..=8)),
        again: vec![(2 + rush, SECOND)],
    }
}

/// `big-orders` works on order 3 and does not end it. Order 4 is the last one for which the
/// buffer has room, so order 5 takes the place of `big-orders` away.
async fn falls_off(shop: &Flowing) -> anyhow::Result<()> {
    let step = shop.script("big-orders").hold_step();
    let others = ["rush-orders", "audit", "all-orders"];
    shop.come_to(&others, "orders", 3..=4).await?;
    entered(&step).await?;
    shop.come(5..=6).await
}

/// `big-orders` is Failed with its old object, because it was too slow, until a start request.
/// Then it begins again (B6), and `all-orders` behind it (B7).
async fn failed_until_a_start(shop: &Flowing) -> anyhow::Result<()> {
    wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
    shop.at_rest().await?;
    shop.big_orders_lost_its_place().await?;
    shop.all_run(&["orders", "rush-orders", "all-orders", "email", "audit"])
        .await?;
    in_time("the start", shop.core.start_component("big-orders")).await?;
    shop.at_rest().await?;
    shop.flow(7..=8).await?;
    let model = shop.script("big-orders");
    let [old, new] = shop.both_objects("big-orders");
    let its = [orders(1..=2), orders(7..=8)].concat();
    assert_eq!(steps_of(&model, old), its);
    assert_eq!(steps_of(&model, new), [""; 0]);
    Ok(())
}

/// Rule 55, UF5: the new object keeps the data, and with it the error. So the change is put
/// back, and the old object has the error too.
#[tokio::test]
async fn u5_uf5_a_place_lost_in_the_switch_puts_the_change_back() -> anyhow::Result<()> {
    let (shop, revision) = pushed_off("keptSetting").await?;
    shop.failed(revision, "big-orders").await?;
    failed_until_a_start(&shop).await?;
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(began_again_before_7(2)).await
}

/// G9 (`follow` in `spec/graph_flow.qnt`): after the put-back the graph starts what ran before.
/// That start is not the one of a person, so `big-orders` is Failed again, and no line of its
/// log says that its error has ended.
#[tokio::test]
async fn g9_a_start_by_the_graph_after_a_put_back_ends_no_error() -> anyhow::Result<()> {
    let (shop, revision) = pushed_off("keptSetting").await?;
    shop.failed(revision, "big-orders").await?;
    wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
    shop.at_rest().await?;
    shop.big_orders_lost_its_place().await?;
    assert_eq!(shop.ends_of_the_error().await?, 0);
    in_time("the start", shop.core.start_component("big-orders")).await?;
    shop.at_rest().await?;
    assert_eq!(shop.ends_of_the_error().await?, 1);
    in_time("the shutdown", shop.core.shutdown()).await.result?;
    Ok(())
}

/// UF5: a new beginning ends the error, so nothing fails the change.
#[tokio::test]
async fn u5_uf5_a_place_lost_in_the_switch_ends_with_lost_data() -> anyhow::Result<()> {
    let (shop, revision) = pushed_off("setting").await?;
    shop.is_applied(revision).await?;
    shop.is_whole(&["big-orders"]).await?;
    shop.flow(7..=8).await?;
    let model = shop.script("big-orders");
    let [old, new] = shop.both_objects("big-orders");
    assert_eq!(steps_of(&model, old), orders(1..=2));
    assert_eq!(steps_of(&model, new), orders(7..=8));
    shop.only_has_a_new_object("big-orders");
    shop.ends_with(began_again_before_7(2)).await
}

/// Rule 55: `big-orders` has its new object, and falls off while `email` starts.
#[tokio::test]
async fn u5_g9_a_slow_reader_with_the_new_settings_puts_the_change_back() -> anyhow::Result<()> {
    let shop = counting(&small()).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let other = shop.script("email").hold(Hook::Start);
    let kept = [("big-orders", "keptSetting"), ("email", "keptSetting")];
    let revision = shop
        .change_whole(&with_settings(&small(), &kept), HOUR)
        .await?;
    entered(&other).await?;
    called(&model, Hook::Start, 2).await?;
    shop.is_open(revision).await?;
    falls_off(&shop).await?;
    shop.goes_back(revision).await;
    other.release();
    shop.failed(revision, "big-orders").await?;
    failed_until_a_start(&shop).await?;
    shop.only_have_new_objects(&["big-orders", "email"]);
    shop.ends_with(began_again_before_7(4)).await
}

/// Rules 55 and 58, UF5 (`anEarlierFailureDoesNotFailTheChange`): the old `big-orders` falls
/// off while the new one is prepared. The new one begins again, without the error.
#[tokio::test]
async fn u5_g9_a_reader_that_was_failed_before_the_apply_does_not_fail_the_change(
) -> anyhow::Result<()> {
    let shop = counting(&small()).await?;
    let model = shop.script("big-orders");
    shop.flow(1..=2).await?;
    let build = model.hold(Hook::Initialize);
    let lost = with_settings(&small(), &[("big-orders", "setting")]);
    let revision = shop.change_whole(&lost, HOUR).await?;
    entered(&build).await?;
    falls_off(&shop).await?;
    wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
    shop.is_open(revision).await?;
    build.release();
    shop.is_applied(revision).await?;
    shop.is_whole(&["big-orders"]).await?;
    shop.flow(7..=8).await?;

    let new = *model.objects().last().expect("an object");
    assert_eq!(steps_of(&model, new), orders(7..=8));
    shop.got_no_hook(&["orders", "rush-orders", "all-orders", "email", "audit"]);
    shop.ends_with(began_again_before_7(4)).await
}

/// `failsTheChange`: `email`, which the change removes, falls off at `all-orders` while the
/// change is prepared.
#[tokio::test]
async fn u5_g9_a_slow_reader_that_the_change_removes_does_not_fail_it() -> anyhow::Result<()> {
    let all_orders = "all-orders:\n    { kind";
    let small = "all-orders:\n    { ports: { out: { buffer: 2 } }, kind";
    let before = DEFINITION.replacen(all_orders, small, 1);
    assert_ne!(before, DEFINITION);
    let shop = counting(&before).await?;
    let (model, email) = (shop.script("big-orders"), shop.script("email"));
    shop.flow(1..=2).await?;
    let build = model.hold(Hook::Initialize);
    let after = with_settings(&without(&before, "email"), &[("big-orders", "keptSetting")]);
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&build).await?;
    let step = email.hold_step();
    shop.come(3..=3).await?;
    entered(&step).await?;
    shop.come(4..=5).await?;
    shop.reach(&shop.script("all-orders"), 10).await?;
    wait_status(&shop.core, "email", LifecycleState::Failed).await;
    shop.is_open(revision).await?;
    build.release();
    shop.is_applied(revision).await?;
    shop.flow(6..=6).await?;

    shop.is_whole(&["orders", "big-orders", "rush-orders", "all-orders", "audit"])
        .await?;
    let first: Vec<Got> = passed_on(&shop.script("all-orders"), &[])[..4].to_vec();
    assert_eq!(shop.got("email", "in"), first);
    shop.is_gone("email");
    let expected = without_a_gap(6);
    assert_eq!(shop.got("all-orders", "big"), expected.big);
    assert_eq!(shop.got("all-orders", "rush"), expected.rush);
    assert_eq!(shop.got("audit", "in"), expected.audit);
    assert_eq!(model.objects().len(), 2);
    shop.got_no_hook(&["orders", "rush-orders", "all-orders", "audit"]);
    shop.shut_down().await
}

/// Rule 55 (`failsTheChange`): `desk`, which the change adds, runs and falls off at `orders`
/// while `email` starts.
#[tokio::test]
async fn u5_g9_a_slow_reader_that_the_change_adds_puts_the_change_back() -> anyhow::Result<()> {
    let shop = counting(&small()).await?;
    let desk = shop.script("desk");
    shop.flow(1..=2).await?;
    let other = shop.script("email").hold(Hook::Start);
    let after = with_settings(&small(), &[("email", "keptSetting")]);
    let after = with_entry(&after, "reactions", &AUDIT.replace("audit", "desk"));
    let revision = shop.change_whole(&after, HOUR).await?;
    entered(&other).await?;
    wait_status(&shop.core, "desk", LifecycleState::Running).await;
    let step = desk.hold_step();
    shop.come(3..=3).await?;
    entered(&step).await?;
    shop.is_open(revision).await?;
    shop.come(4..=6).await?;
    shop.goes_back(revision).await;
    other.release();
    shop.failed(revision, "desk").await?;
    shop.at_rest().await?;
    shop.flow(7..=7).await?;

    shop.is_gone("desk");
    assert_eq!(shop.got("desk", "in"), []);
    shop.only_have_new_objects(&["email"]);
    shop.ends_with(without_a_gap(7)).await
}
