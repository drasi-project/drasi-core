// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The components that DrasiLib brings for the program itself: its input, its
//! function and its view of the results, with the real Continuous Query between them.

use crate::support::query::Plugins;
use std::sync::Arc;

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{
    application::{on_change, OnChange, ResultsView, RowChange},
    contract::{prelude::*, Error},
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    status::Flow,
    Bootstrap, DrasiError, DrasiLib, DrasiLibBuilder, Entry, Query,
};
use drasi_scripted_components::{Gate, Hook, Script, Scripts};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::component_creation_identity::{Store, StoreOwner};
use super::real_query::{in_time, settled, BIG_ORDERS};
use crate::support::wait_status;

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct Order {
    id: String,
    total: i64,
}

fn row(id: &str, total: i64) -> Order {
    let id = id.to_owned();
    Order { id, total }
}

fn order(id: &str, total: i64) -> Node {
    Node::new("Order", id).set("id", id).set("total", total)
}

// ---------------------------------------------------------------------
// The milestone: a graph with the components of the program only.
// ---------------------------------------------------------------------

#[tokio::test]
async fn g1_the_program_sends_orders_and_gets_the_rows_of_the_query() -> anyhow::Result<()> {
    let core = DrasiLib::builder()
        .with_component::<ContinuousQuery>()
        .build()
        .await?;
    in_time("the start", core.start()).await?;
    core.add_source("orders", Entry::program_input()).await?;
    let big_orders = Query::cypher(BIG_ORDERS)
        .input("orders")
        .bootstrap(Bootstrap::None);
    core.add_continuous_model("big-orders", big_orders).await?;
    let (sent, mut mails) = unbounded_channel();
    let mail = on_change(move |change: RowChange<Order>| {
        let sent = sent.clone();
        async move {
            let _ = sent.send(change);
            Ok(())
        }
    })
    .input("big-orders")
    .bootstrap(Bootstrap::None);
    core.add_reaction("email", mail).await?;
    settled(&core).await?;

    let orders = core.input("orders")?;
    orders.send(Change::insert(order("7", 150))).await?;
    let first = in_time("the mail", mails.recv()).await;
    assert_eq!(first, Some(RowChange::Added(row("7", 150))));

    // The view begins with the row that is there, and then it has each change.
    let big = core.add_results_view("dashboard", ["big-orders"]).await?;
    settled(&core).await?;
    let rows: Vec<Order> = in_time("the rows", big.rows()).await?;
    assert_eq!(rows, [row("7", 150)]);
    let mut changes = big.changes::<Order>();
    orders.send(Change::update(order("7", 200))).await?;
    let (before, after) = (row("7", 150), row("7", 200));
    let updated = RowChange::Updated { before, after };
    let change = in_time("the change", changes.next()).await;
    assert_eq!(change.transpose()?, Some(updated.clone()));
    let rows: Vec<Order> = in_time("the rows", big.rows()).await?;
    assert_eq!(rows, [row("7", 200)]);
    assert_eq!(in_time("the mail", mails.recv()).await, Some(updated));

    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The input of the program.
// ---------------------------------------------------------------------

/// `orders` and the query `big-orders` that reads it.
fn builder() -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_component::<ContinuousQuery>()
        .with_source("orders", Entry::program_input())
        .with_continuous_model("big-orders", Query::cypher(BIG_ORDERS).input("orders"))
}

async fn started(builder: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let core = builder.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

#[tokio::test]
async fn f3_the_program_hears_why_the_graph_refuses_a_change() -> anyhow::Result<()> {
    let core = builder().build().await?;
    let orders = core.input("orders")?;
    let send = |id: &str| in_time("the push", orders.send(Change::insert(order(id, 150))));
    let refused = send("1").await;
    assert!(matches!(refused, Err(PushError::NotRunning)), "{refused:?}");

    in_time("the start", core.start()).await?;
    settled(&core).await?;
    send("2").await?;
    core.set_flow("orders", Flow::Off).await?;
    settled(&core).await?;
    let refused = send("3").await;
    assert!(
        matches!(refused, Err(PushError::SwitchedOff(_))),
        "{refused:?}"
    );
    core.set_flow("orders", Flow::On).await?;
    settled(&core).await?;
    send("4").await?;

    core.stop_component("orders").await?;
    settled(&core).await?;
    let refused = send("5").await;
    assert!(matches!(refused, Err(PushError::NotRunning)), "{refused:?}");
    core.start_component("orders").await?;
    settled(&core).await?;
    send("6").await?;

    // The hand is for the component, and not for the name.
    core.remove_component("orders").await?;
    settled(&core).await?;
    let refused = send("7").await;
    assert!(matches!(refused, Err(PushError::NotRunning)), "{refused:?}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_name_that_is_no_input_of_the_program_is_refused() -> anyhow::Result<()> {
    let core = builder().build().await?;
    let error = core.input("returns").unwrap_err();
    assert!(matches!(error, DrasiError::NotFound { .. }), "{error}");
    let error = core.input("big-orders").unwrap_err().to_string();
    let expected = "`big-orders` is not of the kind `drasi.source/application`";
    assert!(error.contains(expected), "{error}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The function of the program.
// ---------------------------------------------------------------------

type Mails = UnboundedReceiver<RowChange<Order>>;

/// The entry of `email`, and what its function gets.
fn mail() -> (OnChange, Mails) {
    let (sent, mails) = unbounded_channel();
    let mail = on_change(move |change: RowChange<Order>| {
        let _ = sent.send(change);
        async { Ok(()) }
    });
    (mail.input("big-orders"), mails)
}

async fn next(mails: &mut Mails) -> Option<RowChange<Order>> {
    in_time("the mail", mails.recv()).await
}

/// After a restart the entry comes from the store, and only the program has the
/// function.
#[tokio::test]
async fn a_function_that_the_program_does_not_give_again_is_in_the_list() -> anyhow::Result<()> {
    let store = Arc::new(Store::default());
    let (email, mut mails) = mail();
    let empty = || {
        DrasiLib::builder()
            .with_component::<ContinuousQuery>()
            .with_configuration_store(Arc::new(StoreOwner(store.clone())))
    };
    let core = started(empty()).await?;
    core.add_source("orders", Entry::program_input()).await?;
    let big_orders = Query::cypher(BIG_ORDERS).input("orders");
    core.add_continuous_model("big-orders", big_orders).await?;
    core.add_reaction("email", email).await?;
    settled(&core).await?;
    core.input("orders")?
        .send(Change::insert(order("7", 150)))
        .await?;
    assert_eq!(
        next(&mut mails).await,
        Some(RowChange::Added(row("7", 150)))
    );
    in_time("the shutdown", core.shutdown()).await.result?;

    let core = started(empty()).await?;
    wait_status(&core, "email", LifecycleState::Pending).await;
    let fix = core.needs_fixing().await?;
    let missing = fix.iter().find(|cause| cause.component == "email");
    let missing = missing.map(|cause| cause.problem.to_string());
    assert_eq!(missing.as_deref(), Some("its function is missing"));
    in_time("the shutdown", core.shutdown()).await.result?;

    let (email, mut mails) = mail();
    let core = started(empty().with_reaction("email", email)).await?;
    core.input("orders")?
        .send(Change::insert(order("8", 200)))
        .await?;
    assert_eq!(
        next(&mut mails).await,
        Some(RowChange::Added(row("8", 200)))
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_refused_reaction_does_not_take_the_function_of_another() -> anyhow::Result<()> {
    let (email, mut mails) = mail();
    let core = started(builder().with_reaction("email", email)).await?;
    let (other, mut others) = mail();
    let error = core.add_reaction("email", other).await.unwrap_err();
    assert!(matches!(error, DrasiError::NameTaken { .. }), "{error}");
    // A new object asks for the function again.
    core.stop_component("email").await?;
    core.start_component("email").await?;
    settled(&core).await?;
    let orders = core.input("orders")?;
    orders.send(Change::insert(order("7", 150))).await?;
    assert_eq!(
        next(&mut mails).await,
        Some(RowChange::Added(row("7", 150)))
    );
    assert!(others.try_recv().is_err());
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A source does not say what a row was before, and a query does.
#[tokio::test]
async fn an_update_without_its_row_before_fails_the_function() -> anyhow::Result<()> {
    let (email, mut mails) = mail();
    let core = started(builder().with_reaction("email", email)).await?;
    let plain = on_change(|_: RowChange<Order>| async { Ok(()) }).input("orders");
    core.add_reaction("plain", plain).await?;
    settled(&core).await?;
    let orders = core.input("orders")?;
    orders.send(Change::insert(order("7", 150))).await?;
    orders.send(Change::update(order("7", 200))).await?;
    wait_status(&core, "plain", LifecycleState::Failed).await;
    let failure = core.component("plain").await?.failure;
    let cause = failure.map(|failure| failure.cause).unwrap_or_default();
    assert!(cause.contains("does not say what it was before"), "{cause}");
    let (before, after) = (row("7", 150), row("7", 200));
    assert_eq!(
        next(&mut mails).await,
        Some(RowChange::Added(before.clone()))
    );
    let updated = RowChange::Updated { before, after };
    assert_eq!(next(&mut mails).await, Some(updated));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The components of the program run in its own process.
#[tokio::test]
async fn a_component_of_the_program_cannot_be_isolated() -> anyhow::Result<()> {
    let isolated = "version: 1
sources:
  orders: { kind: drasi.source/application, isolation: other }
";
    let core = DrasiLib::builder().build().await?;
    let isolated = GraphDefinition::from_yaml(isolated)?;
    let error = core.apply(isolated).await.unwrap_err().to_string();
    let expected = "`orders` requires this process";
    assert!(error.contains(expected), "{error}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The view of the results.
// ---------------------------------------------------------------------

/// The rows have no order, so the test gives them one.
async fn rows(view: &ResultsView) -> drasi_lib::Result<Vec<Order>> {
    let mut rows: Vec<Order> = in_time("the rows", view.rows()).await?;
    rows.sort_by_key(|row| row.total);
    Ok(rows)
}

/// B2: a view starts from the present state of its input, and at each start it has the
/// rows of now, each of them once.
#[tokio::test]
async fn b2_a_view_has_the_rows_of_now_after_each_start() -> anyhow::Result<()> {
    let core = started(builder()).await?;
    let orders = core.input("orders")?;
    for (id, total) in [("7", 150), ("8", 50), ("9", 200)] {
        orders.send(Change::insert(order(id, total))).await?;
    }
    let big = core.add_results_view("dashboard", ["big-orders"]).await?;
    assert_eq!(rows(&big).await?, [row("7", 150), row("9", 200)]);
    let mut changes = big.changes::<Order>();

    core.stop_component("dashboard").await?;
    settled(&core).await?;
    let error = rows(&big).await.unwrap_err().to_string();
    assert!(error.contains("does not run"), "{error}");
    orders.send(Change::update(order("7", 50))).await?;
    orders.send(Change::insert(order("10", 300))).await?;
    core.start_component("dashboard").await?;
    settled(&core).await?;
    // The same view by its name.
    let again = core.results_view("dashboard")?;
    assert_eq!(rows(&again).await?, [row("9", 200), row("10", 300)]);

    // The stream has also what the view missed while it was stopped.
    orders.send(Change::update(order("9", 50))).await?;
    for expected in [
        RowChange::Removed(row("7", 150)),
        RowChange::Added(row("10", 300)),
        RowChange::Removed(row("9", 200)),
    ] {
        let change = in_time("the change", changes.next()).await.transpose()?;
        assert_eq!(change, Some(expected));
    }
    assert_eq!(rows(&big).await?, [row("10", 300)]);

    core.remove_component("dashboard").await?;
    settled(&core).await?;
    let end = in_time("the end", changes.next()).await.transpose()?;
    assert_eq!(end, None);
    let error = rows(&big).await.unwrap_err();
    assert!(matches!(error, DrasiError::NotFound { .. }), "{error}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

const HELD: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
";

/// A view of `orders`, which loads and has not all of its starting data.
async fn a_view_that_loads(scripts: &Scripts) -> anyhow::Result<(DrasiLib, ResultsView, Gate)> {
    let orders = scripts.script("orders");
    orders.present_state([Change::insert(order("7", 150))]);
    let gate = orders.hold(Hook::DataEnd);
    let core = started(super::real_query::builder(scripts, HELD)).await?;
    let view = core.add_results_view("dashboard", ["orders"]).await?;
    gate.entered().await.map_err(anyhow::Error::msg)?;
    settled(&core).await?;
    Ok((core, view, gate))
}

/// B2: the rows come when the view has all of its starting data, and not before.
#[tokio::test]
async fn b2_the_rows_wait_for_the_end_of_the_load() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (core, view, gate) = a_view_that_loads(&scripts).await?;
    let mut waits = Box::pin(rows(&view));
    assert!(futures::poll!(&mut waits).is_pending());
    settled(&core).await?;
    assert!(futures::poll!(&mut waits).is_pending());
    gate.release();
    assert_eq!(waits.await?, [row("7", 150)]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// What happens to the view while its rows are waited for.
async fn while_the_rows_wait<E>(
    happens: impl AsyncFnOnce(&DrasiLib, &Script, Gate) -> Result<(), E>,
) -> anyhow::Result<DrasiError>
where
    anyhow::Error: From<E>,
{
    let scripts = Scripts::new();
    let (core, view, gate) = a_view_that_loads(&scripts).await?;
    let mut waits = Box::pin(rows(&view));
    assert!(futures::poll!(&mut waits).is_pending());
    let orders = scripts.script("orders");
    let (answer, happened) = tokio::join!(waits, happens(&core, &orders, gate));
    happened?;
    in_time("the shutdown", core.shutdown()).await.result?;
    match answer {
        Ok(rows) => anyhow::bail!("the view has rows: {rows:?}"),
        Err(error) => Ok(error),
    }
}

#[tokio::test]
async fn the_rows_of_a_view_that_is_stopped_are_an_error() -> anyhow::Result<()> {
    let stop = async |core: &DrasiLib, _: &Script, _| core.stop_component("dashboard").await;
    let error = while_the_rows_wait(stop).await?;
    assert!(error.to_string().contains("does not run"), "{error}");
    Ok(())
}

#[tokio::test]
async fn the_rows_of_a_view_that_is_switched_off_are_an_error() -> anyhow::Result<()> {
    let off = async |core: &DrasiLib, _: &Script, _| core.set_flow("dashboard", Flow::Off).await;
    let error = while_the_rows_wait(off).await?;
    assert!(error.to_string().contains("does not run"), "{error}");
    Ok(())
}

#[tokio::test]
async fn the_rows_of_a_view_that_fails_are_an_error() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    let gate = orders.hold(Hook::PresentState);
    orders.fail_next(Hook::DataEnd, Error::permanent("the shop is closed"));
    let core = started(super::real_query::builder(&scripts, HELD)).await?;
    let view = core.add_results_view("dashboard", ["orders"]).await?;
    gate.entered().await.map_err(anyhow::Error::msg)?;
    let mut waits = Box::pin(rows(&view));
    assert!(futures::poll!(&mut waits).is_pending());
    gate.release();
    let error = waits.await.unwrap_err();
    assert!(error.to_string().contains("does not run"), "{error}");
    wait_status(&core, "dashboard", LifecycleState::Failed).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn the_rows_of_a_view_that_is_removed_are_an_error() -> anyhow::Result<()> {
    let remove = async |core: &DrasiLib, _: &Script, _| {
        let removed = core.remove_component("dashboard").await;
        removed.map(drop)
    };
    let error = while_the_rows_wait(remove).await?;
    assert!(matches!(error, DrasiError::NotFound { .. }), "{error}");
    Ok(())
}

/// Also for a view that has never run: the instance was not started.
#[tokio::test]
async fn the_rows_end_with_the_instance() -> anyhow::Result<()> {
    let end = async |core: &DrasiLib, _: &Script, _| core.shutdown().await.result;
    let error = while_the_rows_wait(end).await?;
    assert!(matches!(error, DrasiError::ShutDown), "{error}");

    let core = super::real_query::builder(&Scripts::new(), HELD)
        .build()
        .await?;
    let view = core.add_results_view("dashboard", ["orders"]).await?;
    let mut waits = Box::pin(rows(&view));
    assert!(futures::poll!(&mut waits).is_pending());
    let (answer, ended) = tokio::join!(waits, core.shutdown());
    ended.result?;
    let error = answer.unwrap_err();
    assert!(matches!(error, DrasiError::ShutDown), "{error}");
    Ok(())
}

/// Nothing is lost and nothing comes twice between the rows and the stream.
#[tokio::test]
async fn a_stream_goes_on_where_the_rows_ended() -> anyhow::Result<()> {
    let builder = DrasiLib::builder().with_source("orders", Entry::program_input());
    let core = started(builder).await?;
    let all = core.add_results_view("all-orders", ["orders"]).await?;
    settled(&core).await?;
    let orders = core.input("orders")?;
    let sends = async {
        for id in 0..200 {
            let sent = orders
                .send(Change::insert(order(&id.to_string(), id)))
                .await;
            sent.expect("the input runs");
            tokio::task::yield_now().await;
        }
    };
    let reads = async {
        tokio::task::yield_now().await;
        let mut got = rows(&all).await.expect("the rows");
        let mut changes = all.changes::<Order>();
        while got.len() < 200 {
            match in_time("the change", changes.next()).await {
                Some(Ok(RowChange::Added(row))) => got.push(row),
                other => panic!("{other:?}"),
            }
        }
        got
    };
    let ((), mut got) = tokio::join!(sends, reads);
    got.sort_by_key(|row| row.total);
    let expected: Vec<_> = (0..200).map(|id| row(&id.to_string(), id)).collect();
    assert_eq!(got, expected);

    // A change of a row that has none before gets it from the view.
    let mut changes = all.changes::<Order>();
    orders.send(Change::update(order("7", 1000))).await?;
    let change = in_time("the change", changes.next()).await.transpose()?;
    let (before, after) = (row("7", 7), row("7", 1000));
    assert_eq!(change, Some(RowChange::Updated { before, after }));
    in_time("the shutdown", core.shutdown()).await.result?;
    let end = in_time("the end", changes.next()).await.transpose()?;
    assert_eq!(end, None);
    Ok(())
}

// ---------------------------------------------------------------------
// A type of the program whose objects need something of the program.
// ---------------------------------------------------------------------

/// The settings of [`Printer`].
#[derive(Settings)]
struct PrinterSettings {
    /// Comes before each line.
    title: String,
}

/// Prints each row on the paper of the program.
struct Printer {
    title: String,
    paper: tokio::sync::mpsc::UnboundedSender<String>,
}

#[component("example/printer")]
impl Reaction for Printer {
    type Settings = PrinterSettings;

    fn ports(_: &PrinterSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: PrinterSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program has the paper"))
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        for change in record.changes() {
            let _ = self.paper.send(format!("{} {}", self.title, change.id()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn the_program_builds_the_objects_of_its_own_type() -> anyhow::Result<()> {
    let (paper, mut lines) = unbounded_channel();
    let printer = Entry::kind(<Printer as Component>::KIND).input("orders");
    let program = DrasiLib::builder()
        .with_component_fn::<Printer>(move |settings, build| {
            let title = format!("{} of {}", settings.title, build.name);
            let paper = paper.clone();
            Ok(Printer { title, paper })
        })
        .with_source("orders", Entry::program_input())
        .with_reaction("printer", printer.setting("title", "order"));
    let core = started(program).await?;
    let orders = core.input("orders")?;
    orders.send(Change::insert(order("7", 150))).await?;
    let line = in_time("the line", lines.recv()).await;
    assert_eq!(line.as_deref(), Some("order of printer 7"));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// Settings that are numbers: one that a definition must give and one that it can leave
/// out.
#[derive(Settings, Debug, PartialEq)]
struct PageSettings {
    lines: i64,
    pages: Option<i64>,
}

/// Prints pages of a fixed size.
struct Pages;

#[component("example/pages")]
impl Reaction for Pages {
    type Settings = PageSettings;

    fn ports(_: &PageSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: PageSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program sees the settings"))
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// A number whose environment variable is not set refuses nothing: the component waits,
/// and each cause names a setting and its reference. A definition that gives the values
/// builds the component, with the numbers (T2, P13).
#[tokio::test]
async fn a_number_whose_variable_is_not_set_makes_the_component_wait() -> anyhow::Result<()> {
    std::env::set_var("PAGES_SET", "12");
    let (built, mut settings) = unbounded_channel();
    let program = DrasiLib::builder()
        .with_component_fn::<Pages>(move |settings, _| {
            let _ = built.send(settings);
            Ok(Pages)
        })
        .with_plugins(&Plugins::new(Arc::new(
            crate::support::definition::host_resources(),
        )))
        .with_source("orders", Entry::program_input());
    let core = started(program).await?;
    let with = |lines: &str, pages: &str| {
        GraphDefinition::from_yaml(&format!(
            "version: 1\nsources:\n  orders: {{kind: drasi.source/application}}\nreactions:\n  printer: {{kind: example.reaction/pages, inputs: [orders], config: {{lines: \"{lines}\", pages: \"{pages}\"}}}}\n"
        ))
    };
    let unset = with("${env:PAGES_NOT_SET}", "${env:PAGES_NOT_SET_EITHER}")?;
    let told = |causes: &[drasi_lib::status::Cause]| -> Vec<String> {
        causes.iter().map(|cause| cause.to_string()).collect()
    };
    let cause = |variable: &str, setting: &str| {
        format!(
            "printer: `${{env:{variable}}}` has no value, because the environment variable \
             {variable} is not set (`config.{setting}` names it)"
        )
    };
    let causes = [cause("PAGES_NOT_SET_EITHER", "pages"), cause("PAGES_NOT_SET", "lines")];
    let validation = core.validate(&unset).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert_eq!(told(&validation.will_wait), causes);

    core.apply(unset).await?;
    settled(&core).await?;
    assert_eq!(
        core.component("printer").await?.state,
        LifecycleState::Pending
    );
    assert_eq!(told(&core.needs_fixing().await?), causes);
    assert!(settings.try_recv().is_err(), "nothing is built");

    core.apply(with("${env:PAGES_SET}", "${env:PAGES_NOT_SET:-7}")?)
        .await?;
    wait_status(&core, "printer", LifecycleState::Running).await;
    let numbers = PageSettings {
        lines: 12,
        pages: Some(7),
    };
    assert_eq!(in_time("the build", settings.recv()).await, Some(numbers));
    assert!(core.needs_fixing().await?.is_empty());
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
