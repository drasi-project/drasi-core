// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph of scripted components in which data flows while a host changes it, and what each
//! reader got, as (what a record says, its epoch, its number).
//!
//! The running example, the shop, has a fan-out, a join and a chain. `orders` feeds
//! `big-orders`, `rush-orders` and `audit`. `all-orders` reads the two models, each through an
//! IN port of its own, and `email` reads `all-orders`.

use std::{future::IntoFuture as _, ops::RangeInclusive, sync::Arc};

use drasi_contracts::contract::{prelude::*, Activity};
use drasi_lib::{
    graph::LifecycleState,
    status::{ChangeStatus, Fix, Problem},
    DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Keep, Script, Scripts};

use super::scripted_instance::{
    builder, entered, hooks, in_time, numbers, push, settle, state, STARTED,
};

pub const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
  all-orders:
    { kind: test.continuous-model/scripted, config: { inputs: [big, rush] }, bootstrap: none,
      inputs: [{ from: big-orders, toPort: big }, { from: rush-orders, toPort: rush }] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [all-orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

/// The entry of `orders` with a buffer that holds two orders, up to its kind.
pub const SMALL_BUFFER: &str = "orders: { ports: { out: { buffer: 2 } }, kind";

pub const ALL: [&str; 6] = ["orders", "big-orders", "rush-orders", "all-orders", "email", "audit"];

/// The time of the clock. The epochs of an output are the even numbers from twice this time
/// (`drasi_graph_runner`, `Epochs`), so one that begins again is two further.
pub const TIME: u64 = 1_900_000_000_000;
pub const FIRST: u64 = 2 * TIME;
pub const SECOND: u64 = FIRST + 2;
pub const THIRD: u64 = SECOND + 2;

/// What a record says, its epoch and its number.
pub type Got = (String, u64, u64);

/// The orders with these ids.
pub fn orders(ids: RangeInclusive<usize>) -> Vec<String> {
    ids.map(|id| id.to_string()).collect()
}

/// What `big-orders` sends when it counts.
pub fn counts(counts: RangeInclusive<usize>) -> Vec<String> {
    counts.map(|count| format!("count {count}")).collect()
}

/// These records in one epoch, with the numbers from `number` on.
pub fn sent(epoch: u64, number: u64, says: Vec<String>) -> Vec<Got> {
    let numbered = says.into_iter().zip(number..);
    numbered.map(|(it, number)| (it, epoch, number)).collect()
}

pub fn says(change: &Change) -> String {
    match change.whole_number("count") {
        Some(count) => format!("count {count}"),
        None => change.id().to_owned(),
    }
}

/// Every live record that the component got through this IN port.
pub fn live(script: &Script, port: &str) -> Vec<Got> {
    let records = script.records().into_iter();
    let live = records.filter(|record| record.port() == port && !record.is_starting_data());
    let said = live.map(|record| match record.changes() {
        [change] => says(change),
        other => panic!("one change in each record: {other:?}"),
    });
    let numbers = numbers(script, port).into_iter();
    said.zip(numbers)
        .map(|(it, (epoch, number))| (it, epoch, number))
        .collect()
}

/// The starting data that the component got. It has no order.
pub fn starting_data(script: &Script) -> Vec<String> {
    let records = script.records().into_iter();
    let loaded = records.filter(Record::is_starting_data);
    let mut loaded: Vec<_> = loaded
        .flat_map(|record| record.changes().iter().map(says).collect::<Vec<_>>())
        .collect();
    loaded.sort();
    loaded
}

/// What the steps of this object of the component worked on.
pub fn steps_of(script: &Script, object: u64) -> Vec<String> {
    let calls = script.calls().into_iter();
    let steps = calls.filter(|call| call.object == object && call.succeeded);
    steps
        .filter_map(|call| {
            call.record()
                .map(|it| it.changes().iter().map(says).collect())
        })
        .collect()
}

/// A graph in which data flows, and the scripts of its components: the shop, or another graph
/// of scripted components.
pub struct Flowing {
    pub scripts: Scripts,
    pub core: DrasiLib,
}

/// What the readers of the shop got in a whole test.
pub struct Expected {
    /// `all-orders` from `big-orders`.
    pub big: Vec<Got>,
    /// `all-orders` from `rush-orders`.
    pub rush: Vec<Got>,
    pub audit: Vec<Got>,
    /// `all-orders` began again after this many records in all, and had this epoch since.
    pub again: Vec<(usize, u64)>,
}

impl Flowing {
    pub async fn open(scripts: Scripts, definition: &str) -> anyhow::Result<Self> {
        let clock = Arc::new(|| GraphTime::from_millis(TIME));
        let core = builder(&scripts, definition).with_graph_clock(clock);
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        Ok(Self { scripts, core })
    }

    pub fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    /// These orders come, and each one is through the whole graph before the next.
    pub async fn flow(&self, orders: RangeInclusive<usize>) -> anyhow::Result<()> {
        self.flow_from("orders", orders).await
    }

    /// As [`Flowing::flow`], for the items of any source.
    pub async fn flow_from(
        &self,
        source: &str,
        items: RangeInclusive<usize>,
    ) -> anyhow::Result<()> {
        for item in items {
            push(&self.script(source), item).await?;
            in_time("the item", self.core.idle()).await?;
        }
        Ok(())
    }

    /// These orders come during a change, when the graph is not idle. Each one is at
    /// `rush-orders` and at `audit`, which no change of `big-orders` holds, before the next.
    pub async fn come(&self, orders: RangeInclusive<usize>) -> anyhow::Result<()> {
        self.come_to(&["rush-orders", "audit"], "orders", orders)
            .await
    }

    /// As [`Flowing::come`], for the items of any source, and for the readers that nothing
    /// holds: each of them has one more record before the next item comes.
    pub async fn come_to(
        &self,
        readers: &[&str],
        source: &str,
        items: RangeInclusive<usize>,
    ) -> anyhow::Result<()> {
        let readers: Vec<_> = readers.iter().map(|name| self.script(name)).collect();
        for item in items {
            let before: Vec<_> = readers.iter().map(|it| it.records().len()).collect();
            push(&self.script(source), item).await?;
            for (reader, before) in readers.iter().zip(before) {
                self.reach(reader, before + 1).await?;
            }
        }
        Ok(())
    }

    pub async fn reach(&self, reader: &Script, records: usize) -> anyhow::Result<()> {
        let waited = reader.wait_records(records).await;
        waited.map_err(anyhow::Error::msg)
    }

    /// A host gives the component a new value of this setting. The graph has still to follow.
    pub async fn change(&self, name: &str, setting: &'static str) -> anyhow::Result<()> {
        let change = self
            .core
            .update_component(name, move |entry| entry.setting(setting, 2));
        in_time("the request", change.into_future()).await?;
        Ok(())
    }

    /// As [`Flowing::change`], up to the call of `hook`, which waits at the gate.
    pub async fn change_up_to(
        &self,
        name: &str,
        setting: &'static str,
        hook: Hook,
    ) -> anyhow::Result<Gate> {
        let gate = self.script(name).hold(hook);
        self.change(name, setting).await?;
        entered(&gate).await?;
        Ok(gate)
    }

    /// The graph has carried out the change, and nothing that can be processed waits.
    pub async fn at_rest(&self) -> anyhow::Result<()> {
        settle(&self.core).await?;
        assert_eq!(self.core.status().await?.change, ChangeStatus::Settled);
        in_time("the data", self.core.idle()).await?;
        Ok(())
    }

    pub async fn all_run(&self, names: &[&str]) -> anyhow::Result<()> {
        for name in names {
            let state = state(&self.core, name).await?;
            assert_eq!(state, LifecycleState::Running, "{name}");
        }
        Ok(())
    }

    /// These components have their first object, and got no hook since it started.
    pub fn got_no_hook(&self, names: &[&str]) {
        for name in names {
            assert_eq!(hooks(&self.script(name)), STARTED, "{name}");
        }
    }

    /// Only `name` got another object.
    pub fn only_has_a_new_object(&self, name: &str) {
        self.only_have_new_objects(&[name]);
    }

    /// Each of these got one other object, and no other component of the shop got a hook.
    pub fn only_have_new_objects(&self, names: &[&str]) {
        for name in names {
            assert_eq!(self.script(name).objects().len(), 2, "{name}");
        }
        let others = ALL.into_iter().filter(|other| !names.contains(other));
        self.got_no_hook(&others.collect::<Vec<_>>());
    }

    /// The old and the new object of the component.
    pub fn both_objects(&self, name: &str) -> [u64; 2] {
        let objects = self.script(name).objects();
        <[u64; 2]>::try_from(objects).unwrap_or_else(|other| panic!("two objects: {other:?}"))
    }

    /// `reader` waits for another of its senders, as the status of `sender` says (S1, S7).
    pub async fn waits(&self, sender: &str, reader: &str) -> anyhow::Result<()> {
        in_time("the wait", async {
            loop {
                let readers = self.core.component(sender).await?.readers;
                let found = readers.iter().find(|it| it.name == reader);
                let found = found.map(|it| it.activity);
                if found == Some(Activity::WaitingForSender) {
                    return Ok(());
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    }

    /// `big-orders` is in error, because it was too slow for `orders` (S3, G9).
    pub async fn big_orders_lost_its_place(&self) -> anyhow::Result<()> {
        let causes = self.core.needs_fixing().await?;
        let [cause] = &causes[..] else {
            panic!("one cause: {causes:?}");
        };
        assert_eq!(
            (cause.component.as_str(), cause.fix),
            ("big-orders", Fix::Start)
        );
        assert!(
            matches!(&cause.problem, Problem::TooSlow { inputs } if inputs[0].from == "orders"),
            "{cause:?}"
        );
        Ok(())
    }

    /// The records that the component got through this IN port, without starting data.
    pub fn got(&self, name: &str, port: &str) -> Vec<Got> {
        live(&self.script(name), port)
    }

    /// Everything is processed, nothing needs fixing, and these components run.
    pub async fn is_whole(&self, names: &[&str]) -> anyhow::Result<()> {
        self.at_rest().await?;
        assert_eq!(self.core.needs_fixing().await?, []);
        self.all_run(names).await
    }

    pub async fn shut_down(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }

    /// The shop is whole, and each reader got exactly this. Then the instance ends.
    pub async fn ends_with(self, expected: Expected) -> anyhow::Result<()> {
        self.is_whole(&ALL).await?;
        assert_eq!(
            self.got("all-orders", "big"),
            expected.big,
            "from big-orders"
        );
        assert_eq!(
            self.got("all-orders", "rush"),
            expected.rush,
            "from rush-orders"
        );
        assert_eq!(self.got("audit", "in"), expected.audit, "audit");
        let passed_on = passed_on(&self.script("all-orders"), &expected.again);
        assert_eq!(self.got("email", "in"), passed_on, "email");
        // These load nothing (B1).
        for name in ["rush-orders", "all-orders", "email", "audit"] {
            assert_eq!(starting_data(&self.script(name)), [""; 0], "{name}");
        }
        self.shut_down().await
    }
}

/// What a reader of `model` gets, when `model` passes on each record that it takes. It began
/// again after these many records in all, and had this epoch since.
///
/// No rule gives an order between the inputs of a join, so this is the order in which it
/// took them.
pub fn passed_on(model: &Script, again: &[(usize, u64)]) -> Vec<Got> {
    let mut taken: Vec<_> = model.received().iter().map(says).collect();
    let mut passed_on = Vec::new();
    for (records, epoch) in again.iter().rev() {
        passed_on.splice(..0, sent(*epoch, 1, taken.split_off(*records)));
    }
    passed_on.splice(..0, sent(FIRST, 1, taken));
    passed_on
}

/// The shop, in which `big-orders` counts the orders that it gets.
pub async fn counting(definition: &str) -> anyhow::Result<Flowing> {
    let scripts = Scripts::new();
    scripts.script("big-orders").keep(Keep::Count);
    Flowing::open(scripts, definition).await
}
