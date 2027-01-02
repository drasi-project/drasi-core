// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change of a component that has an index (C7, B7, G6 and UF2 of
//! `lib/spec/rules/computation-graph.md`, rules 20, 33, 40, 50, 54 to 58 and 61 of
//! `lib/spec/rules/drasilib-as-a-unit.md`), through the public API of DrasiLib only.
//!
//! The source `orders` feeds `big-orders`, and the reaction `email` records what it gets. In
//! the first tests `big-orders` is a real Continuous Query, and each reader loads what was
//! there before it. In the others it is [`Counted`], a small model with settings that keep its
//! data.
//!
//! An object asks for its index when it is built, and here that is before the change is
//! applied. `email` holds the change: with its `initialize` while it is prepared, and with its
//! `start` after the apply.
//!
//! The clock is paused with a store on disk too. It stands while the store works, so a disk
//! that is busy with other work makes no time limit end.

use std::{
    collections::BTreeMap,
    future::IntoFuture as _,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt as _};
use drasi_core::interface::IndexError;
use drasi_lib::{
    graph::LifecycleState,
    status::{ChangeEnd, ChangeStatus, PutBackReason},
    DrasiError, DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Hook, Script, Scripts};
use ordered_float::OrderedFloat;
use tokio::sync::Notify;

use super::{
    real_query::{builder, in_time, lines, order, push, waits},
    stores::{on_disk, owners, STORE},
    unit_change::{put_back, settled, withdraw, HOUR},
};
use crate::support::{
    scripted_instance::{entered, hooks, settle, state, yaml, STARTED},
    wait_status,
};

/// The rows of the orders above this total.
fn above(total: i64) -> String {
    format!("MATCH (o:Order) WHERE o.total > {total} RETURN o.id AS id, o.total AS total")
}

/// How many orders there are above this total. It is wrong for ever after an order that is
/// lost, and after one that is counted twice.
fn count_above(total: i64) -> String {
    format!("MATCH (o:Order) WHERE o.total > {total} RETURN count(o) AS orders")
}

/// The graph with this text of the query. `audit` has every order as it comes.
fn shop(query: &str) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{query}' }}
    inputs: [orders]
reactions:
  email: {{ kind: test.reaction/scripted, inputs: [big-orders] }}
  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }}
"
    )
}

/// `definition` in which `email` needs a new object, which keeps its data.
fn with_a_new_email(definition: &str) -> String {
    let email = "email: { kind: test.reaction/scripted, ";
    assert!(definition.contains(email));
    definition.replace(email, &format!("{email}config: {{ keptSetting: 2 }}, "))
}

/// `definition` without `big-orders` and `email`.
fn without_the_query(definition: &str) -> String {
    let query = definition.find("continuousModels:").expect("the query");
    let audit = definition.find("  audit:").expect("audit");
    format!(
        "{}reactions:\n{}",
        &definition[..query],
        &definition[audit..]
    )
}

/// `definition` without `orders`. What reads it waits.
fn without_orders(definition: &str) -> String {
    let orders = definition.find("sources:").expect("the source");
    let query = definition.find("continuousModels:").expect("the query");
    format!("{}{}", &definition[..orders], &definition[query..])
}

/// What the reaction got, in order: `+ {after}`, `{before} > {after}` and `- {before}`, and
/// `loads` before what it loaded.
fn told(reaction: &Script) -> Vec<String> {
    let records = reaction.records().into_iter();
    let loaded = records.flat_map(|it| vec![it.is_starting_data(); it.changes().len()]);
    let lines = lines(reaction).into_iter().zip(loaded);
    lines
        .map(|(line, loaded)| match loaded {
            true => format!("loads {line}"),
            false => line,
        })
        .collect()
}

/// A graph into which orders come while a host changes it.
struct Shop {
    scripts: Scripts,
    core: DrasiLib,
    orders: Vec<Change>,
}

impl Shop {
    async fn open(definition: &str) -> anyhow::Result<Self> {
        Self::with(definition, |builder| builder).await
    }

    async fn with(
        definition: &str,
        given: impl FnOnce(DrasiLibBuilder) -> DrasiLibBuilder,
    ) -> anyhow::Result<Self> {
        let scripts = Scripts::new();
        let core = builder(&scripts, definition).with_component::<Counted>();
        let core = given(core).build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        Ok(Self {
            scripts,
            core,
            orders: Vec::new(),
        })
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    /// This order comes, and `audit` has it. A reader that begins later loads it.
    async fn sells(&mut self, id: &str, total: i64) -> anyhow::Result<()> {
        let sold = Change::insert(order(id, total));
        let orders = self.script("orders");
        push(&orders, sold.clone()).await?;
        // On one thread nothing comes between the push and this.
        self.orders.push(sold);
        orders.present_state(self.orders.clone());
        waits(&self.script("audit"), self.orders.len()).await
    }

    /// The same when no change is open, up to the end of all work.
    async fn sells_and_rests(&mut self, id: &str, total: i64) -> anyhow::Result<()> {
        self.sells(id, total).await?;
        in_time("the order", self.core.idle()).await?;
        Ok(())
    }

    /// The host sends the whole definition as one all-or-nothing change.
    async fn change(&self, definition: &str, limit: Duration) -> anyhow::Result<u64> {
        let change = self.core.apply(yaml(definition)?).all_or_nothing(limit);
        let accepted = in_time("the request", change.into_future()).await?;
        Ok(accepted.revision)
    }

    /// The change is open, and a host reads nothing that needs fixing.
    async fn is_open(&self, revision: u64) -> anyhow::Result<()> {
        let now = self.core.configuration()?;
        let open = now.open_change().map(|open| open.revision);
        assert_eq!(open, Some(revision));
        assert_eq!(self.core.status().await?.change, ChangeStatus::Changing);
        assert_eq!(self.core.needs_fixing().await?, []);
        Ok(())
    }

    /// The change has this end, and then the graph is whole and has no more work.
    async fn ends(&self, revision: u64, end: &ChangeEnd) -> anyhow::Result<()> {
        assert_eq!(settled(&self.core, revision).await?.ended, *end);
        let now = self.core.configuration()?;
        assert!(now.open_change().is_none());
        assert_eq!(self.core.needs_fixing().await?, []);
        for component in &now.desired.topology.components {
            let name = component.name.as_str();
            let state = state(&self.core, name).await?;
            assert_eq!(state, LifecycleState::Running, "{name}");
        }
        in_time("the data", self.core.idle()).await?;
        Ok(())
    }

    /// The change is put back because `name` failed with this cause.
    async fn fails(&self, revision: u64, name: &str, why: &str) -> anyhow::Result<()> {
        let end = settled(&self.core, revision).await?.ended;
        let is_it = matches!(&end, ChangeEnd::PutBack { revision: back, reason }
            if *back == revision + 1 && matches!(reason, PutBackReason::Failed { component, cause }
                if component == name && cause.contains(why)));
        assert!(is_it, "{end:?}");
        self.ends(revision, &end).await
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

    /// The change to `after` is put back in this way, and this order comes. It comes while the
    /// change is open, when something holds that.
    async fn puts_back(
        &mut self,
        after: &str,
        way: Way,
        (id, total): (&str, i64),
    ) -> anyhow::Result<()> {
        let email = self.script("email");
        let (hook, limit) = match way {
            Way::Failure => {
                email.fail_next(Hook::Start, Error::permanent("no mail server"));
                let revision = self.change(after, HOUR).await?;
                self.fails(revision, "email", "no mail server").await?;
                return self.sells_and_rests(id, total).await;
            }
            Way::BeforeTheApply => (Hook::Initialize, HOUR),
            Way::AfterTheApply => (Hook::Start, HOUR),
            Way::TimeLimit => (Hook::Start, Duration::from_secs(10)),
        };
        let held = email.hold(hook);
        let revision = self.change(after, limit).await?;
        entered(&held).await?;
        self.sells(id, total).await?;
        self.is_open(revision).await?;
        let reason = match way {
            Way::TimeLimit => {
                self.goes_back(revision).await;
                PutBackReason::TimeLimit
            }
            _ => {
                withdraw(&self.core, revision).await?;
                PutBackReason::Withdrawn
            }
        };
        held.release();
        self.ends(revision, &put_back(revision + 1, reason)).await
    }

    async fn shut_down(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }
}

/// How a change is put back.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// `email` does not start after the apply.
    Failure,
    /// The host withdraws it, while it is prepared or later.
    BeforeTheApply,
    AfterTheApply,
    TimeLimit,
}

// ---------------------------------------------------------------------
// The change is applied.
// ---------------------------------------------------------------------

/// Three orders come before the change to `text`, and two after it. Returns what `email` got.
async fn another_text(text: &str) -> anyhow::Result<Vec<String>> {
    let mut shop = Shop::open(&shop(&above(100))).await?;
    for (id, total) in [("7", 50), ("8", 150), ("9", 1500)] {
        shop.sells_and_rests(id, total).await?;
    }
    let email = shop.script("email");
    let before = [r#"+ {"id":"8","total":150}"#, r#"+ {"id":"9","total":1500}"#];
    assert_eq!(told(&email), before);

    let revision = shop.change(&self::shop(text), HOUR).await?;
    shop.ends(revision, &ChangeEnd::Applied).await?;
    for (id, total) in [("10", 500), ("11", 2000)] {
        shop.sells_and_rests(id, total).await?;
    }
    // A reader keeps its object when its sender begins again.
    assert_eq!(hooks(&email), STARTED);
    let mut told = told(&email);
    let since = told.split_off(2);
    assert_eq!(told, before);
    shop.shut_down().await?;
    Ok(since)
}

/// B7, G6: the query begins again with its new text, and `email` behind it. So `email` has what
/// the new text gives for every order, each once.
#[tokio::test(start_paused = true)]
async fn u5_b7_a_query_gets_another_text() -> anyhow::Result<()> {
    let got = another_text(&above(1000)).await?;
    let expected = [r#"loads + {"id":"9","total":1500}"#, r#"+ {"id":"11","total":2000}"#];
    assert_eq!(got, expected);
    Ok(())
}

/// The same with other columns, so that the OUT port of the query is another one.
#[tokio::test(start_paused = true)]
async fn u5_b7_a_query_gets_a_text_with_other_columns() -> anyhow::Result<()> {
    let got = another_text("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id").await?;
    assert_eq!(got, [r#"loads + {"id":"9"}"#, r#"+ {"id":"11"}"#]);
    Ok(())
}

/// The new text reads the past, so the query has an archive from then on.
#[tokio::test(start_paused = true)]
async fn u5_c7_a_query_gets_a_text_over_the_past() -> anyhow::Result<()> {
    let past = "size(drasi.getVersionsByTimeRange(o, 0, 9999999999999)) AS versions";
    let text = format!("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, {past}");
    let expected = [r#"loads + {"id":"9","versions":1}"#, r#"+ {"id":"11","versions":1}"#];
    assert_eq!(another_text(&text).await?, expected);
    Ok(())
}

/// Rule 57: the change adds the query, and the reaction that reads it.
#[tokio::test(start_paused = true)]
async fn u5_a_query_is_added_with_its_reader() -> anyhow::Result<()> {
    let after = shop(&above(100));
    let mut shop = Shop::open(&without_the_query(&after)).await?;
    shop.sells_and_rests("7", 50).await?;
    shop.sells_and_rests("8", 150).await?;
    let email = shop.script("email");
    let prepared = email.hold(Hook::Initialize);
    let revision = shop.change(&after, HOUR).await?;
    entered(&prepared).await?;
    shop.sells("9", 200).await?;
    shop.is_open(revision).await?;
    wait_status(&shop.core, "big-orders", LifecycleState::Pending).await;
    prepared.release();
    shop.ends(revision, &ChangeEnd::Applied).await?;
    shop.sells_and_rests("10", 300).await?;
    let mut told = told(&email);
    assert_eq!(told.pop().as_deref(), Some(r#"+ {"id":"10","total":300}"#));
    told.sort();
    let loaded = [r#"loads + {"id":"8","total":150}"#, r#"loads + {"id":"9","total":200}"#];
    assert_eq!(told, loaded);
    shop.shut_down().await
}

// ---------------------------------------------------------------------
// The change is put back.
// ---------------------------------------------------------------------

/// The texts that the query gets in the place of [`count_above`]: one with the same columns,
/// and one with other ones.
fn other_texts() -> [String; 2] {
    let count = count_above(1000);
    let more = count.replace("AS orders", "AS orders, sum(o.total) AS total");
    [count, more]
}

/// Two orders have come. The query counts one of them, and each that comes later.
async fn counting(definition: &str) -> anyhow::Result<Shop> {
    let mut shop = Shop::open(definition).await?;
    shop.sells_and_rests("7", 50).await?;
    shop.sells_and_rests("8", 150).await?;
    Ok(shop)
}

/// The query from before is at work again and has counted this many orders: `email` has loaded
/// that, or has heard of each, and hears of each order from now on.
async fn counts_on(mut shop: Shop, orders: usize) -> anyhow::Result<()> {
    let email = shop.script("email");
    let count = |orders: usize| format!(r#"{{"orders":{orders}}}"#);
    let last = told(&email).pop().expect("a count");
    assert!(last.ends_with(&count(orders)), "{last}");
    let before = told(&email).len();
    shop.sells_and_rests("20", 300).await?;
    shop.sells_and_rests("21", 400).await?;
    let more = |orders| format!("{} > {}", count(orders), count(orders + 1));
    assert_eq!(told(&email)[before..], [more(orders), more(orders + 1)]);
    shop.shut_down().await
}

/// Rules 54, 55 and 61, UF2: the data was lost in the switch, so the query begins again with
/// its old object too, and `email` behind it. It counts every order once.
#[tokio::test(start_paused = true)]
async fn u5_uf2_a_query_that_comes_back_counts_every_order_once() -> anyhow::Result<()> {
    for text in other_texts() {
        for way in [Way::Failure, Way::AfterTheApply, Way::TimeLimit] {
            let mut shop = counting(&shop(&count_above(100))).await?;
            let after = with_a_new_email(&self::shop(&text));
            shop.puts_back(&after, way, ("9", 1500)).await?;
            counts_on(shop, 2).await?;
        }
    }
    Ok(())
}

/// Rule 58, UF3: the change is withdrawn before its apply, so the query has noticed nothing, and
/// no reader of it loads again.
#[tokio::test(start_paused = true)]
async fn u5_uf3_a_query_notices_nothing_of_a_change_before_its_apply() -> anyhow::Result<()> {
    for text in other_texts() {
        let mut shop = counting(&shop(&count_above(100))).await?;
        let after = with_a_new_email(&self::shop(&text));
        shop.puts_back(&after, Way::BeforeTheApply, ("9", 1500))
            .await?;
        let email = shop.script("email");
        let expected = [r#"+ {"orders":1}"#, r#"{"orders":1} > {"orders":2}"#];
        assert_eq!(told(&email), expected);
        counts_on(shop, 2).await?;
    }
    Ok(())
}

/// Rule 57: a query that the change adds goes again with it, and nobody else notices.
#[tokio::test(start_paused = true)]
async fn u5_an_added_query_goes_when_its_change_is_put_back() -> anyhow::Result<()> {
    let after = shop(&count_above(100));
    for way in [Way::Failure, Way::BeforeTheApply, Way::AfterTheApply, Way::TimeLimit] {
        let mut shop = Shop::open(&without_the_query(&after)).await?;
        shop.sells_and_rests("7", 150).await?;
        shop.puts_back(&after, way, ("8", 1500)).await?;
        for name in ["big-orders", "email"] {
            let gone = shop.core.component(name).await;
            let gone = matches!(gone, Err(DrasiError::NotFound { .. }));
            assert!(gone, "{name}: {way:?}");
        }
        assert_eq!(hooks(&shop.script("audit")), STARTED, "{way:?}");
        // The same change can be applied after that.
        let revision = shop.change(&after, HOUR).await?;
        shop.ends(revision, &ChangeEnd::Applied).await?;
        counts_on(shop, 2).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// A text that the query cannot run.
// ---------------------------------------------------------------------

/// Rule 7: the request is refused at the text. No change is open, and the query has noticed
/// nothing.
#[tokio::test(start_paused = true)]
async fn u5_a_text_with_a_fault_is_refused_at_its_place() -> anyhow::Result<()> {
    let mut shop = counting(&shop(&count_above(100))).await?;
    let revision = shop.core.configuration()?.revision;
    let error = shop.change(&self::shop("MATCH (o:Order"), HOUR).await;
    let error = error.expect_err("a refusal").downcast::<DrasiError>()?;
    let DrasiError::Refused(refused) = error else {
        panic!("another refusal: {error}");
    };
    let places = refused.issues.iter().map(|it| it.location.as_str());
    let places: Vec<_> = places.collect();
    assert_eq!(places, ["continuousModels.big-orders.config.query"]);
    let now = shop.core.configuration()?;
    assert_eq!((now.revision, now.open_change()), (revision, None));
    assert_eq!(shop.core.needs_fixing().await?, []);
    shop.sells_and_rests("9", 200).await?;
    assert_eq!(told(&shop.script("email")).len(), 2);
    counts_on(shop, 2).await
}

// ---------------------------------------------------------------------
// Every component that has an index.
// ---------------------------------------------------------------------

/// Counts its orders in its index and in its state, and sends both counts with each order. They
/// are the same when its index has all data of the component, and no more.
struct Counted {
    instance: String,
    index: IndexHandle,
}

#[derive(Settings)]
struct CountedSettings {
    /// A new value needs a new object, which goes on with the data.
    #[setting(default = 1, keeps_data)]
    kept: u64,
    /// A new value makes the component begin again.
    #[setting(default = 1)]
    lost: u64,
    /// No object can be built.
    #[setting(default = false, keeps_data)]
    refuses: bool,
}

/// What a test sees of the objects of `big-orders` in its instance.
#[derive(Default)]
struct Objects {
    /// The index that each of them was built with.
    indexes: Vec<IndexHandle>,
    /// The next `stop` says that it is called, and then waits.
    stop: Option<Arc<[Notify; 2]>>,
}

static OBJECTS: Mutex<BTreeMap<String, Objects>> = Mutex::new(BTreeMap::new());

fn objects<T>(instance: &str, look: impl FnOnce(&mut Objects) -> T) -> T {
    let mut objects = OBJECTS.lock_recover();
    look(objects.entry(instance.to_owned()).or_default())
}

#[component("test/counted")]
impl ContinuousModel for Counted {
    type Settings = CountedSettings;

    fn ports(_: &CountedSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        Ok(())
    }

    fn build(settings: CountedSettings, build: &Build) -> Result<Self> {
        let index = build.index()?;
        if settings.refuses {
            return Err(Error::permanent("it cannot count so far"));
        }
        let instance = build.instance_id.to_string();
        objects(&instance, |it| it.indexes.push(index.clone()));
        Ok(Self { instance, index })
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        let (results, one) = (&self.index.results, OrderedFloat(1.0));
        results.increment_value_count(0, one, 1).await?;
        let index = results.get_value_count(0, one).await?;
        let state = step.state().get("count").await?.unwrap_or(0) + 1;
        step.state().put("count", state).await?;
        let count = Node::new("Count", "orders").set("index", index as i64);
        step.push("out", Change::insert(count.set("state", state)))?;
        Ok(())
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        if let Some(held) = objects(&self.instance, |it| it.stop.take()) {
            held[0].notify_one();
            held[1].notified().await;
        }
        Ok(())
    }
}

/// The graph with [`Counted`] in the place of the query, with these settings. Nobody loads.
fn counted(settings: &str, store: Option<&str>) -> String {
    let stored = store.map(|store| format!("stateStore: {store}, "));
    let stored = stored.unwrap_or_default();
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders: {{ kind: test.continuous-model/counted, {stored}config: {{ {settings} }},
    bootstrap: none, inputs: [orders] }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }}
{}",
        store.map_or("", |_| STORE)
    )
}

/// `definition` in which the OUT port of [`Counted`] has another size, so that its next object
/// has another place in the flow.
fn with_another_place(definition: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders] }\nreactions";
    assert!(definition.contains(inputs));
    let larger = format!("ports: {{ out: {{ buffer: 50 }} }}, {inputs}");
    definition.replace(inputs, &larger)
}

/// What `email` gets of these counts.
fn counts(counts: impl IntoIterator<Item = usize>) -> Vec<String> {
    let line = |count| format!(r#"+ {{"index":{count},"state":{count}}}"#);
    counts.into_iter().map(line).collect()
}

impl Shop {
    /// A graph in which `big-orders` has counted two orders, in memory or in a store in this
    /// folder.
    async fn counted(folder: Option<&Path>) -> anyhow::Result<Self> {
        let definition = counted("kept: 1", folder.map(|_| "disk"));
        let disk = folder.map(|folder| on_disk(folder, false)).transpose()?;
        let mut shop = Self::with(&definition, |builder| match disk {
            Some(disk) => builder.with_state_store("disk", disk),
            None => builder,
        })
        .await?;
        for id in ["1", "2"] {
            shop.sells_and_rests(id, 1).await?;
        }
        assert_eq!(told(&shop.script("email")), counts(1..=2));
        Ok(shop)
    }

    /// Two more orders come, and `email` got these counts in all.
    async fn ends_with(mut self, expected: Vec<String>) -> anyhow::Result<()> {
        for id in ["8", "9"] {
            self.sells_and_rests(id, 1).await?;
        }
        assert_eq!(told(&self.script("email")), expected);
        self.shut_down().await
    }

    fn objects<T>(&self, look: impl FnOnce(&mut Objects) -> T) -> T {
        objects(self.scripts.instance().as_str(), look)
    }

    /// The object that `big-orders` is to get is built, and no call of its index does anything.
    async fn refuses_the_new_index(&self) {
        let indexes = self.objects(|it| it.indexes.clone());
        let [old, new] = &indexes[..] else {
            panic!("two objects: {}", indexes.len());
        };
        let one = OrderedFloat(1.0);
        let counted = || async { old.results.get_value_count(0, one).await };
        let before = counted().await.expect("the count");
        let refused = [
            new.results.get_value_count(0, one).await.map(drop),
            new.results.increment_value_count(0, one, 7).await,
            new.elements.clear().await,
            new.elements.set_joins(&[]).await,
            new.delayed.peek_due_time().await.map(drop),
        ];
        for refused in refused {
            let error: IndexError = refused.expect_err("a refusal");
            let text = error.to_string();
            assert!(text.contains("the object is not in use yet"), "{text}");
        }
        assert_eq!(counted().await.expect("the count"), before);
    }
}

/// G6, UF2: the new object goes on with the data, so each order is counted once.
async fn goes_on_with_its_index(folder: Option<&Path>) -> anyhow::Result<()> {
    let shop = Shop::counted(folder).await?;
    let after = counted("kept: 2", folder.map(|_| "disk"));
    let revision = shop.change(&after, HOUR).await?;
    shop.ends(revision, &ChangeEnd::Applied).await?;
    assert_eq!(shop.objects(|it| it.indexes.len()), 2);
    shop.ends_with(counts(1..=4)).await
}

#[tokio::test(start_paused = true)]
async fn u5_uf2_a_component_goes_on_with_its_index_in_memory() -> anyhow::Result<()> {
    goes_on_with_its_index(None).await
}

#[tokio::test(start_paused = true)]
async fn u5_uf2_a_component_goes_on_with_its_index_on_disk() -> anyhow::Result<()> {
    goes_on_with_its_index(Some(tempfile::tempdir()?.path())).await
}

/// The first change gives the OUT port another size, so the component begins again with another
/// place in the flow, and that has an index of its own. The next change keeps the data of it.
#[tokio::test(start_paused = true)]
async fn u5_uf2_a_component_goes_on_with_the_index_of_its_last_change() -> anyhow::Result<()> {
    let mut shop = Shop::counted(None).await?;
    for (settings, id) in [("kept: 1", "3"), ("kept: 2", "4")] {
        let after = with_another_place(&counted(settings, None));
        let revision = shop.change(&after, HOUR).await?;
        shop.ends(revision, &ChangeEnd::Applied).await?;
        shop.sells_and_rests(id, 1).await?;
    }
    assert_eq!(shop.objects(|it| it.indexes.len()), 3);
    shop.ends_with([counts(1..=2), counts(1..=4)].concat())
        .await
}

/// G6, B6: it begins again with an empty index.
async fn begins_again_with_an_empty_index(folder: Option<&Path>) -> anyhow::Result<()> {
    let shop = Shop::counted(folder).await?;
    let after = counted("lost: 2", folder.map(|_| "disk"));
    let revision = shop.change(&after, HOUR).await?;
    shop.ends(revision, &ChangeEnd::Applied).await?;
    let expected = [counts(1..=2), counts(1..=2)].concat();
    shop.ends_with(expected).await
}

#[tokio::test(start_paused = true)]
async fn u5_g6_a_component_begins_again_with_an_empty_index_in_memory() -> anyhow::Result<()> {
    begins_again_with_an_empty_index(None).await
}

#[tokio::test(start_paused = true)]
async fn u5_g6_a_component_begins_again_with_an_empty_index_on_disk() -> anyhow::Result<()> {
    begins_again_with_an_empty_index(Some(tempfile::tempdir()?.path())).await
}

/// Rules 40 and 50, UF3: the new object cannot reach the index while its change is prepared, and
/// not after the apply as long as the old object stops.
#[tokio::test(start_paused = true)]
async fn u5_c7_an_object_cannot_reach_the_index_before_its_switch() -> anyhow::Result<()> {
    let mut shop = Shop::counted(None).await?;
    let email = shop.script("email");
    let prepared = email.hold(Hook::Initialize);
    let stop: Arc<[Notify; 2]> = Arc::default();
    shop.objects(|it| it.stop = Some(stop.clone()));
    let after = with_a_new_email(&counted("kept: 2", None));
    let revision = shop.change(&after, HOUR).await?;
    entered(&prepared).await?;
    shop.refuses_the_new_index().await;
    shop.sells("3", 1).await?;
    waits(&email, 3).await?;
    shop.is_open(revision).await?;
    prepared.release();
    in_time("the stop", stop[0].notified()).await;
    shop.refuses_the_new_index().await;
    stop[1].notify_one();
    shop.ends(revision, &ChangeEnd::Applied).await?;
    shop.ends_with(counts(1..=5)).await
}

/// Rules 54 and 61, UF2: the old object has its index again, with what the new one counted.
#[tokio::test(start_paused = true)]
async fn u5_uf2_an_object_that_comes_back_has_its_index_again() -> anyhow::Result<()> {
    let after = with_a_new_email(&counted("kept: 2", None));
    for way in [Way::Failure, Way::BeforeTheApply, Way::AfterTheApply, Way::TimeLimit] {
        let mut shop = Shop::counted(None).await?;
        shop.puts_back(&after, way, ("3", 1)).await?;
        shop.ends_with(counts(1..=5)).await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn u5_uf2_an_object_that_comes_back_has_its_index_on_disk_again() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let after = with_a_new_email(&counted("kept: 2", Some("disk")));
    let mut shop = Shop::counted(Some(folder.path())).await?;
    shop.puts_back(&after, Way::AfterTheApply, ("3", 1)).await?;
    shop.ends_with(counts(1..=5)).await
}

/// Rule 20: a build that fails puts the change back with its cause, and the object that works
/// has noticed nothing.
#[tokio::test(start_paused = true)]
async fn u5_an_object_that_cannot_be_built_puts_the_change_back() -> anyhow::Result<()> {
    let shop = Shop::counted(None).await?;
    let after = counted("kept: 2, refuses: true", None);
    let revision = shop.change(&after, HOUR).await?;
    let why = "it cannot count so far";
    shop.fails(revision, "big-orders", why).await?;
    assert_eq!(shop.objects(|it| it.indexes.len()), 1);
    shop.ends_with(counts(1..=4)).await
}

/// Rules 20 and 33: a query waits for `orders`, and the change that adds it cannot build it.
#[tokio::test(start_paused = true)]
async fn u5_a_sender_that_the_change_adds_and_cannot_build_puts_it_back() -> anyhow::Result<()> {
    let after = shop(&above(100));
    let shop = Shop::open(&without_orders(&after)).await?;
    shop.script("orders").panic_next(Hook::Initialize);
    let revision = shop.change(&after, HOUR).await?;
    let ended = settled(&shop.core, revision).await?.ended;
    let is_it = matches!(&ended, ChangeEnd::PutBack { revision: back, reason }
        if *back == revision + 1 && matches!(reason, PutBackReason::Failed { component, .. }
            if component == "orders"));
    assert!(is_it, "{ended:?}");
    shop.shut_down().await
}

/// Rules 55 and 58: the change before this one has added `orders`, and the graph still builds it.
/// That it fails now is no failure of this change, which only names it.
#[tokio::test(start_paused = true)]
async fn u5_a_sender_that_an_earlier_change_cannot_build_puts_nothing_back() -> anyhow::Result<()> {
    let before = shop(&above(100));
    let shop = Shop::open(&without_orders(&before)).await?;
    let (orders, email) = (shop.script("orders"), shop.script("email"));
    let is_too_long = orders.hold(Hook::Initialize);
    let earlier = shop.core.apply(yaml(&before)?).await?.revision;
    entered(&is_too_long).await?;
    // So its time limit ends before the one of `email`.
    tokio::time::advance(Duration::from_secs(1)).await;

    let prepared = email.hold(Hook::Initialize);
    let revision = shop.change(&with_a_new_email(&before), HOUR).await?;
    entered(&prepared).await?;
    assert_eq!(revision, earlier + 1);
    wait_status(&shop.core, "orders", LifecycleState::CreationFailed).await;
    prepared.release();
    let told = settled(&shop.core, revision).await?;
    assert_eq!(told.ended, ChangeEnd::Applied);
    let failed: Vec<&str> = told.needs_fixing.iter().map(|it| &*it.component).collect();
    assert_eq!(failed, ["orders"]);
    shop.shut_down().await
}

// ---------------------------------------------------------------------
// What is left in a store on disk (P10).
// ---------------------------------------------------------------------

/// Rule 57: the change adds `big-orders` with a store on disk, and is put back. Nothing of it is
/// in the store.
#[tokio::test(start_paused = true)]
async fn u5_p10_an_added_component_that_goes_leaves_nothing_on_disk() -> anyhow::Result<()> {
    let after = counted("kept: 1", Some("disk"));
    for way in [Way::BeforeTheApply, Way::AfterTheApply] {
        let folder = tempfile::tempdir()?;
        let disk = on_disk(folder.path(), false)?;
        let given = disk.clone();
        let before = without_the_query(&after);
        let mut shop = Shop::with(&before, |it| it.with_state_store("disk", given)).await?;
        shop.puts_back(&after, way, ("1", 1)).await?;
        assert_eq!(owners(&*disk).await?, 0, "{way:?}");
        shop.shut_down().await?;
    }
    Ok(())
}

/// Rule 61: the change moves `big-orders` to the store `past` and to another place in the flow,
/// and is put back. The component begins again in its own store, and nothing of it is in the
/// other one.
#[tokio::test(start_paused = true)]
async fn u5_p10_a_component_that_comes_back_leaves_nothing_in_the_other_store() -> anyhow::Result<()>
{
    let folder = tempfile::tempdir()?;
    let disk = on_disk(&folder.path().join("disk"), false)?;
    let past = on_disk(&folder.path().join("past"), false)?;
    let given = (disk.clone(), past.clone());
    let both = STORE.replace(
        "{ disk:",
        "{ past: { kind: drasi.state-store/application }, disk:",
    );
    let in_store = |store| counted("kept: 1", Some(store)).replace(STORE, &both);
    let mut shop = Shop::with(&in_store("disk"), |builder| {
        let builder = builder.with_state_store("disk", given.0);
        builder.with_state_store("past", given.1)
    })
    .await?;
    shop.sells_and_rests("1", 1).await?;
    shop.sells_and_rests("2", 1).await?;
    let after = with_a_new_email(&with_another_place(&in_store("past")));
    shop.puts_back(&after, Way::AfterTheApply, ("3", 1)).await?;
    assert_eq!((owners(&*disk).await?, owners(&*past).await?), (1, 0));
    // Nobody loads, so order 3 is lost to the object that came back.
    shop.sells_and_rests("4", 1).await?;
    let last = told(&shop.script("email")).pop();
    assert_eq!(last, counts(1..=1).pop());
    shop.shut_down().await
}

// ---------------------------------------------------------------------
// Best effort: the same holds for a component whose new object takes its place.
// ---------------------------------------------------------------------

/// G6, rules 40 and 50: the new object cannot reach the index before the switch, and has it with
/// its data after that.
#[tokio::test(start_paused = true)]
async fn u6_g6_a_best_effort_change_keeps_an_index_in_memory() -> anyhow::Result<()> {
    let shop = Shop::counted(None).await?;
    let stop: Arc<[Notify; 2]> = Arc::default();
    shop.objects(|it| it.stop = Some(stop.clone()));
    shop.core.apply(yaml(&counted("kept: 2", None))?).await?;
    in_time("the stop", stop[0].notified()).await;
    shop.refuses_the_new_index().await;
    stop[1].notify_one();
    settle(&shop.core).await?;
    shop.ends_with(counts(1..=4)).await
}
