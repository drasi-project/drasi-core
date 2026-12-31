// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a graph is made of, how a requirement is matched, and what a change is refused for
//! (K1, K5, T1, T4 of `lib/spec/rules/computation-graph.md`), through the public API of
//! DrasiLib only.
//!
//! The running example is the source `orders`, the continuous models `big-orders` and
//! `rush-orders` that read it, the reactions `audit` and `email`, and the state store
//! `disk`.

use crate::support::query::Plugins;
use std::sync::Arc;

use anyhow::Context as _;
use drasi_lib::{
    definition::{ExportOptions, ResourceRole, RoleSection},
    graph::LifecycleState,
    management::Request,
    status::{
        Cause, ComponentFilter, ConnectionState, Graph, GraphComponent, PortDirection, PortKind,
        Problem,
    },
    ComponentRole, DrasiError, DrasiLib,
};
use drasi_scripted_components::{
    ScriptedBootstrapProvider, ScriptedModel, ScriptedSource, Scripts,
};

use super::{
    component_creation_identity::{Store, StoreOwner},
    real_query::{self, VERSIONS},
    rules_plumbing::{all_run_except, applied, entries, SHOP},
    stores::{on_disk, provider_kind},
};
use crate::support::{
    definition::host_resources,
    scripted_instance::{builder, in_time, settle, started, yaml},
    MODEL, REACTION, SOURCE,
};

const PENDING: LifecycleState = LifecycleState::Pending;
const BLOCKED: LifecycleState = LifecycleState::Blocked;

// ---------------------------------------------------------------------
// K1. The parts.
// ---------------------------------------------------------------------

/// The connections of the picture, each as one line.
fn lines(graph: &Graph) -> Vec<String> {
    graph.connections.iter().map(ToString::to_string).collect()
}

fn component<'a>(graph: &'a Graph, name: &str) -> anyhow::Result<&'a GraphComponent> {
    let mut components = graph.components.iter();
    let component = components.find(|component| component.name == name);
    component.with_context(|| format!("no `{name}` in {graph:?}"))
}

/// The ports of the component `name`, as (name, direction, what it carries).
fn ports<'a>(
    graph: &'a Graph,
    name: &str,
) -> anyhow::Result<Vec<(&'a str, PortDirection, PortKind)>> {
    let ports = component(graph, name)?.ports.iter();
    Ok(ports
        .map(|port| (port.name.as_str(), port.direction, port.kind))
        .collect())
}

/// The slots of the component `name`, as (name, kind of resource, what is bound to it).
fn slots<'a>(
    graph: &'a Graph,
    name: &str,
) -> anyhow::Result<Vec<(&'a str, ResourceRole, Option<&'a str>)>> {
    let slots = component(graph, name)?.slots.iter();
    Ok(slots
        .map(|slot| (slot.name.as_str(), slot.role, slot.resource.as_deref()))
        .collect())
}

/// The resources, as (name, kind, who uses it).
fn resources(graph: &Graph) -> Vec<(&str, &str, Vec<&str>)> {
    let resources = graph.resources.iter();
    resources
        .map(|it| {
            let used_by = it.used_by.iter().map(String::as_str).collect();
            (it.name.as_str(), it.kind.as_str(), used_by)
        })
        .collect()
}

const IN: PortDirection = PortDirection::Input;
const OUT: PortDirection = PortDirection::Output;
const MEMORY: &str = "drasi.state-store/memory";

/// The instance of `definition` built again from its store by a program that does not have the
/// plugin of the scripted reactions.
async fn without_reactions(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let store = Arc::new(Store::default());
    let first = builder(scripts, definition)
        .with_configuration_store(Arc::new(StoreOwner(store.clone())))
        .build()
        .await?;
    in_time("the shutdown", first.shutdown()).await.result?;
    drop(first);
    let core = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_configuration_store(Arc::new(StoreOwner(store)))
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

#[tokio::test]
async fn k1_the_graph_names_each_component_with_its_role_and_kind_and_each_connection(
) -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let graph = core.graph().await?;
    let components: Vec<_> = graph
        .components
        .iter()
        .map(|it| (it.name.as_str(), it.role, it.kind.as_deref(), it.state))
        .collect();
    let running = LifecycleState::Running;
    let expected = [
        ("audit", ComponentRole::Reaction, Some(REACTION), running),
        (
            "big-orders",
            ComponentRole::ContinuousModel,
            Some(MODEL),
            running,
        ),
        ("email", ComponentRole::Reaction, Some(REACTION), running),
        ("orders", ComponentRole::Source, Some(SOURCE), running),
        (
            "rush-orders",
            ComponentRole::ContinuousModel,
            Some(MODEL),
            running,
        ),
    ];
    assert_eq!(components, expected);
    for component in &graph.components {
        assert_eq!(component.id, core.component(&component.name).await?.id);
    }
    let expected = [
        "big-orders.out -> audit.in: connected",
        "orders.out -> big-orders.in: connected",
        "rush-orders.out -> email.in: connected",
        "orders.out -> rush-orders.in: connected",
    ];
    assert_eq!(lines(&graph), expected);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `orders` has the ports `paid` and `refunded`, `email` reads one of them through the port
/// `mail`, and `audit` keeps its index in `disk`.
const TWO_PORTS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, config: { outputs: [paid, refunded] } }
reactions:
  audit:
    kind: test.reaction/scripted
    config: { needs: [indexStore] }
    stateStore: disk
    bootstrap: none
    inputs: [{ from: orders, port: paid }]
  email:
    kind: test.reaction/scripted
    config: { inputs: [mail] }
    bootstrap: none
    inputs: [{ from: orders, port: refunded, toPort: mail }]
stateStores:
  disk: { kind: drasi.state-store/memory }
";

#[tokio::test]
async fn k1_the_graph_names_the_ports_the_slots_and_the_resources() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), TWO_PORTS).await?;
    let graph = core.graph().await?;
    let data = PortKind::Data;
    let of_orders = [("paid", OUT, data), ("refunded", OUT, data)];
    assert_eq!(ports(&graph, "orders")?, of_orders);
    // A component that reads can be given its starting data by a provider.
    let of_email = [("mail", IN, data), ("bootstrap", IN, PortKind::Bootstrap)];
    assert_eq!(ports(&graph, "email")?, of_email);
    let expected =
        ["orders.paid -> audit.in: connected", "orders.refunded -> email.mail: connected"];
    assert_eq!(lines(&graph), expected);
    let of_audit = [("stateStore", ResourceRole::StateStore, Some("disk"))];
    assert_eq!(slots(&graph, "audit")?, of_audit);
    assert_eq!(slots(&graph, "email")?, []);
    assert_eq!(resources(&graph), [("disk", MEMORY, vec!["audit"])]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The definition names every part in another order than the picture. `orders` says what its
/// port `refunded` gives, `audit` has two slots, and `email` reads two ports of `orders`.
#[tokio::test]
async fn k1_two_pictures_of_an_unchanged_graph_are_equal_and_in_one_order() -> anyhow::Result<()> {
    let text = "
version: 1
sources:
  returns: { kind: test.source/scripted }
  orders:
    kind: test.source/scripted
    config: { outputs: [refunded, paid] }
    ports: { refunded: { schema: { nodes: [{ label: Order }] } } }
reactions:
  email:
    kind: test.reaction/scripted
    config: { inputs: [z-paid, a-refunded] }
    bootstrap: none
    inputs:
      - { from: orders, port: paid, toPort: z-paid }
      - { from: orders, port: refunded, toPort: a-refunded }
  audit:
    kind: test.reaction/scripted
    config: { needs: [indexStore, identity], password: '${secret:mail}' }
    bootstrap: none
    inputs: [returns]
stateStores:
  disk: { kind: drasi.state-store/memory }
  archive: { kind: drasi.state-store/memory }
";
    let core = started(&Scripts::new(), text).await?;
    let graph = core.graph().await?;
    assert_eq!(graph, core.graph().await?);

    let names: Vec<_> = graph.components.iter().map(|it| it.name.as_str()).collect();
    assert_eq!(names, ["audit", "email", "orders", "returns"]);
    let data = PortKind::Data;
    let of_orders = [("refunded", OUT, data), ("paid", OUT, data)];
    assert_eq!(ports(&graph, "orders")?, of_orders);
    let schemas = component(&graph, "orders")?.ports.iter();
    let schemas: Vec<_> = schemas
        .map(|port| serde_json::to_value(&port.schema))
        .collect::<Result<_, _>>()?;
    let of_refunded = serde_json::json!({ "nodes": [{ "label": "Order" }] });
    assert_eq!(schemas, [of_refunded, serde_json::Value::Null]);
    // Nothing is bound to the identity and to the secret: the scope has neither.
    let expected = [
        ("config.password", ResourceRole::SecretStore, None),
        ("identity", ResourceRole::IdentityProvider, None),
        ("stateStore", ResourceRole::StateStore, Some("memory")),
    ];
    assert_eq!(slots(&graph, "audit")?, expected);
    assert_eq!(component(&graph, "audit")?.state, PENDING);
    let expected = [
        "returns.out -> audit.in: connected",
        "orders.refunded -> email.a-refunded: connected",
        "orders.paid -> email.z-paid: connected",
    ];
    assert_eq!(lines(&graph), expected);
    let expected = [
        ("archive", MEMORY, vec![]),
        ("disk", MEMORY, vec![]),
        ("memory", MEMORY, vec!["audit"]),
    ];
    assert_eq!(resources(&graph), expected);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `audit` reads `returns`, which no component is named, and `email` a port that `orders` does
/// not have (P7). Both connections are in the picture, with the problem that the list of what
/// needs fixing gives.
#[tokio::test]
async fn k1_a_connection_that_waits_is_in_the_picture_and_says_so() -> anyhow::Result<()> {
    let text = TWO_PORTS
        .replace("from: orders, port: paid", "from: returns, port: out")
        .replace("outputs: [paid, refunded]", "outputs: [paid]");
    let core = started(&Scripts::new(), &text).await?;
    all_run_except(&core, &[("audit", BLOCKED), ("email", BLOCKED)]).await?;
    let graph = core.graph().await?;
    let causes = core.needs_fixing().await?;
    let [of_email, of_returns] = causes.as_slice() else {
        anyhow::bail!("two problems: {causes:?}");
    };
    assert_eq!(of_returns.problem, Problem::NotInGraph);
    assert!(matches!(of_email.problem, Problem::DoesNotFit { .. }));
    let connections: Vec<_> = graph
        .connections
        .iter()
        .map(|it| {
            let from = (it.from.as_str(), it.from_port.as_deref());
            let to = (it.to.as_str(), it.to_port.as_deref());
            (from, to, it.state.clone())
        })
        .collect();
    let waits = |cause: &Cause| ConnectionState::Waits(cause.problem.clone());
    let expected = [
        (
            ("returns", Some("out")),
            ("audit", Some("in")),
            waits(of_returns),
        ),
        (
            ("orders", Some("refunded")),
            ("email", Some("mail")),
            waits(of_email),
        ),
    ];
    assert_eq!(connections, expected);
    let first = "returns.out -> audit.in: waits: not in the graph";
    assert_eq!(graph.connections[0].to_string(), first);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The plugin of `audit` and `email` is missing. The picture still has what the definition
/// says of them.
#[tokio::test]
async fn k1_a_component_that_is_not_built_has_its_declared_parts() -> anyhow::Result<()> {
    let core = without_reactions(&Scripts::new(), TWO_PORTS).await?;
    all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;
    let graph = core.graph().await?;
    let audit = component(&graph, "audit")?;
    assert_eq!(audit.kind.as_deref(), Some(REACTION));
    assert_eq!(audit.state, PENDING);
    let bootstrap = ("bootstrap", IN, PortKind::Bootstrap);
    assert_eq!(
        ports(&graph, "audit")?,
        [("in", IN, PortKind::Data), bootstrap]
    );
    assert_eq!(
        ports(&graph, "email")?,
        [("mail", IN, PortKind::Data), bootstrap]
    );
    let of_audit = [("stateStore", ResourceRole::StateStore, Some("disk"))];
    assert_eq!(slots(&graph, "audit")?, of_audit);
    let expected =
        ["orders.paid -> audit.in: connected", "orders.refunded -> email.mail: connected"];
    assert_eq!(lines(&graph), expected);
    assert_eq!(resources(&graph), [("disk", MEMORY, vec!["audit"])]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `email` gets its starting data from `history` and its password from `vault`, and nothing has
/// the name of the provider of `audit`.
#[tokio::test]
async fn k1_a_bootstrap_provider_and_a_secret_store_are_in_the_picture() -> anyhow::Result<()> {
    let text = "
version: 1
sources: { orders: { kind: test.source/scripted } }
bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }
reactions:
  audit:
    kind: test.reaction/scripted
    bootstrap: { provider: archive }
    inputs: [orders]
  email:
    kind: test.reaction/scripted
    config: { password: '${secret:mail}' }
    bootstrap: { provider: history }
    inputs: [orders]
secretStores: { vault: { kind: drasi.secret-store/application } }
";
    let vault = host_resources().with_secret("vault", "mail", "made up for this test");
    let core = builder(&Scripts::new(), text)
        .with_plugins(&Plugins::new(Arc::new(vault)))
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let graph = core.graph().await?;
    let history = component(&graph, "history")?;
    assert_eq!(history.role, ComponentRole::BootstrapProvider);
    let expected = [
        "archive -> audit.bootstrap: waits: not in the graph",
        "orders.out -> audit.in: connected",
        "history.snapshot -> email.bootstrap: connected",
        "orders.out -> email.in: connected",
    ];
    assert_eq!(lines(&graph), expected);
    let of_email = [("config.password", ResourceRole::SecretStore, Some("vault"))];
    assert_eq!(slots(&graph, "email")?, of_email);
    let vault = ("vault", "drasi.secret-store/application", vec!["email"]);
    assert_eq!(resources(&graph), [vault]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// One merge adds the reader `print`, and the next one takes the port `refunded` away.
#[tokio::test]
async fn k1_the_picture_follows_a_change() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), TWO_PORTS).await?;
    let before = core.graph().await?;
    let print = "reactions: { print: { kind: test.reaction/scripted, bootstrap: none, \
                 inputs: [{ from: orders, port: paid }] } }";
    applied(&core, entries(print)?).await?;
    let added = core.graph().await?;
    assert_eq!(component(&added, "print")?.state, LifecycleState::Running);
    let expected = [
        "orders.paid -> audit.in: connected",
        "orders.refunded -> email.mail: connected",
        "orders.paid -> print.in: connected",
    ];
    assert_eq!(lines(&added), expected);
    // Every other part is as it was.
    let others = added.components.iter().filter(|it| it.name != "print");
    assert!(others.eq(&before.components), "{added:?}");
    assert_eq!(added.connections[..2], before.connections);
    assert_eq!(added.resources, before.resources);

    let orders = "sources: { orders: { kind: test.source/scripted, config: { outputs: [paid] } } }";
    applied(&core, entries(orders)?).await?;
    let after = core.graph().await?;
    assert_eq!(ports(&after, "orders")?, [("paid", OUT, PortKind::Data)]);
    assert_eq!(component(&after, "email")?.state, BLOCKED);
    let [of_audit, of_email, of_print] = after.connections.as_slice() else {
        anyhow::bail!("three connections: {:?}", after.connections);
    };
    assert_eq!(of_audit.state, ConnectionState::Connected);
    assert_eq!(of_print.state, ConnectionState::Connected);
    assert_eq!(of_email.from_port.as_deref(), Some("refunded"));
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    let waits = ConnectionState::Waits(causes[0].problem.clone());
    assert_eq!(of_email.state, waits);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn k1_two_parts_cannot_have_one_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let second = "reactions: { orders: { kind: test.reaction/scripted, inputs: [big-orders] } }";
    refuses(&core, &scripts, second, "reactions.orders").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// K5. The match. T4. Matched again.
// ---------------------------------------------------------------------

/// The query `name` over the earlier versions of the orders, which needs a store with an
/// archive, with its state in `store`.
fn past(name: &str, store: &str) -> String {
    format!(
        "  {name}:
    kind: drasi.continuous-model/query
    config: {{ query: '{VERSIONS}' }}
    stateStore: {store}
    bootstrap: none
    inputs: [orders]
"
    )
}

fn with_queries(queries: &[String], stores: &str) -> String {
    let sources = "version: 1\nsources: { orders: { kind: test.source/scripted } }";
    format!("{sources}\ncontinuousModels:\n{}{stores}", queries.concat())
}

/// Each query is matched against the store that it is bound to, and not against another
/// store of the graph.
#[tokio::test]
async fn k5_a_slot_is_matched_against_the_resource_that_is_bound_to_it() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let stores = "stateStores:
  disk: { kind: drasi.state-store/application }
  archive: { kind: drasi.state-store/application }
";
    let queries = [past("big-orders", "archive"), past("rush-orders", "disk")];
    let core = real_query::builder(&Scripts::new(), &with_queries(&queries, stores))
        .with_state_store("disk", on_disk(&folder.path().join("disk"), false)?)
        .with_state_store("archive", on_disk(&folder.path().join("archive"), true)?)
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, &[("rush-orders", PENDING)]).await?;

    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "rush-orders");
    let Problem::NeedNotMet { key, reason, .. } = &causes[0].problem else {
        anyhow::bail!("not at the slot: {causes:?}");
    };
    assert_eq!(key, "stateStore");
    assert!(reason.contains("`disk`"), "{reason}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `audit` needs its state on disk and names no store, so its slot is bound to the store in
/// memory, which does not fit.
#[tokio::test]
async fn k5_t2_a_component_that_needs_a_store_on_disk_and_names_none_waits() -> anyhow::Result<()> {
    let audit = "audit: { kind: test.reaction/scripted,";
    let needs = format!("{audit} config: {{ needs: [stateStore] }},");
    let core = started(&Scripts::new(), &SHOP.replace(audit, &needs)).await?;
    all_run_except(&core, &[("audit", PENDING)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "audit");
    assert_eq!(causes[0].holds_back, ["audit"]);
    let Problem::NeedNotMet { key, reason, .. } = &causes[0].problem else {
        anyhow::bail!("not at the slot: {causes:?}");
    };
    assert_eq!(key, "stateStore");
    assert!(reason.contains("a store on disk"), "{reason}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A secret without the name of a store is asked of the scope: any secret store of the
/// graph gives it. No entry of the component changes.
#[tokio::test]
async fn k5_t4_a_component_is_matched_against_its_scope() -> anyhow::Result<()> {
    let vault = host_resources().with_secret("vault", "mail", "made up for this test");
    let email = "email: { kind: test.reaction/scripted,";
    let with_password = format!("{email} config: {{ password: '${{secret:mail}}' }},");
    let core = builder(&Scripts::new(), &SHOP.replace(email, &with_password))
        .with_plugins(&Plugins::new(Arc::new(vault)))
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, &[("email", PENDING)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "email");
    let resource = "a secret store".to_owned();
    assert_eq!(causes[0].problem, Problem::ResourceMissing { resource });

    let store = "secretStores: { vault: { kind: drasi.secret-store/application } }";
    applied(&core, entries(store)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// How a change gives `disk` its new entry.
#[derive(Clone, Copy)]
enum Gives {
    /// A definition of the whole graph.
    TheWholeGraph,
    /// The entry of the store alone.
    TheStoreAlone,
}

/// `big-orders` needs a store with an archive. The store in memory keeps one, and the store
/// of the program keeps none. `disk` changes from `first` to the other of the two, and
/// `big-orders` is matched again without a request for it.
async fn is_matched_again(gives: Gives, first: &str) -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let queries = [past("big-orders", "disk")];
    let disk = |kind| format!("stateStores: {{ disk: {{ kind: drasi.state-store/{kind} }} }}");
    let waits = [("big-orders", PENDING)];
    let state_with = |kind: &str| match kind {
        "memory" => &waits[..0],
        _ => &waits[..],
    };
    let second = match first {
        "memory" => "application",
        _ => "memory",
    };
    let text = with_queries(&queries, &disk(first));
    let core = real_query::builder(&Scripts::new(), &text)
        .with_state_store("disk", on_disk(folder.path(), false)?)
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, state_with(first)).await?;

    let request = match gives {
        Gives::TheWholeGraph => yaml(&with_queries(&queries, &disk(second)))?.into(),
        Gives::TheStoreAlone => entries(&disk(second))?,
    };
    applied(&core, request).await?;
    // The configuration has the new store, so the component must be matched against it.
    let exported = core.export_definition(ExportOptions::default()).await?;
    let exported = serde_json::to_string(&exported)?;
    let kind = format!("drasi.state-store/{second}");
    assert!(exported.contains(&kind), "{exported}");
    all_run_except(&core, state_with(second)).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t4_a_component_is_built_when_its_store_is_replaced_by_one_that_fits() -> anyhow::Result<()>
{
    is_matched_again(Gives::TheWholeGraph, "application").await
}

#[tokio::test]
async fn t1_t4_a_component_waits_when_its_store_is_replaced_by_one_that_does_not_fit(
) -> anyhow::Result<()> {
    is_matched_again(Gives::TheWholeGraph, "memory").await
}

#[tokio::test]
async fn t4_a_component_is_built_when_its_store_alone_is_changed_to_one_that_fits(
) -> anyhow::Result<()> {
    is_matched_again(Gives::TheStoreAlone, "application").await
}

#[tokio::test]
async fn t4_a_running_component_does_not_keep_its_old_store_when_the_store_alone_is_changed(
) -> anyhow::Result<()> {
    is_matched_again(Gives::TheStoreAlone, "memory").await
}

// ---------------------------------------------------------------------
// T1. What is refused.
// ---------------------------------------------------------------------

/// What a refused change must leave as it is: the revision, the configuration, each
/// component with its state, and the calls on the components.
async fn all_of_it(core: &DrasiLib, scripts: &Scripts) -> anyhow::Result<String> {
    settle(core).await?;
    let mut components = core.components(ComponentFilter::all()).await?;
    components.sort_by(|a, b| a.name.cmp(&b.name));
    let components: Vec<_> = components
        .iter()
        .map(|it| (&it.name, &it.id, it.state, &it.dependencies))
        .collect();
    let configuration = core.configuration()?;
    let calls = scripts.calls().into_iter();
    let life = calls.filter(|call| call.hook.is_life()).count();
    Ok(format!(
        "{} {:?} {components:?} {life}",
        configuration.revision, configuration.desired
    ))
}

/// The entries are refused for a fault at `place`, and nothing has changed. A sound entry
/// beside them is not taken either.
async fn refuses(
    core: &DrasiLib,
    scripts: &Scripts,
    faulty: &str,
    place: &str,
) -> anyhow::Result<()> {
    let before = all_of_it(core, scripts).await?;
    let mut both = yaml(&format!("version: 1\n{faulty}"))?;
    let mut sound = yaml("version: 1\nsources: { returns: { kind: test.source/scripted } }")?;
    let sound = std::mem::take(sound.section_mut(RoleSection::Sources));
    both.section_mut(RoleSection::Sources).extend(sound);
    match core.apply(Request::merge(both)).await {
        Err(DrasiError::Refused(error)) => {
            let places: Vec<_> = error.issues.iter().map(|it| it.location.as_str()).collect();
            assert_eq!(places, [place], "{error}");
        }
        other => anyhow::bail!("not refused at {place}: {other:?}"),
    }
    assert_eq!(all_of_it(core, scripts).await?, before);
    Ok(())
}

/// [`refuses`], for a change of [`SHOP`] while it runs.
async fn the_shop_refuses(faulty: &str, place: &str) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    refuses(&core, &scripts, faulty, place).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t1_a_kind_that_does_not_exist_is_refused() -> anyhow::Result<()> {
    let entry = "reactions: { log: { kind: test.reaction/nothing, inputs: [orders] } }";
    the_shop_refuses(entry, "reactions.log.kind").await
}

#[tokio::test]
async fn t1_a_setting_that_does_not_exist_is_refused() -> anyhow::Result<()> {
    let entry = "reactions: { audit: { kind: test.reaction/scripted, inputs: [big-orders], config: { colour: red } } }";
    the_shop_refuses(entry, "reactions.audit.config.colour").await
}

#[tokio::test]
async fn t1_a_slot_that_the_kind_does_not_have_is_refused() -> anyhow::Result<()> {
    for (slot, place) in [
        ("stateStore: disk", "reactions.audit.stateStore"),
        ("identity: corp", "reactions.audit.identity"),
    ] {
        let entry = format!(
            "reactions: {{ audit: {{ kind: test.reaction/scripted, inputs: [big-orders], {slot} }} }}"
        );
        the_shop_refuses(&entry, place).await?;
    }
    Ok(())
}

#[tokio::test]
async fn t1_a_connection_into_a_port_that_the_kind_does_not_have_is_refused() -> anyhow::Result<()>
{
    let entry = "reactions: { audit: { kind: test.reaction/scripted, inputs: [{ from: big-orders, toPort: nowhere }] } }";
    the_shop_refuses(entry, "reactions.audit.inputs[0].toPort").await
}

#[tokio::test]
async fn t1_a_connection_that_closes_a_cycle_is_refused() -> anyhow::Result<()> {
    let entry = "continuousModels:
  big-orders: { kind: test.continuous-model/scripted, inputs: [rush-orders] }
  rush-orders: { kind: test.continuous-model/scripted, inputs: [big-orders] }
";
    the_shop_refuses(entry, "continuousModels.rush-orders.inputs[0]").await
}

/// The settings and the kinds that a definition had. The table of the keys is
/// `drasi_lib::definition::REMOVED_KEYS`, and a test beside it goes through the table. The
/// schema of a definition does not look into a `config`, so this test has the real query.
#[tokio::test]
async fn t1_a_setting_of_a_query_that_is_gone_is_refused_with_what_to_write() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = real_query::builder(&scripts, &real_query::definition(VERSIONS));
    let core = core.build().await?;
    let rush = |config: &str, input: &str| {
        format!(
            "continuousModels:
  rush-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{VERSIONS}'{config} }}
    bootstrap: none
    inputs: [{input}]
"
        )
    };
    let read = |config: &str| format!("{{ from: orders, config: {{ {config}: [] }} }}");
    let of_a_function = |section: &str, role: &str| {
        format!("{section}: {{ rush-orders: {{ kind: drasi.{role}/application }} }}")
    };
    let transforms = "write `ports.<in>.transforms`";
    let labels = "write `config.labels.<in>` of the query";
    let function = "give the type with `with_component_fn`";
    let input = "continuousModels.rush-orders.inputs[0].config";
    for (entry, place, instead) in [
        (
            rush(", middleware: []", "orders"),
            "continuousModels.rush-orders.config.middleware".to_owned(),
            transforms,
        ),
        (
            rush("", &read("pipeline")),
            format!("{input}.pipeline"),
            transforms,
        ),
        (rush("", &read("nodes")), format!("{input}.nodes"), labels),
        (
            rush("", &read("relations")),
            format!("{input}.relations"),
            labels,
        ),
        (
            of_a_function("continuousModels", "continuous-model"),
            "continuousModels.rush-orders.kind".to_owned(),
            function,
        ),
        (
            of_a_function("bootstrapProviders", "bootstrap-provider"),
            "bootstrapProviders.rush-orders.kind".to_owned(),
            function,
        ),
        (
            of_a_function("services", "service"),
            "services.rush-orders.kind".to_owned(),
            function,
        ),
    ] {
        let Err(DrasiError::Refused(error)) = core.apply(entries(&entry)?).await else {
            anyhow::bail!("not refused: {entry}");
        };
        let places: Vec<_> = error.issues.iter().map(|it| it.location.as_str()).collect();
        assert_eq!(places, [place], "{error}");
        assert!(error.issues[0].message.contains(instead), "{error}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A plain text is the name of a component, dots included. `orders` is there and has the
/// port `out`, and the reader waits for a component with the name `orders.out`.
#[tokio::test]
async fn t2_a_plain_text_is_the_name_of_a_component() -> anyhow::Result<()> {
    let text = SHOP.replace(
        "rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders]",
        "rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders.out]",
    );
    let core = started(&Scripts::new(), &text).await?;
    all_run_except(&core, &[("rush-orders", BLOCKED)]).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "orders.out");
    assert_eq!(causes[0].holds_back, ["rush-orders"]);

    let source = "sources: { orders.out: { kind: test.source/scripted } }";
    applied(&core, entries(source)?).await?;
    all_run_except(&core, &[]).await?;
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The program that opens the instance again has no plugin for the reactions. A change of
/// one of them is refused. A change of another part is not, although `audit` and `email`
/// cannot be built.
#[tokio::test]
async fn t1_an_entry_whose_plugin_is_not_installed_is_refused_and_the_others_are_not(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = without_reactions(&scripts, SHOP).await?;
    all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;

    let entry = "reactions: { audit: { kind: test.reaction/scripted, inputs: [orders] } }";
    refuses(&core, &scripts, entry, "reactions.audit.kind").await?;

    let returns = "sources: { returns: { kind: test.source/scripted } }";
    applied(&core, entries(returns)?).await?;
    all_run_except(&core, &[("audit", PENDING), ("email", PENDING)]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn t1_a_change_is_not_refused_for_what_a_reader_requires() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    applied(&core, Request::removal("orders")).await?;
    all_run_except(&core, &[("big-orders", BLOCKED), ("rush-orders", BLOCKED)]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `orders` gives up the port that its readers name. Its own entry has no fault.
#[tokio::test]
async fn t1_a_producer_can_lose_a_port_that_a_reader_names() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let orders = "sources: { orders: { kind: test.source/scripted, config: { outputs: [paid] } } }";
    let named = SHOP.replace("[orders]", "[{ from: orders, port: out }]");
    applied(&core, yaml(&named)?).await?;
    applied(&core, entries(orders)?).await?;
    all_run_except(&core, &[("big-orders", BLOCKED), ("rush-orders", BLOCKED)]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `audit` keeps its index in `disk`, which is the store of the program. The index would be
/// lost if another kind of store took the name `disk` (T4). The refusal is at the entry of
/// the store.
#[tokio::test]
async fn t1_t4_a_change_of_a_store_that_loses_data_is_refused_at_the_store() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let audit = "audit: { kind: test.reaction/scripted,";
    let stored = format!("{audit} stateStore: disk, config: {{ needs: [indexStore] }},");
    let disk = "stateStores: { disk: { kind: drasi.state-store/application } }";
    let scripts = Scripts::new();
    let kinds = provider_kind(ResourceRole::StateStore, "drasi.state-store/test")?;
    let core = builder(&scripts, &(SHOP.replace(audit, &stored) + disk))
        .with_plugins(&Plugins::new(Arc::new(host_resources())).providers(kinds))
        .with_state_store("disk", on_disk(folder.path(), true)?)
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    all_run_except(&core, &[]).await?;
    let another = disk.replace("application", "test");
    refuses(&core, &scripts, &another, "stateStores.disk.kind").await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `disk` is there and has no archive: `big-orders` waits (T2), and nothing is refused.
#[tokio::test]
async fn t1_a_store_that_does_not_give_what_its_user_requires_is_no_fault() -> anyhow::Result<()> {
    let disk = "stateStores: { disk: { kind: drasi.state-store/memory, config: { enableArchive: false } } }";
    let text = with_queries(&[past("big-orders", "disk")], disk);
    let core = started(&Scripts::new(), &text).await?;
    all_run_except(&core, &[("big-orders", PENDING)]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
