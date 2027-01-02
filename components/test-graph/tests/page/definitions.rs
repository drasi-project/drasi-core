// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Section 4 of the page: the definitions, and what the page says beside them.
//!
//! An example of the page that is a part of a definition gets what it lacks here, with
//! [`str::replace`].

use std::sync::Arc;

use drasi_contracts::contract::Loss;
use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    management::Request,
    DrasiLib,
};
use drasi_scripted_components::With;
use drasi_test_graph::{prelude::*, Setup};
use serde_json::Value as Json;

use crate::{in_memory, kept_store::KeptStore, with_the_plugins, Plugins, TOKEN, WITHOUT_AN_ID};

/// 4.1: one complete graph.
const COMPLETE: &str = r#"
version: 1
graph: { kind: logged, stateStore: disk, stepsBehind: 100 }

stateStores:
  disk:
    kind: drasi.state-store/rocksdb
    config: { path: /data/orders }

sources:
  orders:
    kind: example.source/counter
    config: { everyMs: 500 }
    ports:
      orders: { buffer: 5000 }

bootstrapProviders:
  history:
    kind: example.bootstrap-provider/order-file
    config: { path: /data/history.csv }

continuousModels:
  big-orders:                        # a query keeps its rows, so what `history` gives is not lost
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total
      result: { label: BigOrder }
    inputs: [orders]
    bootstrap: { provider: history }

  rush-orders:
    kind: example.continuous-model/at-least
    config: { property: priority, min: 2 }
    inputs: [orders]

  all-orders:                        # starts with the rows of `big-orders`. `rush-orders` gives no present state (1.2).
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:BigOrder|Order) RETURN coalesce(o.id, elementId(o)) AS id, o.total AS total
    inputs: [big-orders, rush-orders]
    reorderWindowMs: 200

reactions:
  audit:
    kind: example.reaction/order-log
    config: { path: /data/audit.log }
    inputs: [orders]

  email:
    kind: example.reaction/webhook
    config: { url: "https://mail.example/send", token: "${secret:MAIL_TOKEN}" }
    inputs: [big-orders]
    bootstrap: none

secretStores:
  files:
    kind: drasi.secret-store/file
    config: { path: /etc/orders/secrets.json }
"#;

/// 4.2: memory or logged.
const MEMORY: &str = r"
graph: { kind: memory }                                       # the default
";

const LOGGED: &str = r"
graph: { kind: logged, stateStore: disk, stepsBehind: 0 }     # every step is stored as it happens
";

/// 4.2: a component of a memory graph with a store of its own.
const OWN_STORE: &str = r"
continuousModels:
  big-orders: { stateStore: disk }
";

/// 4.3: the three ways to start.
const FROM_INPUTS: &str = r"
bootstrap: inputs                    # the default: the present state of each input
";

const FROM_NOTHING: &str = r"
bootstrap: none                      # empty, and only what comes from now on
";

const FROM_A_PROVIDER: &str = r"
bootstrap: { provider: history }     # a named provider, asked once for each IN port
";

/// 4.4: ports and the join.
const PORTS: &str = r"
sources:
  orders:
    ports:
      orders:                        # an OUT port
        buffer: 5000                 # records
        transforms:
          - { kind: relabel, config: { labelMappings: { purchase: Order } } }
        schema:
          nodes:
            - label: Order
              properties: [{ name: total, dataType: float }, { name: placed, dataType: timestamp }]
          relations:
            - { label: PLACED_BY, from: Order, to: Customer }

continuousModels:
  big-orders:
    inputs: [orders]
    ports:
      in:                            # an IN port
        transforms:
          - { kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }

  all-orders:
    inputs: [big-orders, rush-orders]
    reorderWindowMs: 200             # how long the join waits for the sender that lags, to keep the order of time
";

/// 4.4: the defaults of the whole graph, and the limits of the instance.
const DEFAULTS: &str = r"
defaults: { stateStore: disk, autoStart: true, buffer: 1000, reorderWindowMs: 0 }
instance: { retryLimit: 5, changeTimeLimitMs: 60000 }
";

/// 4.5: a connection.
const ONE_INPUT: &str = r"
inputs: [orders]                                   # the only OUT port of `orders`, to the only IN port
";

const NAMED_PORTS: &str = r"
inputs:
  - { from: shop, port: orders, toPort: orders }   # with several ports, each is named
  - { from: bank, port: payments, toPort: payments }
";

/// 4.7: the settings of a query.
const QUERY: &str = r"
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: >-                      # the only setting without a default
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer) WHERE o.total >= 100
        RETURN elementId(o) AS id, o.total AS total, c.name AS customer
      language: cypher               # or gql. Default: cypher
      joins:                         # Default: []
        - id: PLACED_BY              # the relation in the text
          keys:                      # it is there when these two are equal
            - { label: Order, property: customer }
            - { label: Customer, property: id }
      labels:                        # what a bootstrap provider is asked for, by IN port. Default: {}, the labels of the text
        customers: [Customer]
      result:
        label: BigOrder              # the label of its rows. Default: Result
    inputs: [orders, customers]
";

/// 4.7: a further query.
const HUGE_ORDERS: &str = r"
  huge-orders:
    kind: drasi.continuous-model/query
    config:
      query: MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id
    inputs: [big-orders]
";

fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}

/// A definition that has this as its `graph`, the sources `orders` and `customers`, the
/// query `big-orders` with `own` in its entry, and `email`.
fn shop(first: &str, own: &str) -> String {
    let text = "
version: 1
FIRST
stateStores: { disk: { kind: drasi.state-store/rocksdb } }
sources:
  orders: { kind: test.source/scripted }
  customers: { kind: test.source/scripted }
bootstrapProviders:
  history: { kind: example.bootstrap-provider/order-file, config: { path: history.csv } }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total
      labels: { customers: [Customer] }
    inputs: [orders, customers]
    OWN
reactions:
  email: { kind: test.reaction/scripted, inputs: [big-orders] }
";
    text.replace("FIRST", first.trim())
        .replace("OWN", own.trim())
}

/// The rows that a component has passed on, in the order of their text.
async fn rows(graph: &TestGraph, of: &str) -> Result<Vec<Json>> {
    let core = graph.core();
    let name = format!("rows-of-{of}");
    let view = match core.results_view(&name) {
        Ok(view) => view,
        Err(_) => core.add_results_view(&name, [of]).await?,
    };
    graph.settled().await?;
    let mut rows = view.rows::<Json>().await?;
    rows.sort_by_key(Json::to_string);
    Ok(rows)
}

/// The rows that a reaction has got.
fn sent(graph: &TestGraph, reaction: &str) -> Result<Vec<Json>> {
    graph.sent(reaction).iter().map(Change::to).collect()
}

fn ids(rows: &[Json]) -> Vec<&str> {
    rows.iter().filter_map(|row| row["id"].as_str()).collect()
}

/// The definition is refused, at this place and with these words.
async fn refused(definition: &str, place: &str, words: &str) {
    let error = match with_the_plugins(definition).await {
        Ok(_) => panic!("taken, with {place}: {definition}"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains(&format!("{place}: ")), "{place}: {error}");
    assert!(error.contains(words), "{words}: {error}");
}

/// What a component waits for, in the words of `needs_fixing`.
async fn waits_for(setup: Setup, component: &str) -> Result<String> {
    let graph = setup.not_started().await?;
    graph.core().start().await?;
    graph.core().idle().await?;
    let causes = graph.core().needs_fixing().await?;
    let cause = causes.iter().find(|cause| cause.component == component);
    Ok(cause
        .map(|cause| cause.problem.to_string())
        .unwrap_or_default())
}

// ---------------------------------------------------------------------
// 4.1
// ---------------------------------------------------------------------

#[tokio::test]
async fn one_complete_graph() -> Result<()> {
    let graph = with_the_plugins(COMPLETE).not_started().await?;
    let history = graph.script("history");
    history.provide([order("1", 250)]);
    graph.start().await?;
    graph.settled().await?;
    assert_eq!(graph.core().status().await?.steps_behind, Some(0));
    // `all-orders` starts with the rows of `big-orders`, and only that one asks `history`.
    assert_eq!(history.count(Hook::Provide), 1);
    assert_eq!(
        rows(&graph, "all-orders").await?,
        [json!({ "id": "1", "total": 250 })]
    );

    let orders = graph.script("orders");
    for (id, total, priority) in [("2", 300, 1), ("3", 20, 3), ("4", 500, 3)] {
        let order = Node::new("Order", id)
            .set("total", total)
            .set("priority", priority);
        orders.push("orders", Change::insert(order)).await?;
    }
    graph.settled().await?;
    graph.advance(Duration::from_millis(200)).await?;
    // Order 4 comes through both models, and order 3 has its id from `elementId`.
    assert_eq!(
        ids(&rows(&graph, "all-orders").await?),
        ["1", "2", "3", "4", "4"]
    );
    let logged: Vec<_> = graph
        .sent("audit")
        .iter()
        .map(|it| it.id().to_owned())
        .collect();
    assert_eq!(logged, ["2", "3", "4"]);
    let sent = sent(&graph, "email")?;
    assert_eq!(ids(&sent), ["2", "4"]);

    // `email` has the token out of the secret store.
    let calls = graph.script("email").calls();
    let built = calls.iter().find_map(|call| match &call.with {
        With::Build { settings, .. } => settings.password.clone(),
        _ => None,
    });
    assert_eq!(built.as_ref().map(Secret::reveal), Some(TOKEN));
    Ok(())
}

/// Before `rush-orders`, which keeps no state, the data of `history` would go nowhere.
#[tokio::test]
async fn starting_data_goes_nowhere_before_a_model_that_keeps_nothing() -> Result<()> {
    let at_the_rush = COMPLETE.replace(
        "config: { property: priority, min: 2 }",
        "config: { property: priority, min: 2 }\n    bootstrap: { provider: history }",
    );
    let graph = with_the_plugins(at_the_rush).not_started().await?;
    let history = graph.script("history");
    let rush = Node::new("Order", "1").set("total", 20).set("priority", 3);
    history.provide([Change::insert(rush)]);
    graph.start().await?;
    assert_eq!(history.count(Hook::Provide), 2);
    assert_eq!(rows(&graph, "rush-orders").await?, [] as [Json; 0]);
    assert_eq!(rows(&graph, "all-orders").await?, [] as [Json; 0]);
    Ok(())
}

// ---------------------------------------------------------------------
// 4.2
// ---------------------------------------------------------------------

/// Without `graph` it is a memory graph, and without `stepsBehind` it is 0.
#[tokio::test]
async fn memory_or_logged() -> Result<()> {
    for graph in [MEMORY, ""] {
        let graph = with_the_plugins(shop(graph, "")).await?;
        graph.send("orders", order("1", 250)).await?;
        graph.settled().await?;
        assert_eq!(ids(&sent(&graph, "email")?), ["1"]);
        assert_eq!(graph.core().status().await?.steps_behind, None);
    }
    for graph in [LOGGED, &LOGGED.replace(", stepsBehind: 0", "")] {
        let plugins = Plugins::that_keep_a_log();
        let graph = plugins.clone().graph(shop(graph, "")).await?;
        // Every step is stored before its data goes on.
        let gate = plugins.disk().hold_write();
        let stored = async {
            gate.entered().await?;
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert!(graph.sent("email").is_empty());
            gate.release();
            Ok::<_, Error>(())
        };
        tokio::try_join!(graph.send("orders", order("1", 250)), stored)?;
        graph.settled().await?;
        assert_eq!(ids(&sent(&graph, "email")?), ["1"]);
        assert_eq!(graph.core().status().await?.steps_behind, Some(0));
    }
    Ok(())
}

#[tokio::test]
async fn what_graph_refuses() {
    let isolated = shop(LOGGED, "isolation: group");
    for (graph, own, place, words) in [
        (
            "graph: { kind: logged }",
            "",
            "graph.stateStore",
            "needs `stateStore`",
        ),
        (
            "graph: { kind: memory, stateStore: disk }",
            "",
            "graph.stateStore",
            "memory graph",
        ),
        (
            "graph: { kind: memory, stepsBehind: 0 }",
            "",
            "graph.stepsBehind",
            "memory graph",
        ),
        (
            r#"graph: { kind: logged, stateStore: "${env:HOME}" }"#,
            "",
            "graph.stateStore",
            "takes no reference",
        ),
        (
            LOGGED,
            "stateStore: disk",
            "continuousModels.big-orders.stateStore",
            "take it out",
        ),
        (
            &format!("{}\ndefaults: {{ stateStore: disk }}", LOGGED.trim()),
            "",
            "defaults.stateStore",
            "take it out",
        ),
    ] {
        refused(&shop(graph, own), place, words).await;
    }
    refused(
        &isolated,
        "continuousModels.big-orders.isolation",
        "one process",
    )
    .await;
}

/// The first definition of an instance chooses the graph, and a request for all or nothing
/// cannot bring a logged one.
#[tokio::test]
async fn the_first_definition_chooses_the_graph() -> Result<()> {
    let _turn = WITHOUT_AN_ID.lock().await;
    let plugins = Plugins::that_keep_a_log();
    let core = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_component::<drasi_scripted_components::ScriptedSource>()
        .with_component::<drasi_scripted_components::ScriptedReaction>()
        .with_configuration_store(Arc::new(KeptStore::default()))
        .build()
        .await?;
    core.start().await?;
    let logged = || GraphDefinition::from_yaml(&shop(LOGGED, ""));
    let request = core
        .apply(logged()?)
        .all_or_nothing(Duration::from_secs(60));
    let error = request
        .await
        .err()
        .map(|it| it.to_string())
        .unwrap_or_default();
    assert!(error.contains("with_graph"), "{error}");
    let change = core.apply(logged()?).await?;
    core.settled(change.revision).await?;
    core.idle().await?;
    assert_eq!(core.status().await?.steps_behind, Some(0));
    let memory = GraphDefinition::from_yaml(&shop(MEMORY, ""))?;
    assert!(core.apply(memory).await.is_err());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_component_of_a_memory_graph_names_its_store() -> Result<()> {
    let own = OWN_STORE.trim().lines().last().unwrap_or_default();
    let own = own
        .trim()
        .trim_start_matches("big-orders: { ")
        .trim_end_matches(" }");
    assert_eq!(own, "stateStore: disk");
    let graph = in_memory(shop("", own)).await?;
    graph.send("orders", order("1", 250)).await?;
    graph.settled().await?;
    assert_eq!(ids(&sent(&graph, "email")?), ["1"]);
    // Without the store the component waits for it.
    let without = shop("", own).replace(
        "stateStores: { disk: { kind: drasi.state-store/rocksdb } }",
        "",
    );
    let said = waits_for(in_memory(without), "big-orders").await?;
    assert!(said.contains("store `disk`"), "{said}");
    Ok(())
}

/// The table of the page: `counts` needs a store on disk.
#[tokio::test]
async fn where_the_state_of_a_component_is() -> Result<()> {
    let counts = "continuousModels:
  counts: { kind: test.continuous-model/scripted, inputs: [orders], config: { needs: [stateStore] } }
";
    let text = |first: &str| shop(first, "").replace("continuousModels:\n", counts);
    let said = waits_for(with_the_plugins(text(MEMORY)), "counts").await?;
    assert!(said.contains("needs a store on disk"), "{said}");
    let said = waits_for(with_the_plugins(text(LOGGED)), "counts").await?;
    assert_eq!(said, "");
    Ok(())
}

#[ignore = "a memory graph cannot keep the state of a component on disk yet"]
#[tokio::test]
async fn a_memory_graph_keeps_the_state_of_a_component_on_disk() -> Result<()> {
    let counts = "continuousModels:
  counts: { kind: test.continuous-model/scripted, inputs: [orders], stateStore: disk, config: { needs: [stateStore] } }
";
    let text = shop(MEMORY, "").replace("continuousModels:\n", counts);
    let said = waits_for(with_the_plugins(text), "counts").await?;
    assert_eq!(said, "");
    Ok(())
}

/// A query that asks for the past needs an archive, and the store `disk` has none here.
#[tokio::test]
async fn a_query_that_asks_for_the_past_needs_an_archive() -> Result<()> {
    let past = |own: &str| {
        shop("", own).replace(
            "o.total AS total",
            "drasi.getVersionByTimestamp(o, 0).total AS total",
        )
    };
    let said = waits_for(in_memory(past("stateStore: disk")), "big-orders").await?;
    assert!(said.contains("store `disk` keeps no archive"), "{said}");
    let said = waits_for(in_memory(past("")), "big-orders").await?;
    assert_eq!(said, "");
    Ok(())
}

// ---------------------------------------------------------------------
// 4.3
// ---------------------------------------------------------------------

#[tokio::test]
async fn the_three_ways_to_start() -> Result<()> {
    for (bootstrap, at_first) in [
        (FROM_INPUTS, ["1"].as_slice()),
        ("", &["1"]),
        (FROM_NOTHING, &[]),
        (FROM_A_PROVIDER, &["9"]),
    ] {
        let after_it = match at_first {
            ["9"] => ["2", "9"].as_slice(),
            [] => &["2"],
            _ => &["1", "2"],
        };
        let graph = with_the_plugins(shop("", bootstrap)).not_started().await?;
        let (orders, history) = (graph.script("orders"), graph.script("history"));
        orders.present_state([order("1", 250)]);
        history.provide_to("orders", [order("9", 900)]);
        graph.start().await?;
        assert_eq!(
            ids(&rows(&graph, "big-orders").await?),
            at_first,
            "{bootstrap}"
        );
        graph.send("orders", order("2", 300)).await?;
        assert_eq!(
            ids(&rows(&graph, "big-orders").await?),
            after_it,
            "{bootstrap}"
        );

        // A provider is asked once for each IN port, and the senders are not asked.
        let asked = history
            .calls()
            .into_iter()
            .filter_map(|call| match call.with {
                With::Request(asked) => Some((asked.port, asked.labels)),
                _ => None,
            });
        let mut asked: Vec<_> = asked.collect();
        asked.sort();
        let senders = ["orders", "customers"].map(|it| graph.script(it).count(Hook::PresentState));
        if bootstrap == FROM_A_PROVIDER {
            let port = |port: &str, label: &str| (port.to_owned(), vec![label.to_owned()]);
            assert_eq!(
                asked,
                [port("customers", "Customer"), port("orders", "Order")]
            );
            assert_eq!(senders, [0, 0]);
        } else {
            assert_eq!(asked, []);
            assert_eq!(senders[0], usize::from(bootstrap != FROM_NOTHING));
        }
    }
    Ok(())
}

/// A sender or a provider that cannot give its data makes the reader Failed.
#[tokio::test]
async fn a_reader_without_its_starting_data_fails() -> Result<()> {
    for (bootstrap, sender, hook) in [
        (FROM_INPUTS, "orders", Hook::PresentState),
        (FROM_A_PROVIDER, "history", Hook::Provide),
    ] {
        let graph = with_the_plugins(shop("", bootstrap)).not_started().await?;
        graph
            .script(sender)
            .fail_next(hook, Error::permanent("no data today"));
        assert!(graph.start().await.is_err());
        let reader = graph.core().component("big-orders").await?;
        assert_eq!(reader.state, LifecycleState::Failed);
        let [cause] = &reader.needs_fixing[..] else {
            panic!("one cause: {:?}", reader.needs_fixing);
        };
        let said = cause.problem.to_string();
        assert!(said.contains(&format!("`{sender}`")), "{said}");
        assert!(said.contains("no data today"), "{said}");
    }
    Ok(())
}

#[tokio::test]
async fn a_source_has_no_bootstrap() {
    for bootstrap in [FROM_INPUTS, FROM_NOTHING, FROM_A_PROVIDER] {
        let bootstrap = bootstrap.trim();
        let orders = "  orders:\n    kind: test.source/scripted\n    ";
        let text = format!("version: 1\nsources:\n{orders}{bootstrap}\n");
        refused(&text, "sources.orders.bootstrap", "").await;
    }
}

// ---------------------------------------------------------------------
// 4.4
// ---------------------------------------------------------------------

/// The example, with a kind for each component and with `rush-orders`.
fn ports(definition: &str) -> String {
    let named = |text: String, name: &str, kind: &str| {
        let entry = format!("  {name}:\n");
        assert_eq!(text.matches(&format!("\n{entry}")).count(), 1, "{name}");
        text.replace(
            &format!("\n{entry}"),
            &format!("\n{entry}    kind: {kind}\n"),
        )
    };
    let model = "test.continuous-model/scripted";
    let text = named(
        definition.to_owned(),
        "orders",
        "test.source/scripted\n    config: { outputs: [orders] }",
    );
    let text = named(text, "big-orders", model);
    let query = "drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) RETURN elementId(o) AS id, o.total AS total' }";
    let text = named(text, "all-orders", query);
    let rush = format!("continuousModels:\n  rush-orders: {{ kind: {model}, inputs: [orders] }}\n");
    let text = text.replace("continuousModels:\n", &rush);
    format!("version: 1\n{text}reactions:\n  email: {{ kind: test.reaction/scripted, inputs: [all-orders] }}\n")
}

#[tokio::test]
async fn ports_and_the_join() -> Result<()> {
    let graph = with_the_plugins(ports(PORTS)).await?;
    let rush = graph.script("rush-orders").hold_step();
    let price = json!({ "total": 250.5 });
    let order = Node::new("purchase", "1")
        .set("price", price)
        .set("total", 1.5);
    graph
        .script("orders")
        .push("orders", Change::insert(order))
        .await?;
    rush.entered().await?;
    graph.script("big-orders").wait_records(1).await?;

    // The OUT port gives the node its label, and the IN port its total.
    let got = graph.script("big-orders").received();
    let labels: Vec<_> = got.iter().map(|it| it.item()?.label()).collect();
    assert_eq!(labels, [Some("Order")]);
    assert_eq!(got[0].number("total"), Some(250.5));

    // `all-orders` waits for `rush-orders`, which lags, and no longer than its window.
    assert!(graph.sent("email").is_empty());
    graph.advance(Duration::from_millis(200)).await?;
    graph.wait_for("email", 1).await?;
    rush.release();
    graph.settled().await?;
    assert_eq!(graph.sent("email").len(), 1);
    // A quiet sender lags too, and the window of a record begins when it arrives.
    graph.advance(Duration::from_millis(200)).await?;
    graph.wait_for("email", 2).await?;
    Ok(())
}

#[tokio::test]
async fn what_a_port_refuses() {
    let rows = "rows: [{ label: BigOrder, properties: [{ name: total, dataType: float }] }]";
    let with = |from: &str, into: &str| {
        let text = ports(PORTS);
        assert!(text.contains(from), "{from}");
        text.replacen(from, into, 1)
    };
    let out = "      orders:                        # an OUT port";
    let into = "      in:                            # an IN port\n";
    let buffer = format!("{into}        buffer: 5000\n");
    let orders = "sources.orders.ports";
    let big_orders = "continuousModels.big-orders.ports";
    for (text, place, words) in [
        (
            with(out, "      refunds:"),
            format!("{orders}.refunds"),
            "refunds",
        ),
        (
            with(into, "      other:\n"),
            format!("{big_orders}.other"),
            "other",
        ),
        (
            with(into, &buffer),
            format!("{big_orders}.in.buffer"),
            "a buffer belongs to an output port",
        ),
        (
            with("kind: relabel", "kind: rename"),
            format!("{orders}.orders.transforms[0]"),
            "`decoder`, `jq`, `map`, `parseJson`, `promote`, `relabel`, `unwind`",
        ),
        (
            with(
                "    ports:\n      orders:",
                "    reorderWindowMs: 200\n    ports:\n      orders:",
            ),
            "sources.orders.reorderWindowMs".to_owned(),
            "input",
        ),
    ] {
        refused(&text, &place, words).await;
    }
    // An output of rows has its own form, and only `label` and `name` are needed.
    let of_rows = with(
        into,
        &format!("      out: {{ schema: {{ {rows} }} }}\n{into}"),
    );
    let graph = with_the_plugins(of_rows).await;
    assert!(graph.is_ok(), "{:?}", graph.err());
}

#[tokio::test]
async fn the_defaults_and_the_limits() -> Result<()> {
    let graph = in_memory(shop(DEFAULTS, "")).await?;
    graph.send("orders", order("1", 250)).await?;
    graph.settled().await?;
    assert_eq!(ids(&sent(&graph, "email")?), ["1"]);
    // Each component has the store of `defaults`.
    let without = shop(DEFAULTS, "").replace(
        "stateStores: { disk: { kind: drasi.state-store/rocksdb } }",
        "",
    );
    let said = waits_for(in_memory(without), "big-orders").await?;
    assert!(said.contains("store `disk`"), "{said}");
    Ok(())
}

// ---------------------------------------------------------------------
// 4.5
// ---------------------------------------------------------------------

/// Two sources with more than one OUT port, the query `all`, and `audit` with these inputs.
fn connected(inputs: &str, orders: &str) -> String {
    let inputs: Vec<_> = inputs
        .trim()
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect();
    format!(
        "
version: 1
sources:
  {orders}: {{ kind: test.source/scripted }}
  shop: {{ kind: test.source/scripted, config: {{ outputs: [orders, payments] }} }}
  bank: {{ kind: test.source/scripted, config: {{ outputs: [payments, orders] }} }}
continuousModels:
  all:
    kind: drasi.continuous-model/query
    config: {{ query: 'MATCH (o:Order) RETURN elementId(o) AS id, o.total AS total' }}
{}reactions:
  audit: {{ kind: test.reaction/scripted, inputs: [all] }}
",
        inputs.concat()
    )
}

#[tokio::test]
async fn a_connection_says_who_and_which_ports() -> Result<()> {
    let graph = with_the_plugins(connected(ONE_INPUT, "orders")).await?;
    graph.send("orders", order("1", 250)).await?;
    graph.settled().await?;
    assert_eq!(ids(&sent(&graph, "audit")?), ["1"]);

    // With several ports each is named, and only those two carry data to the query.
    let graph = with_the_plugins(connected(NAMED_PORTS, "orders")).await?;
    for (source, port, id) in [
        ("shop", "orders", "1"),
        ("shop", "payments", "2"),
        ("bank", "payments", "3"),
        ("bank", "orders", "4"),
    ] {
        graph.script(source).push(port, order(id, 250)).await?;
        graph.settled().await?;
    }
    assert_eq!(ids(&sent(&graph, "audit")?), ["1", "3"]);

    // A plain text is the name of a component, dots included.
    let graph = with_the_plugins(connected("inputs: [shop.orders]", "shop.orders")).await?;
    graph.send("shop.orders", order("1", 250)).await?;
    graph.settled().await?;
    assert_eq!(ids(&sent(&graph, "audit")?), ["1"]);
    Ok(())
}

#[tokio::test]
async fn a_connection_that_does_not_say_which_ports_is_no_use() -> Result<()> {
    let several = connected("inputs: [shop]", "orders");
    let said = waits_for(with_the_plugins(several), "all").await?;
    assert!(said.contains("name the port"), "{said}");
    let twice = "inputs: [{ from: shop, port: orders }, { from: shop, port: payments }]";
    refused(
        &connected(twice, "orders"),
        "continuousModels.all.inputs[1]",
        "already feeds port `shop`",
    )
    .await;
    Ok(())
}

// ---------------------------------------------------------------------
// 4.6
// ---------------------------------------------------------------------

/// The keys that go are refused, and the answer says what is written instead.
#[tokio::test]
async fn the_keys_that_go_are_refused() {
    let of_an_input = |key: &str| {
        let input = format!("inputs: [{{ from: orders, {key} }}]");
        shop("", "").replace("inputs: [orders, customers]", &input)
    };
    let of_the_query = |key: &str| shop("", key);
    let in_its_config = |key: &str| {
        let labels = "labels: { customers: [Customer] }";
        shop("", "").replace(labels, key)
    };
    let of_the_source = |key: &str| {
        let orders = "  orders: { kind: test.source/scripted";
        shop("", "").replace(orders, &format!("{orders}, {key}"))
    };
    let of_email = |key: &str| {
        let email = "  email: { kind: test.reaction/scripted";
        shop("", "").replace(email, &format!("{email}, {key}"))
    };
    let of_the_graph = |key: &str| shop(key, "");
    let (buffer, out) = ("`ports.<port>.buffer`", "take it out");
    let (transforms, of_all) = ("`ports.<in>.transforms`", "`defaults.buffer`");
    let logged = "`graph: { kind: logged, stateStore: <store> }`";
    let refused_with = [
        (
            of_an_input("pipe: { kind: bounded }"),
            "inputs[0].pipe",
            buffer,
        ),
        (
            of_an_input("policy: all"),
            "inputs[0].policy",
            "`bootstrap`",
        ),
        (
            of_an_input("initialState: none"),
            "inputs[0].initialState",
            "`bootstrap`",
        ),
        (of_an_input("as: sales"), "inputs[0].as", "`toPort`"),
        (
            of_an_input("config: { pipeline: [] }"),
            "inputs[0].config.pipeline",
            transforms,
        ),
        (
            of_an_input("config: { nodes: [Order] }"),
            "inputs[0].config.nodes",
            "labels",
        ),
        (
            of_an_input("config: { relations: [] }"),
            "inputs[0].config.relations",
            "labels",
        ),
        (
            in_its_config("middleware: []"),
            "big-orders.config.middleware",
            transforms,
        ),
        (
            of_the_query("inputMerge: {}"),
            "big-orders.inputMerge",
            "`reorderWindowMs`",
        ),
        (
            of_the_query("controlInputs: [orders]"),
            "controlInputs",
            "`bootstrap: inputs`",
        ),
        (
            of_the_query("snapshots: {}"),
            "big-orders.snapshots",
            "`bootstrap: inputs`",
        ),
        (
            of_the_query("bootstrap: { provider: history, pipe: {} }"),
            "bootstrap.pipe",
            out,
        ),
        (
            of_the_source("waitForSubscribers: true"),
            "orders.waitForSubscribers",
            out,
        ),
        (
            of_the_source("publication: durable"),
            "orders.publication",
            logged,
        ),
        (of_the_source("admission: {}"), "orders.admission", logged),
        (of_the_source("streams: {}"), "orders.streams", out),
        (of_email("delivery: durable"), "email.delivery", logged),
        (of_email("recovery: {}"), "email.recovery", logged),
        (of_email("completion: {}"), "email.completion", out),
        (
            of_the_graph("defaults: { pipeCapacity: 5 }"),
            "defaults.pipeCapacity",
            of_all,
        ),
        (
            of_the_graph("defaults: { bootstrapPipeCapacity: 5 }"),
            "PipeCapacity",
            of_all,
        ),
        (
            of_the_graph("defaults: { pipeRequirements: {} }"),
            "defaults.pipeRequirements",
            of_all,
        ),
        (
            of_the_graph("defaults: { snapshots: {} }"),
            "defaults.snapshots",
            of_all,
        ),
        (
            of_the_graph("instance: { feedbackShutdown: {} }"),
            "instance.feedbackShutdown",
            out,
        ),
    ];
    for (text, place, instead) in refused_with {
        refused(&text, place, "unknown key").await;
        refused(&text, place, instead).await;
    }
}

// ---------------------------------------------------------------------
// 4.7
// ---------------------------------------------------------------------

/// The query of the page, its two sources, and `more`.
fn joined(query: &str, more: &str) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
  customers: {{ kind: test.source/scripted }}
bootstrapProviders:
  history: {{ kind: example.bootstrap-provider/order-file, config: {{ path: history.csv }} }}
{}{}
reactions:
  email: {{ kind: test.reaction/scripted, inputs: [big-orders] }}
",
        query.trim_start_matches('\n'),
        more.trim_matches('\n')
    )
}

fn placed(id: &str, customer: &str, total: i64) -> Node {
    Node::new("Order", id)
        .set("customer", customer)
        .set("total", total)
}

/// The relation is there while the two properties are equal.
#[tokio::test]
async fn a_query_joins_the_nodes_of_two_inputs() -> Result<()> {
    let graph = with_the_plugins(joined(QUERY, "")).await?;
    let ada = Node::new("Customer", "c-1")
        .set("id", "ada")
        .set("name", "Ada");
    graph.send("customers", Change::insert(ada)).await?;
    graph
        .send("orders", Change::insert(placed("1", "ada", 250)))
        .await?;
    let of_ada = [json!({ "id": "1", "total": 250, "customer": "Ada" })];
    assert_eq!(rows(&graph, "big-orders").await?, of_ada);
    graph
        .send("orders", Change::update(placed("1", "bob", 250)))
        .await?;
    assert_eq!(rows(&graph, "big-orders").await?, [] as [Json; 0]);
    graph
        .send("orders", Change::update(placed("1", "ada", 250)))
        .await?;
    assert_eq!(rows(&graph, "big-orders").await?, of_ada);
    let records = graph.script("email").records();
    assert!(records
        .iter()
        .all(|record| record.row_label() == Some("BigOrder")));

    // A new value of a setting: the query begins again, and its inputs give no present state.
    let core = graph.core();
    let change = core.update_component("big-orders", |entry| {
        entry.setting("result", json!({ "label": "Large" }))
    });
    change.await?;
    assert_eq!(rows(&graph, "big-orders").await?, [] as [Json; 0]);
    Ok(())
}

/// A new value of any setting loses what the query has, and so it begins again.
#[tokio::test]
async fn a_query_begins_again_with_any_new_setting() -> Result<()> {
    let graph = with_the_plugins(joined(QUERY, "")).await?;
    for (setting, old, new) in [
        ("query", "o.total >= 100", "o.total >= 200"),
        ("language", "language: cypher", "language: gql"),
        ("joins", "property: customer", "property: buyer"),
        ("labels", "customers: [Customer]", "customers: [Person]"),
        ("result", "label: BigOrder", "label: Large"),
    ] {
        assert_eq!(QUERY.matches(old).count(), 1, "{old}");
        let text = joined(&QUERY.replace(old, new), "");
        let request = Request::merge(GraphDefinition::from_yaml(&text)?);
        let loses = graph.core().preview(request).await?.loses;
        let of_the_query = loses.iter().find(|it| it.component == "big-orders");
        let loss = of_the_query.map(|it| it.loss);
        assert_eq!(loss, Some(Loss::Data), "{setting}");
    }
    let without = QUERY
        .lines()
        .filter(|it| !it.contains("RETURN") && !it.contains("MATCH"));
    let without: Vec<_> = without.filter(|it| !it.contains("query: >-")).collect();
    let text = joined(&without.join("\n"), "");
    refused(&text, "continuousModels.big-orders.config.query", "").await;
    Ok(())
}

/// `labels` says what a bootstrap provider is asked for, by IN port. Without it those are the
/// labels of the text.
#[tokio::test]
async fn a_query_asks_a_provider_for_its_labels() -> Result<()> {
    let (before, after) = QUERY.split_once("      labels:").unwrap_or_default();
    let after = after
        .split_once("customers: [Customer]\n")
        .unwrap_or_default()
        .1;
    for (query, of_customers) in [
        (QUERY, ["Customer"].as_slice()),
        (
            &QUERY.replace("customers: [Customer]", "customers: [Person]"),
            &["Person"],
        ),
        (&format!("{before}{after}"), &["Customer", "Order"]),
    ] {
        let query = query.replace(
            "    inputs: [orders, customers]",
            "    bootstrap: { provider: history }\n    inputs: [orders, customers]",
        );
        let graph = with_the_plugins(joined(&query, "")).await?;
        let asked = graph.script("history").calls();
        let asked = asked.into_iter().filter_map(|call| match call.with {
            With::Request(asked) => Some(asked),
            _ => None,
        });
        let mut asked: Vec<_> = asked.collect();
        asked.sort_by(|one, other| one.port.cmp(&other.port));
        let [customers, orders] = &mut asked[..] else {
            panic!("once for each IN port: {asked:?}");
        };
        customers.labels.sort();
        orders.labels.sort();
        assert_eq!(customers.port, "customers");
        assert_eq!(customers.labels, of_customers);
        assert_eq!(orders.port, "orders");
        assert!(orders.labels.iter().any(|it| it == "Order"), "{orders:?}");
    }
    Ok(())
}

/// A further query finds the rows by `result.label`, and by no other label.
#[tokio::test]
async fn a_query_reads_the_rows_of_another_by_their_label() -> Result<()> {
    let own_label =
        "        label: BigOrder              # the label of its rows. Default: Result\n";
    let without_label = QUERY.replace("      result:\n", "").replace(own_label, "");
    for (query, further, found) in [
        (QUERY, HUGE_ORDERS.to_owned(), ["1"].as_slice()),
        (QUERY, HUGE_ORDERS.replace("b:BigOrder", "b:Order"), &[]),
        (&without_label, HUGE_ORDERS.to_owned(), &[]),
        (
            &without_label,
            HUGE_ORDERS.replace("b:BigOrder", "b:Result"),
            &["1"],
        ),
    ] {
        let graph = with_the_plugins(joined(query, &further)).await?;
        let ada = Node::new("Customer", "c-1")
            .set("id", "ada")
            .set("name", "Ada");
        graph.send("customers", Change::insert(ada)).await?;
        for (id, total) in [("1", 500), ("2", 499)] {
            graph
                .send("orders", Change::insert(placed(id, "ada", total)))
                .await?;
        }
        assert_eq!(ids(&rows(&graph, "huge-orders").await?), found, "{further}");
    }
    Ok(())
}

/// The text of a query is openCypher or GQL.
#[tokio::test]
async fn a_query_has_one_of_two_languages() -> Result<()> {
    for language in ["cypher", "gql"] {
        let text = shop("", "").replace(
            "      labels:",
            &format!("      language: {language}\n      labels:"),
        );
        let graph = in_memory(text.replace("elementId(o)", "o.number")).await?;
        let order = Node::new("Order", "1")
            .set("total", 250)
            .set("number", "one");
        graph.send("orders", Change::insert(order)).await?;
        graph.settled().await?;
        assert_eq!(ids(&sent(&graph, "email")?), ["one"], "{language}");
    }
    let other = shop("", "").replace("      labels:", "      language: sql\n      labels:");
    refused(&other, "continuousModels.big-orders.config.language", "sql").await;
    Ok(())
}
