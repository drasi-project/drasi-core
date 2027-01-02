// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Section 3.1 of the page: what a host writes, and what the page says beside it.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use drasi_contracts::{contract::Loss, sync::MutexExt as _};
use drasi_lib::{
    application::{on_change, RowChange},
    definition::{GraphDefinition, GraphDefinitionExt},
    management::Request,
    status::{ChangeEnd, ComponentFilter, Flow, Persistence, Problem},
    Bootstrap, DrasiError, DrasiLib, Entry, Query,
};
use drasi_scripted_components::Scripts;
use drasi_test_graph::{prelude::*, WAIT};

use crate::{
    in_memory,
    kept_store::KeptStore,
    section_1::{AtLeast, Counter},
    with_the_plugins, Indexes, Plugins, WITHOUT_AN_ID,
};

/// The running example, as the file `orders.yaml` has it.
const SHOP: &str = "
version: 1
sources:
  orders: { kind: example.source/counter, config: { everyMs: 500 } }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total
    inputs: [orders]
";

/// The reactions of the running example, which are not in every example.
const EMAIL: &str = "
version: 1
reactions:
  email:
    kind: example.reaction/order-log
    config: { path: mails }
    inputs: [big-orders]
    bootstrap: none
";
const AUDIT: &str = "
version: 1
reactions:
  audit: { kind: example.reaction/order-log, config: { path: audit.log }, inputs: [orders] }
";

/// A row of `big-orders`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct Order {
    id: String,
    total: f64,
}

fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}

fn big(id: &str, total: f64) -> Order {
    let id = id.to_owned();
    Order { id, total }
}

fn read(text: &str) -> Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// `big-orders` passes on the big one of two orders, and it has its id and its total.
async fn big_orders_work(core: &DrasiLib) -> Result<()> {
    core.idle().await?;
    let orders = Scripts::of(core.id()).script("orders");
    orders.push("orders", order("1", 250)).await?;
    orders.push("orders", order("2", 20)).await?;
    core.idle().await?;
    let view = core.add_results_view("seen", ["big-orders"]).await?;
    assert_eq!(view.rows::<Order>().await?, [big("1", 250.0)]);
    let kind = kind_of(core, "seen").await?;
    assert_eq!(kind.as_deref(), Some("drasi.reaction/results-view"));
    Ok(())
}

async fn names(core: &DrasiLib) -> Result<Vec<String>> {
    let components = core.components(ComponentFilter::all()).await?;
    let mut names: Vec<_> = components.into_iter().map(|it| it.name).collect();
    names.sort();
    Ok(names)
}

/// The setting of `orders` that the entry in the configuration has.
fn every_ms(core: &DrasiLib) -> Result<Option<u64>> {
    let (_, entry) = core.component_entry("orders")?;
    let setting = entry.config.as_ref().and_then(|it| it.get("everyMs"));
    Ok(setting.and_then(|it| it.as_u64()))
}

async fn kind_of(core: &DrasiLib, name: &str) -> Result<Option<String>> {
    Ok(core.component(name).await?.kind)
}

/// The change of this revision is over, and this is its end.
async fn end_of(core: &DrasiLib, revision: u64) -> Result<ChangeEnd> {
    Ok(core.settled(revision).await?.ended)
}

// ---------------------------------------------------------------------
// Build.
// ---------------------------------------------------------------------

#[tokio::test]
async fn build_from_yaml() -> Result<()> {
    let _turn = WITHOUT_AN_ID.lock().await;
    let folder = format!("page-{}", std::process::id());
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder);
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("orders.yaml"), SHOP)?;
    // The page names the file without a folder.
    std::env::set_current_dir(&folder)?;
    let plugins = Plugins::for_a_memory_graph();

    let core = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_definition_file("orders.yaml")
        .build()
        .await?;
    core.start().await?;

    big_orders_work(&core).await?;
    core.shutdown().await.result?;
    std::fs::write(folder.join("orders.yaml"), WITH_THE_TYPES)?;
    with_the_types_of_section_1().await?;
    std::fs::remove_dir_all(&folder)?;
    Ok(())
}

const WITH_THE_TYPES: &str = "
version: 1
sources: { orders: { kind: example.source/counter, config: { everyMs: 1 } } }
continuousModels:
  big-orders:
    kind: example.continuous-model/at-least
    config: { property: total, min: 100 }
    inputs: [orders]
";

/// The example of section 1.12. The source sends an order of 10, of 20 and so on.
async fn with_the_types_of_section_1() -> Result<()> {
    // In a program. The same types.
    let core = DrasiLib::builder()
        .with_component::<Counter>()
        .with_component::<AtLeast>()
        .with_definition_file("orders.yaml")
        .build()
        .await?;
    let view = core.add_results_view("seen", ["big-orders"]).await?;
    core.start().await?;
    let mut changes = view.changes::<serde_json::Value>();
    while let Some(change) = changes.next().await {
        if let RowChange::Added(order) = change? {
            assert!(order["total"].as_u64() >= Some(100), "{order}");
            break;
        }
    }
    core.shutdown().await.result?;
    Ok(())
}

#[rustfmt::skip] // as the page has it
async fn built_in_code(plugins: Plugins, store: Indexes) -> Result<DrasiLib> {
    let core = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_definition_yaml("version: 1\nstateStores: { disk: { kind: drasi.state-store/application } }")
        .with_source("orders", Entry::kind("example.source/counter").setting("everyMs", 500))
        .with_continuous_model(
            "big-orders",
            Query::cypher("MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total")
                .input("orders")
                .state_store("disk"),
        )
        .with_state_store("disk", Arc::new(store))
        .build()
        .await?;
    core.start().await?;
    Ok(core)
}

#[tokio::test]
async fn build_in_code_with_a_query() -> Result<()> {
    let _turn = WITHOUT_AN_ID.lock().await;
    let core = built_in_code(Plugins::for_a_memory_graph(), Indexes).await?;
    big_orders_work(&core).await?;
    core.shutdown().await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// Change the graph.
// ---------------------------------------------------------------------

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn change_the_graph_best_effort() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let (core, definition) = (graph.core(), read(AUDIT)?);

    core.update_component("orders", |entry| entry.setting("everyMs", 200)).await?;
    core.apply(Request::merge(definition)).await?;

    graph.settled().await?;
    assert_eq!(every_ms(core)?, Some(200));
    assert_eq!(names(core).await?, ["audit", "big-orders", "orders"]);
    Ok(())
}

/// The table of the page: `orders`, `big-orders` and `email` are in the graph, and the
/// definition has only `audit`.
#[tokio::test]
async fn a_whole_definition_removes_what_it_does_not_name_and_a_merge_does_not() -> Result<()> {
    for is_whole in [true, false] {
        let graph = in_memory(SHOP).await?;
        let core = graph.core();
        core.apply(Request::merge(read(EMAIL)?)).await?;
        let request = || -> Result<Request> {
            Ok(match is_whole {
                true => read(AUDIT)?.into(),
                false => Request::merge(read(AUDIT)?),
            })
        };
        let removed: Vec<_> = core.preview(request()?).await?.loses;
        core.apply(request()?).await?;
        graph.settled().await?;
        let removed = removed.iter().map(|it| it.component.as_str());
        match is_whole {
            true => {
                assert_eq!(names(core).await?, ["audit"]);
                assert_eq!(
                    removed.collect::<Vec<_>>(),
                    ["big-orders", "email", "orders"]
                );
            }
            false => {
                assert_eq!(
                    names(core).await?,
                    ["audit", "big-orders", "email", "orders"]
                );
                assert_eq!(removed.count(), 0);
            }
        }
    }

    // An entry that is there gets the new entry as a whole, and only `remove` removes.
    let graph = in_memory(SHOP).await?;
    let core = graph.core();
    core.apply(Request::merge(read(AUDIT)?)).await?;
    let without_inputs = AUDIT.replace(", inputs: [orders]", "");
    let merge = Request::merge(read(&without_inputs)?).remove("big-orders");
    core.apply(merge).await?;
    graph.settled().await?;
    assert_eq!(names(core).await?, ["audit", "orders"]);
    assert_eq!(core.component_entry("audit")?.1.inputs, []);
    Ok(())
}

#[rustfmt::skip] // as the page has it
async fn in_one_step(core: &DrasiLib, definition: GraphDefinition) -> Result<u64> {
    let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;

    match core.settled(change.revision).await?.ended {
        ChangeEnd::Applied => println!("in use"),
        ChangeEnd::PutBack { revision, reason } => println!("back as before, at {revision}: {reason}"),
        ChangeEnd::Replaced { by } => println!("a later change took its place: {by}"),
    }
    Ok(change.revision)
}

#[tokio::test]
async fn change_the_graph_all_or_nothing() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();
    let faster = SHOP.replace("everyMs: 500", "everyMs: 200");
    let change = in_one_step(core, read(&faster)?).await?;
    assert_eq!(end_of(core, change).await?, ChangeEnd::Applied);

    graph
        .script("orders")
        .fail_next(Hook::Build, Error::permanent("no line"));
    let change = in_one_step(core, read(SHOP)?).await?;
    let end = end_of(core, change).await?;
    let ChangeEnd::PutBack { revision, reason } = end else {
        panic!("not put back: {end:?}");
    };
    assert_eq!(revision, change + 1);
    assert!(reason.to_string().contains("no line"), "{reason}");
    assert_eq!(every_ms(core)?, Some(200));
    Ok(())
}

/// `core.withdraw(change.revision).await?` puts an open change back, and returns the
/// revision that did it.
#[tokio::test]
async fn a_host_withdraws_an_open_change() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();
    // The change waits for a store that nobody declares.
    let waits = SHOP.replace("inputs: [orders]", "inputs: [orders]\n    stateStore: disk");
    let change = core.apply(read(&waits)?);
    let change = change.all_or_nothing(Duration::from_secs(60)).await?;
    let back = core.withdraw(change.revision).await?;
    let end = end_of(core, change.revision).await?;
    assert!(
        matches!(&end, ChangeEnd::PutBack { revision, .. } if *revision == back),
        "{end:?}"
    );
    assert_eq!(names(core).await?, ["big-orders", "orders"]);
    Ok(())
}

// ---------------------------------------------------------------------
// How a change stops what it stops.
// ---------------------------------------------------------------------

const WITH_A_SCRIPT: &str = "
version: 1
sources: { orders: { kind: example.source/counter } }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// `big-orders` works on order 3, and the orders 4 and 5 wait for it.
async fn works_on_order_3(graph: &TestGraph) -> Result<Gate> {
    let gate = graph.script("big-orders").hold_step();
    for id in ["3", "4", "5"] {
        graph
            .script("orders")
            .push("orders", order(id, 100))
            .await?;
    }
    gate.entered().await?;
    Ok(gate)
}

fn ids(graph: &TestGraph, reaction: &str) -> Vec<String> {
    let sent = graph.sent(reaction);
    sent.iter().map(|it| it.id().to_owned()).collect()
}

#[tokio::test]
async fn a_removal_finishes_its_work_first() -> Result<()> {
    let graph = in_memory(WITH_A_SCRIPT).await?;
    let core = graph.core();
    let gate = works_on_order_3(&graph).await?;
    core.remove_component("big-orders").await?; // it finishes 3, 4 and 5, and `email` gets every result
    gate.release();
    graph.settled().await?;
    assert_eq!(ids(&graph, "email"), ["3", "4", "5"]);
    Ok(())
}

#[tokio::test]
async fn a_removal_can_stop_at_once() -> Result<()> {
    let graph = in_memory(WITH_A_SCRIPT).await?;
    let core = graph.core();
    let _gate = works_on_order_3(&graph).await?;
    core.remove_component("big-orders").stop_at_once().await?; // both stop now: 3, 4 and 5 are lost, and the results on the way
    graph.settled().await?;
    assert_eq!(names(core).await?, ["email", "orders"]);
    assert_eq!(ids(&graph, "email"), [""; 0]);
    Ok(())
}

/// With a new object nothing is lost either way, and the new object does the step again that
/// `.stop_at_once()` cut.
#[tokio::test]
async fn a_new_object_loses_nothing() -> Result<()> {
    for at_once in [false, true] {
        let graph = in_memory(WITH_A_SCRIPT).await?;
        let gate = works_on_order_3(&graph).await?;
        let core = graph.core();
        let change = core.update_component("big-orders", |entry| entry.setting("keptSetting", 2));
        match at_once {
            true => drop(change.stop_at_once().await?),
            false => drop(change.await?),
        }
        if !at_once {
            gate.release();
        }
        graph.settled().await?;
        assert_eq!(ids(&graph, "email"), ["3", "4", "5"], "{at_once}");
        let steps = graph.script("big-orders").count(Hook::Step);
        assert_eq!(steps, 3 + usize::from(at_once));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// The data of the program.
// ---------------------------------------------------------------------

async fn reads_results(core: &DrasiLib) -> Result<Vec<Order>> {
    let big = core.add_results_view("dashboard", ["big-orders"]).await?;

    let now: Vec<Order> = big.rows().await?;
    let mut changes = big.changes::<Order>();
    while let Some(change) = changes.next().await {
        println!("{:?}", change?);
    }
    Ok(now)
}

#[tokio::test]
async fn read_results() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();
    let orders = graph.script("orders");
    orders.push("orders", order("1", 250)).await?;
    graph.settled().await?;
    let sends = async {
        let dashboard = loop {
            tokio::task::yield_now().await;
            if let Ok(dashboard) = core.results_view("dashboard") {
                break dashboard;
            }
        };
        dashboard.rows::<Order>().await?;
        let mut changes = dashboard.changes::<Order>();
        orders.push("orders", order("2", 300)).await?;
        let change = changes.next().await;
        graph.settled().await?;
        // The stream of the example ends with the instance.
        core.shutdown().await.result?;
        Ok::<_, Error>(change)
    };
    let (now, change) = tokio::join!(reads_results(core), sends);
    // Order 2 can be there already: it comes as soon as the view is open.
    assert!(now?.contains(&big("1", 250.0)));
    let change = change?;
    assert!(
        matches!(&change, Some(Ok(RowChange::Added(it))) if *it == big("2", 300.0)),
        "{change:?}"
    );
    Ok(())
}

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn send_changes_from_the_program() -> Result<()> {
    let graph = in_memory("version: 1").await?;
    let (core, order) = (graph.core(), Node::new("Order", "7").set("total", 150));

    core.add_source("orders", Entry::program_input()).await?;
    core.input("orders")?.send(Change::insert(order)).await?;     // accepted, or refused with the reason

    let kind = kind_of(core, "orders").await?;
    assert_eq!(kind.as_deref(), Some("drasi.source/application"));
    core.set_flow("orders", Flow::Off).await?;
    let refused = core.input("orders")?.send(Change::delete("7")).await;
    assert!(matches!(&refused, Err(PushError::SwitchedOff(_))), "{refused:?}");
    Ok(())
}

/// What the function of the program has sent.
static MAILS: Mutex<Vec<RowChange<Order>>> = Mutex::new(Vec::new());

async fn send_mail(change: RowChange<Order>) -> Result<()> {
    MAILS.lock_recover().push(change);
    Ok(())
}

/// It gets what comes after it, in both graphs. In the next process it goes on when the
/// builder gives its function again, and without that it waits and says so.
#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn run_a_function_of_the_program_for_each_change() -> Result<()> {
    let gives = Arc::new(Mutex::new(None));
    let given = gives.clone();
    let logged = format!("{SHOP}graph: {{ kind: logged, stateStore: disk }}\nstateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}\n");
    for (is_logged, setup) in [(false, in_memory(SHOP)), (true, with_the_plugins(logged))] {
        MAILS.lock_recover().clear();
        let given = given.clone();
        let setup = setup.with_host(move |builder| match given.lock_recover().take() {
            Some(mail) => builder.with_reaction("email", mail),
            None => builder,
        });
        let graph = setup.await?;
        let core = graph.core();
        graph.script("orders").push("orders", order("1", 250)).await?;
        graph.settled().await?;

        let mail = on_change(|change: RowChange<Order>| async move { send_mail(change).await })
            .input("big-orders")
            .bootstrap(Bootstrap::None);                              // no mail for the orders that are there already
        core.add_reaction("email", mail).await?;

        graph.settled().await?;
        graph.script("orders").push("orders", order("2", 300)).await?;
        graph.settled().await?;
        assert_eq!(*MAILS.lock_recover(), [RowChange::Added(big("2", 300.0))]);
        let kind = kind_of(core, "email").await?;
        assert_eq!(kind.as_deref(), Some("drasi.reaction/application"));
        if is_logged {
            // The next process has the entry, and no function.
            assert!(graph.restart().await.is_err());
            let [cause] = &graph.core().needs_fixing().await?[..] else {
                panic!("one cause");
            };
            assert_eq!((cause.component.as_str(), &cause.problem), ("email", &Problem::FunctionMissing));
            let mail = on_change(|change: RowChange<Order>| async move { send_mail(change).await });
            *gives.lock_recover() = Some(mail.input("big-orders").bootstrap(Bootstrap::None));
            graph.restart().await?;
            graph.script("orders").push("orders", order("3", 400)).await?;
            graph.settled().await?;
            assert_eq!(MAILS.lock_recover().last(), Some(&RowChange::Added(big("3", 400.0))));
        }
    }
    Ok(())
}

/// The three values are those of the definition.
#[tokio::test]
async fn bootstrap_has_three_values() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();
    let values = [
        (Bootstrap::Inputs, "inputs"),
        (Bootstrap::None, "none"),
        (
            Bootstrap::Provider("history".into()),
            "{ provider: history }",
        ),
    ];
    for (number, (value, written)) in values.into_iter().enumerate() {
        let name = format!("audit-{number}");
        let entry = Entry::kind("example.reaction/order-log").setting("path", "audit.log");
        let entry = entry.input("orders").bootstrap(value);
        core.add_reaction(&name, entry).await?;
        let with = format!("inputs: [orders], bootstrap: {written}");
        let definition = read(&AUDIT.replace("inputs: [orders]", &with))?;
        let (_, entry) = core.component_entry(&name)?;
        assert_eq!(entry.bootstrap, definition.reactions["audit"].bootstrap);
    }
    Ok(())
}

// ---------------------------------------------------------------------
// An object that the program built.
// ---------------------------------------------------------------------

/// What sends the mails, which only the program has.
type Client = Arc<Mutex<Vec<String>>>;

/// Sends the id of each big order.
pub struct Email {
    client: Client,
}

#[derive(Settings)]
pub struct EmailSettings {}

impl Email {
    fn new(client: Client) -> Self {
        Self { client }
    }

    fn with(_: EmailSettings, client: Client) -> Self {
        Self::new(client)
    }
}

#[component("example/email")]
impl Reaction for Email {
    type Settings = EmailSettings;

    fn ports(_: &EmailSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: EmailSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program has the client"))
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        for row in record.changes() {
            self.client.lock_recover().push(row.to::<Order>()?.id);
        }
        Ok(())
    }
}

/// An instance on a store that keeps its configuration refuses the object without the word,
/// and keeps nothing from it on. A logged graph refuses it with the word too.
#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn hand_over_an_object_that_the_program_built() -> Result<()> {
    let kept = KeptStore::default();
    let graph = in_memory(SHOP).with_host({
        let kept = kept.clone();
        move |builder| builder.with_configuration_store(Arc::new(kept.clone()))
    });
    let graph = graph.await?;
    let (core, client) = (graph.core(), Client::default());
    assert!(matches!(core.status().await?.persistence, Persistence::Kept));
    let without = Entry::object(Email::new(client.clone())).input("big-orders");
    let refused = core.add_reaction("email", without).await;
    assert!(matches!(&refused, Err(DrasiError::WouldEndPersistence { .. })), "{refused:?}");

    {
        let client = client.clone();
        let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
        core.add_reaction("email", email).ending_persistence().await?;
    }

    graph.settled().await?;
    assert!(matches!(core.status().await?.persistence, Persistence::Ended { .. }));
    graph.script("orders").push("orders", order("1", 250)).await?;
    graph.settled().await?;
    assert_eq!(*client.lock_recover(), ["1"]);

    let logged = format!("{SHOP}graph: {{ kind: logged, stateStore: disk }}\nstateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}\n");
    let logged = with_the_plugins(logged).await?;
    let email = Entry::object(Email::new(client)).input("big-orders");
    let refused = logged.core().add_reaction("email", email).ending_persistence().await;
    assert!(matches!(&refused, Err(DrasiError::Refused(_))), "{refused:?}");
    Ok(())
}

/// The same component with a way to build it: the configuration is kept, and a logged graph
/// takes it.
#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn give_drasilib_the_way_to_build_it() -> Result<()> {
    let client = Client::default();
    let sent = client.clone();
    let logged = format!(
        "{SHOP}reactions: {{ email: {{ kind: example.reaction/email, inputs: [big-orders] }} }}
graph: {{ kind: logged, stateStore: disk }}
stateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}
"
    );
    let graph = with_the_plugins(logged).with_host(move |builder| {
        let client = client.clone();
        builder
            .with_component_fn::<Email>(move |settings, _| Ok(Email::with(settings, client.clone())))
    });
    let graph = graph.await?;
    graph
        .script("orders")
        .push("orders", order("1", 250))
        .await?;
    graph.settled().await?;
    assert_eq!(*sent.lock_recover(), ["1"]);
    assert!(matches!(
        graph.core().status().await?.persistence,
        Persistence::Kept
    ));
    Ok(())
}

// ---------------------------------------------------------------------
// What the graph says.
// ---------------------------------------------------------------------

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn ask_what_needs_fixing_and_start_a_reader_that_was_too_slow() -> Result<()> {
    let small = SHOP.replace("everyMs: 500 } }", "everyMs: 500 }, ports: { orders: { buffer: 2 } } }");
    let graph = in_memory(small).await?;
    let core = graph.core();
    core.apply(Request::merge(read(AUDIT)?)).await?;
    graph.settled().await?;
    let gate = graph.script("audit").hold_step();
    for id in ["1", "2", "3", "4"] {
        graph.script("orders").push("orders", order(id, 10)).await?;
    }
    gate.release();
    graph.settled().await?;
    let causes = core.needs_fixing().await?;
    let said = causes.iter().map(|cause| format!("{}: {}. {}. Holds back {:?}", cause.component, cause.problem, cause.fix, cause.holds_back));
    assert_eq!(said.collect::<Vec<_>>(), ["audit: too slow to keep up with its input `orders`; a larger buffer (`sources.orders.ports.orders.buffer`) or a sender of its own gives it more room. start it. Holds back [\"audit\"]"]);

    for cause in core.needs_fixing().await? {
        println!("{}: {}. {}. Holds back {:?}", cause.component, cause.problem, cause.fix, cause.holds_back);
    }
    // audit: too slow to keep up with its input `orders`; a larger buffer (`sources.orders.ports.orders.buffer`) or a sender of its own gives it more room. start it. Holds back ["audit"]
    core.start_component("audit").await?;                         // it begins again, from all its inputs

    graph.settled().await?;
    assert!(core.needs_fixing().await?.is_empty());
    Ok(())
}

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn see_how_far_the_store_is_behind() -> Result<()> {
    let logged = format!("{SHOP}graph: {{ kind: logged, stateStore: disk, stepsBehind: 100 }}\nstateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}\n");
    for (is_logged, setup) in [(true, with_the_plugins(logged)), (false, in_memory(SHOP))] {
        let graph = setup.await?;
        let core = graph.core();

        match core.status().await?.steps_behind {
            Some(steps) => println!("disk has all but the last {steps} steps"),
            None => println!("{:?}", core.needs_fixing().await?),   // disk is not open: who waits for it, and why
        }

        assert_eq!(core.status().await?.steps_behind, is_logged.then_some(0));
    }
    Ok(())
}

/// No component fails. Each is Pending and names `disk`, and the graph goes on by itself when
/// `disk` takes its steps again.
#[tokio::test]
async fn a_store_that_takes_no_steps_fails_no_component() -> Result<()> {
    let logged = format!(
        "{SHOP}graph: {{ kind: logged, stateStore: disk }}
stateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}
"
    );
    let plugins = Plugins::that_keep_a_log();
    let graph = plugins.clone().graph(logged).await?;
    let (core, disk, orders) = (graph.core(), plugins.disk(), graph.script("orders"));
    disk.crash_at_write(1);
    let is_full = async {
        disk.wait_crash().await?;
        loop {
            let all = core.components(ComponentFilter::all()).await?;
            if all.iter().all(|it| it.state == LifecycleState::Pending) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(core.status().await?.steps_behind, None);
        let causes = core.needs_fixing().await?;
        let mut waiting: Vec<_> = causes.iter().map(|it| it.component.as_str()).collect();
        waiting.sort_unstable();
        assert_eq!(waiting, ["big-orders", "orders"]);
        for cause in &causes {
            let Problem::NeedNotMet { part, .. } = &cause.problem else {
                panic!("{cause:?}");
            };
            assert_eq!(part.as_deref(), Some("store `disk`"));
        }
        disk.restart();
        Ok::<_, Error>(())
    };
    let both = async { tokio::join!(orders.push("orders", order("1", 250)), is_full) };
    let (sent, is_full) = tokio::time::timeout(WAIT, both).await?;
    is_full?;
    core.idle().await?;
    if sent.is_err() {
        orders.push("orders", order("1", 250)).await?;
        core.idle().await?;
    }
    assert!(core.needs_fixing().await?.is_empty());
    assert_eq!(core.status().await?.steps_behind, Some(0));
    Ok(())
}

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn see_the_flow_at_a_component() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();

    let orders = core.component("orders").await?;
    println!("switch {:?}, late records {}", orders.flow, orders.late);
    for reader in orders.readers {
        println!("{} is {} behind, {:?}, slow: {}", reader.name, reader.behind, reader.activity, reader.slow);
    }

    let orders = core.component("orders").await?;
    assert_eq!((orders.flow, orders.late), (Flow::On, 0));
    let [big_orders] = &orders.readers[..] else {
        panic!("one reader: {:?}", orders.readers);
    };
    assert_eq!((big_orders.name.as_str(), big_orders.behind, big_orders.slow), ("big-orders", 0, false));
    Ok(())
}

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn save_a_snapshot_and_go_back_to_it() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();

    core.save_snapshot("before-sale").await?;
    core.apply_snapshot("before-sale").all_or_nothing(Duration::from_secs(60)).await?;

    core.remove_component("big-orders").await?;
    graph.settled().await?;
    let change = core.apply_snapshot("before-sale").all_or_nothing(Duration::from_secs(60)).await?;
    assert_eq!(end_of(core, change.revision).await?, ChangeEnd::Applied);
    assert_eq!(names(core).await?, ["big-orders", "orders"]);
    Ok(())
}

/// The switch is no revision. In the next process it is as the user left it, and a drain is
/// over, with the switch off.
#[tokio::test]
async fn stop_the_data_and_leave_the_component_running() -> Result<()> {
    let logged = format!(
        "{SHOP}graph: {{ kind: logged, stateStore: disk }}
stateStores: {{ disk: {{ kind: drasi.state-store/rocksdb }} }}
"
    );
    let graph = with_the_plugins(logged).await?;
    let core = graph.core();
    let revision = core.configuration()?.revision;

    core.set_flow("orders", Flow::Drain).await?; // or Flow::On, Flow::Off

    graph.settled().await?;
    let orders = core.component("orders").await?;
    assert_eq!(orders.state, LifecycleState::Running);
    assert_eq!(core.configuration()?.revision, revision);
    graph.restart().await?;
    let flow = graph.core().component("orders").await?.flow;
    assert_eq!(flow, Flow::Off);
    let big_orders = graph.core().component("big-orders").await?.flow;
    assert_eq!(big_orders, Flow::On);
    Ok(())
}

#[rustfmt::skip] // as the page has it
#[tokio::test]
async fn a_preview_says_what_a_removal_loses() -> Result<()> {
    let graph = in_memory(SHOP).await?;
    let core = graph.core();

    let preview = core.preview(Request::removal("big-orders")).await?;
    println!("{:?}", preview.loses);

    let [lost] = &preview.loses[..] else {
        panic!("one loss: {:?}", preview.loses);
    };
    assert_eq!((lost.component.as_str(), lost.loss), ("big-orders", Loss::Data));
    assert_eq!(names(core).await?, ["big-orders", "orders"]);
    Ok(())
}
