// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stories of a restart with the real query in a logged graph, when the process ends at any
//! of its writes: 8, 9 and 10 of `lib/spec/background/tutorial-stories.md`. The same stories with
//! an orderly end are in `lib/tests/management/stories/`.
//!
//! A story runs once without a crash. Then it runs again for each write that it makes, and the
//! process ends at that write. The next process goes on with the story, and at the end all is as
//! it was without a crash.

mod graphs;

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{application::ResultsView, status::ComponentFilter};
use drasi_test_graph::{prelude::*, BEGINNING};
use serde_json::Value as Json;

/// A story: a graph, and what happens outside while it works.
trait Story: Sized {
    /// Its definition, which the stories with an orderly end have too.
    const FILE: &'static str;
    /// What the test adds to the text of the definition.
    const MORE: &'static str = "";

    /// The systems outside, before the graph starts.
    fn outside(graph: &TestGraph) -> Self;

    /// How often a table was read for starting data.
    fn loads(&self) -> usize;

    /// What happens after the graph has loaded.
    async fn happens(&mut self, run: &Run) -> Result<()>;

    /// Looks at the end without a crash, with which the others are compared. The stories with an
    /// orderly end look at each row.
    fn shows(end: &End);
}

/// One run of a story.
struct Run {
    graph: TestGraph,
    /// The store with the log.
    disk: Script,
    /// How often the process has ended at a write.
    crashes: Cell<usize>,
}

impl Run {
    /// Starts the graph. When the process ends meanwhile, the next one starts it too.
    async fn starts(&self) -> Result<()> {
        match self.graph.start().await {
            Err(_) if self.disk.crashed() => self.goes_on().await,
            started => started,
        }
    }

    /// Does this. When the process ends meanwhile, it does it again in the next one.
    async fn does(&self, work: impl AsyncFn() -> Result<()>) -> Result<()> {
        loop {
            match work().await {
                Err(_) if self.disk.crashed() => self.goes_on().await?,
                done => return done,
            }
        }
    }

    /// The next process begins.
    async fn goes_on(&self) -> Result<()> {
        self.crashes.set(self.crashes.get() + 1);
        self.graph.restart().await
    }

    /// Waits until the graph has processed everything.
    async fn rests(&self) -> Result<()> {
        self.does(async || self.graph.settled().await).await
    }
}

/// A table, and the source that follows it. The source gives the rows as its present state, and
/// it sends each change with its position in the log of the table. It writes that position into its
/// state with the change (C6), so the next process finds there what the store has (A16).
struct Table {
    source: Script,
    rows: BTreeMap<String, Change>,
    position: u64,
}

impl Table {
    /// The rows are one hour old.
    fn new(graph: &TestGraph, source: &str, rows: impl IntoIterator<Item = Node>) -> Self {
        let then = SourceTime::from_millis(BEGINNING.as_millis() - 3_600_000);
        let old = |row: Node| (row.id().to_owned(), Change::insert(row).at(then));
        let table = Self {
            source: graph.script(source),
            rows: rows.into_iter().map(old).collect(),
            position: 0,
        };
        table.shows();
        table
    }

    fn shows(&self) {
        let rows = self.rows.values().cloned();
        self.source.present_state_as_of(self.position, rows);
    }

    /// How often a reader has loaded the rows.
    fn loads(&self) -> usize {
        self.source.count(Hook::PresentState)
    }

    /// A row is changed, and the graph gets it once.
    async fn changes(&mut self, run: &Run, change: Change) -> Result<()> {
        if let Some(Item::Node(row)) = change.item() {
            let row = (row.id().to_owned(), Change::insert(row.clone()));
            self.rows.extend([row]);
        }
        self.position += 1;
        self.shows();
        run.does(async || {
            let out = self.source.outputs().await?;
            if out.state().get("position").await? == Some(self.position) {
                return Ok(());
            }
            let push = out.push("out", change.clone()).as_of(self.position);
            Ok(push.with_state("position", self.position).await?)
        })
        .await
    }
}

/// What is there when a story is over. The columns with a time are left out, because each new
/// process begins a few milliseconds later.
#[derive(Debug, PartialEq)]
struct End {
    /// The rows of every query.
    rows: Vec<String>,
    /// The rows in the results view that the definition has.
    dashboard: Vec<String>,
    /// What each test reaction got, by its inputs.
    got: BTreeMap<String, Vec<String>>,
    components: BTreeMap<String, LifecycleState>,
    needs_fixing: Vec<String>,
    /// How often a table was read again after the graph had loaded.
    loads: usize,
}

/// Tells the story, with this line in the script of the store. Returns also how often a table was
/// read again after the graph had loaded.
async fn told<S: Story>(crash: impl FnOnce(&Script)) -> Result<(Run, usize)> {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../lib/tests/fixtures/stories/"
    );
    let text = std::fs::read_to_string([folder, S::FILE].concat());
    let text = text.map_err(|error| Error::permanent(format!("{}: {error}", S::FILE)))?;
    let by_the_program = "kind: drasi.state-store/application";
    assert!(text.contains(by_the_program));
    let text = text.replace(by_the_program, "kind: test.state-store/scripted") + S::MORE;
    let graph = TestGraph::from_yaml(text).with_component::<ContinuousQuery>();
    let graph = graph.not_started().await?;
    let mut story = S::outside(&graph);
    let disk = graph.script("durable");
    crash(&disk);
    let crashes = Cell::default();
    let run = Run {
        graph,
        disk,
        crashes,
    };
    run.starts().await?;
    let loads = story.loads();
    story.happens(&run).await?;
    Ok((run, story.loads() - loads))
}

async fn end(run: &Run, loads: usize) -> Result<End> {
    let core = run.graph.core();
    let components = core.components(ComponentFilter::all()).await?;
    let of_kind = |kind: &str| {
        let has = |it: &&drasi_lib::status::ComponentInfo| it.kind.as_deref() == Some(kind);
        let names = components.iter().filter(has).map(|it| it.name.clone());
        names.collect::<Vec<_>>()
    };
    let mut got = BTreeMap::new();
    for reaction in of_kind("test.reaction/scripted") {
        received(&run.graph.script(&reaction), run.crashes.get(), &mut got);
    }
    let dashboard = match of_kind("drasi.reaction/results-view").first() {
        Some(name) => rows(&core.results_view(name)?).await?,
        None => Vec::new(),
    };
    let needs_fixing = core.needs_fixing().await?;
    let needs_fixing = needs_fixing.iter().map(ToString::to_string).collect();
    let queries = of_kind("drasi.continuous-model/query");
    let states = components.iter().map(|it| (it.name.clone(), it.state));
    let components = states.collect();
    let view = core.add_results_view("all-rows", queries).await?;
    Ok(End {
        rows: rows(&view).await?,
        dashboard,
        got,
        components,
        needs_fixing,
        loads,
    })
}

async fn rows(view: &ResultsView) -> Result<Vec<String>> {
    let rows = view.rows::<Json>().await?;
    let mut rows: Vec<_> = rows.into_iter().map(without_times).collect();
    rows.sort();
    Ok(rows)
}

fn without_times(mut row: Json) -> String {
    if let Json::Object(columns) = &mut row {
        columns.retain(|name, _| !name.ends_with("Timestamp"));
    }
    row.to_string()
}

/// Adds what the reaction got at each input. Each record comes once, in the order in which it was
/// sent. Only the one of the step that the store did not have at a crash comes again, before any
/// other.
fn received(reaction: &Script, crashes: usize, got: &mut BTreeMap<String, Vec<String>>) {
    let mut records = reaction.records();
    records.retain(|record| !record.is_starting_data());
    let all = records.len();
    records.dedup_by(|record, before| record.id() == before.id());
    assert!(all - records.len() <= crashes, "{records:?}");
    let ids: BTreeSet<_> = records.iter().map(|it| it.id().to_string()).collect();
    assert_eq!(ids.len(), records.len(), "{records:?}");
    let mut last: BTreeMap<String, Position> = BTreeMap::new();
    for record in &records {
        let at = record.id().position();
        if let Some(before) = last.insert(record.port().to_owned(), at) {
            let next = (before.epoch(), before.number() + 1);
            assert_eq!((at.epoch(), at.number()), next, "{records:?}");
        }
        // A query gives the rows of one record in no order.
        let mut lines: Vec<_> = record.changes().iter().map(line).collect();
        lines.sort();
        let input = format!("{}.{}", reaction.component(), record.port());
        got.entry(input).or_default().extend(lines);
    }
}

fn line(change: &Change) -> String {
    let row = |item: &Item| without_times(Json::Object(item.properties().into()));
    match (change.before().map(row), change.item().map(row)) {
        (None, Some(after)) => format!("+ {after}"),
        (Some(before), Some(after)) => format!("{before} > {after}"),
        (Some(before), None) => format!("- {before}"),
        (None, None) => format!("- {}", change.id()),
    }
}

/// Tells the story once for each of these writes, which `crash` makes the last one of a process, up
/// to the last write of the story. It prints the number of the write first, so a run that hangs has
/// told it too.
///
/// A test takes only some of the writes when all of them would take more than a minute. With each
/// second write the tests of a story together still leave the store with each number of writes:
/// `crash_at_write` with the even ones, and `crash_after_write` with the odd ones.
#[allow(clippy::print_stdout)]
async fn ends_at<S: Story>(
    crash: fn(&Script, u64),
    writes: impl Iterator<Item = u64>,
) -> Result<()> {
    let (run, loads) = told::<S>(|_| ()).await?;
    let without = end(&run, loads).await?;
    S::shows(&without);
    for n in writes {
        println!("the process ends at write {n}");
        let (run, loads) = told::<S>(|disk| crash(disk, n)).await?;
        if run.crashes.get() == 0 {
            break;
        }
        let end = end(&run, loads).await?;
        assert_eq!(end, without, "{}, write {n}", S::FILE);
    }
    Ok(())
}
