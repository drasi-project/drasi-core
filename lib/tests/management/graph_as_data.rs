// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The two sources that send the graph as graph data: `drasi.source/topology` and
//! `drasi.source/configuration-changes`. The program sees them as every other source.

use std::sync::Arc;

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{
    application::{on_change, RowChange},
    contract::prelude::*,
    status::Flow,
    Bootstrap, DrasiLib, DrasiLibBuilder, Entry, Query,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::component_creation_identity::{Store, StoreOwner};
use super::real_query::{in_time, settled};

/// A component of the graph, as a query on either source returns it.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct Known {
    name: String,
}

const COMPONENTS: &str = "MATCH (c:Component) RETURN c.name AS name";

async fn started(builder: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let core = builder.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

async fn names(core: &DrasiLib, view: &str) -> anyhow::Result<Vec<String>> {
    let view = core.results_view(view)?;
    let rows: Vec<Known> = in_time("the rows", view.rows()).await?;
    let mut names: Vec<_> = rows.into_iter().map(|row| row.name).collect();
    names.sort();
    Ok(names)
}

/// Waits until the view has these names: the graph sends what it is itself, so a settled
/// graph can have a record on its way.
async fn names_are(core: &DrasiLib, view: &str, expected: &[&str]) -> anyhow::Result<()> {
    let hand = core.results_view(view)?;
    // The rows first, and then each change after them.
    let mut rows: Vec<Known> = in_time("the rows", hand.rows()).await?;
    let mut changes = hand.changes::<Known>();
    loop {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        if rows
            .iter()
            .map(|row| row.name.as_str())
            .eq(expected.iter().copied())
        {
            return Ok(());
        }
        match in_time("the change", changes.next()).await.transpose()? {
            Some(RowChange::Added(row)) => rows.push(row),
            Some(RowChange::Removed(row)) => rows.retain(|known| *known != row),
            Some(RowChange::Updated { before, after }) => {
                rows.retain(|known| *known != before);
                rows.push(after);
            }
            None => anyhow::bail!("the view has gone with {rows:?}"),
        }
    }
}

#[tokio::test]
async fn b2_a_query_on_the_topology_has_the_graph_of_now_and_then_its_changes() -> anyhow::Result<()>
{
    let watch = DrasiLib::builder()
        .with_component::<ContinuousQuery>()
        .with_source("graph", Entry::kind("drasi.source/topology"))
        .with_continuous_model("known", Query::cypher(COMPONENTS).input("graph"));
    let core = started(watch).await?;
    core.add_results_view("names", ["known"]).await?;
    names_are(&core, "names", &["graph", "known", "names"]).await?;

    core.add_source("orders", Entry::program_input()).await?;
    names_are(&core, "names", &["graph", "known", "names", "orders"]).await?;

    // What changes while the source is stopped comes at its next start.
    core.stop_component("graph").await?;
    settled(&core).await?;
    core.remove_component("orders").await?;
    core.add_source("returns", Entry::program_input()).await?;
    settled(&core).await?;
    core.start_component("graph").await?;
    names_are(&core, "names", &["graph", "known", "names", "returns"]).await?;

    // So does what changes while it is switched off.
    core.set_flow("graph", Flow::Off).await?;
    settled(&core).await?;
    core.remove_component("returns").await?;
    settled(&core).await?;
    assert_eq!(
        names(&core, "names").await?,
        ["graph", "known", "names", "returns"]
    );
    core.set_flow("graph", Flow::On).await?;
    names_are(&core, "names", &["graph", "known", "names"]).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The relations of the topology join its nodes.
#[tokio::test]
async fn a_query_can_follow_the_flow_of_the_topology() -> anyhow::Result<()> {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Reads {
        from: String,
        to: String,
    }
    let reads =
        "MATCH (a:Component)-[:FLOWS_TO]->(b:Component) RETURN a.name AS from, b.name AS to";
    let watch = DrasiLib::builder()
        .with_component::<ContinuousQuery>()
        .with_source("graph", Entry::kind("drasi.source/topology"))
        .with_continuous_model("reads", Query::cypher(reads).input("graph"));
    let core = started(watch).await?;
    let view = core.add_results_view("lines", ["reads"]).await?;
    let mut rows: Vec<Reads> = in_time("the rows", view.rows()).await?;
    let mut changes = view.changes::<Reads>();
    while rows.len() < 2 {
        match in_time("the change", changes.next()).await.transpose()? {
            Some(RowChange::Added(row)) => rows.push(row),
            other => anyhow::bail!("{other:?} after {rows:?}"),
        }
    }
    rows.sort_by(|a, b| a.from.cmp(&b.from));
    let line = |from: &str, to: &str| Reads {
        from: from.to_owned(),
        to: to.to_owned(),
    };
    assert_eq!(rows, [line("graph", "reads"), line("reads", "lines")]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// What the source of configuration changes sends: the revision of each record, with the
/// names of the components that it adds.
#[component("example/writes-down")]
impl Reaction for WritesDown {
    type Settings = Nothing;

    fn ports(_: &Nothing, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: Nothing, _: &Build) -> Result<Self> {
        Err(drasi_lib::contract::Error::permanent(
            "only the program has the lines",
        ))
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let changes = record.changes().iter();
        let of = |label: &str, change: &Change| {
            change.is_insert() && change.item().and_then(|item| item.label()) == Some(label)
        };
        let revision = changes
            .clone()
            .find(|change| of("ConfigurationChange", change));
        let revision = revision.and_then(|change| change.whole_number("revision"));
        let added = changes.filter(|change| of("Component", change));
        let mut added: Vec<_> = added.filter_map(|change| change.text("name")).collect();
        added.sort_unstable();
        let line = (revision, added.join(" "));
        if record.is_starting_data() || revision.is_some() {
            let _ = self.0.send(line);
        }
        Ok(())
    }
}

#[derive(Settings)]
struct Nothing {}

type Line = (Option<i64>, String);

struct WritesDown(UnboundedSender<Line>);

fn journal(store: &Arc<Store>) -> (DrasiLibBuilder, UnboundedReceiver<Line>) {
    let (sent, lines) = unbounded_channel();
    let builder = DrasiLib::builder()
        .with_component_fn::<WritesDown>(move |_, _| Ok(WritesDown(sent.clone())))
        .with_configuration_store(Arc::new(StoreOwner(store.clone())));
    (builder, lines)
}

async fn next(lines: &mut UnboundedReceiver<Line>) -> Option<Line> {
    in_time("the line", lines.recv()).await
}

/// B2, B4: a reader starts from the configuration at a revision, and then it gets each
/// change after it once, also what was committed while the source was stopped.
#[tokio::test]
async fn b4_a_reader_of_the_configuration_gets_each_change_once() -> anyhow::Result<()> {
    let store = Arc::new(Store::default());
    let (program, mut lines) = journal(&store);
    let program = program
        .with_source("changes", Entry::kind("drasi.source/configuration-changes"))
        .with_reaction(
            "audit",
            Entry::kind(<WritesDown as Component>::KIND).input("changes"),
        );
    let core = started(program).await?;
    assert_eq!(
        next(&mut lines).await,
        Some((None, "audit changes".to_owned()))
    );

    let add = |name: &'static str| {
        let core = &core;
        async move {
            let added = core.add_source(name, Entry::program_input()).await?;
            anyhow::Ok(i64::try_from(added.revision)?)
        }
    };
    let orders = add("orders").await?;
    assert_eq!(
        next(&mut lines).await,
        Some((Some(orders), "orders".to_owned()))
    );

    core.stop_component("changes").await?;
    let returns = add("returns").await?;
    let refunds = add("refunds").await?;
    assert_eq!((returns, refunds), (orders + 1, orders + 2));
    settled(&core).await?;
    assert!(lines.try_recv().is_err());
    core.start_component("changes").await?;
    assert_eq!(
        next(&mut lines).await,
        Some((Some(returns), "returns".to_owned()))
    );
    assert_eq!(
        next(&mut lines).await,
        Some((Some(refunds), "refunds".to_owned()))
    );

    // A reader that comes later has it all in what it starts with.
    let late = Entry::kind(<WritesDown as Component>::KIND).input("changes");
    core.add_reaction("late", late).await?;
    settled(&core).await?;
    let mut got = [next(&mut lines).await, next(&mut lines).await];
    got.sort();
    let all = "audit changes late orders refunds returns".to_owned();
    assert_eq!(
        got,
        [Some((None, all)), Some((Some(refunds + 1), "late".to_owned()))]
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    assert!(lines.try_recv().is_err());
    Ok(())
}

/// The function of the program reads the source too, and `bootstrap: none` begins with the
/// next change.
#[tokio::test]
async fn b1_a_function_can_follow_the_configuration_from_now_on() -> anyhow::Result<()> {
    #[derive(Debug, Clone, PartialEq, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Accepted {
        revision: u64,
        from_revision: u64,
        mode: String,
    }
    let accepted = "MATCH (c:ConfigurationChange) RETURN c.revision AS revision, c.fromRevision AS fromRevision, c.mode AS mode";
    let (sent, mut got) = unbounded_channel();
    let tell = on_change(move |change: RowChange<Accepted>| {
        let _ = sent.send(change);
        async { Ok(()) }
    });
    let program = DrasiLib::builder()
        .with_component::<ContinuousQuery>()
        .with_source("changes", Entry::kind("drasi.source/configuration-changes"))
        .with_continuous_model("accepted", Query::cypher(accepted).input("changes"))
        .with_reaction("tell", tell.input("accepted").bootstrap(Bootstrap::None));
    let core = started(program).await?;
    let added = core.add_source("orders", Entry::program_input()).await?;
    let revision = added.revision;
    let row = Accepted {
        revision,
        from_revision: revision - 1,
        mode: "bestEffort".into(),
    };
    let change = in_time("the change", got.recv()).await;
    assert_eq!(change, Some(RowChange::Added(row)));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
