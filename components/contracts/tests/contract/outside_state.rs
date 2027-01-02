// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.6 A source whose state is in an outside system.

use std::{collections::BTreeMap, sync::Mutex};

use drasi_contracts::{contract::testing::LoneComponent, sync::MutexExt};
use futures::stream::BoxStream;

use drasi_plugin_sdk::prelude::*;

#[derive(Settings)]
pub struct TableSettings {
    url: String,
    #[setting(secret, keeps_data)]
    password: Secret,
}

/// Sends each change of the table `orders`, and gives the table as its present state.
pub struct OrderTable {
    settings: TableSettings,
    /// The name under which the database keeps its log for this source.
    place: String,
    /// The end of the log when the source started.
    end: u64,
    db: Option<OrderDb>,
}

#[component("example/order-table")]
impl Source for OrderTable {
    type Settings = TableSettings;

    fn ports(_: &TableSettings, ports: &mut Ports) -> Result<()> {
        ports
            .output("orders")
            .schema(Schema::node("Order").property("total", PropertyType::Float));
        Ok(())
    }

    fn build(settings: TableSettings, build: &Build) -> Result<Self> {
        let place = build.component_id.to_string();
        Ok(Self {
            settings,
            place,
            end: 0,
            db: None,
        })
    }

    async fn start(&mut self) -> Result<()> {
        let db = self.open().await?;
        // Before any reader can ask for the table: from here on the database keeps its log.
        db.keep_log_for(&self.place).await?;
        self.end = db.end_of_log().await?;
        self.db = Some(db);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let db = self.db()?;
        // The graph has no place for a source that is new or begins again.
        let from: u64 = out.state().get("log").await?.unwrap_or(self.end);
        let Some(mut log) = db.log_after(from).await? else {
            // It never comes back, so the graph must not try again.
            let gone = format!("the database has no log after {from} any more");
            return Err(Error::permanent(gone));
        };
        while let Some(commit) = log.next().await {
            let commit = commit?;
            out.push("orders", commit.changes)
                .as_of(commit.end)
                .with_state("log", commit.end)
                .await?;
            db.has_read(&self.place, commit.end).await?; // the graph has it
        }
        Err(Error::retryable("the log of the database ended"))
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        let table = self.db()?.read_all().await?; // one read, as the table is at `table.at` in the log
        Ok(Present::from(table.rows).as_of(table.at))
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        if data == Data::Keep {
            return Ok(());
        }
        // It leaves the graph. An object that has never started has no database yet.
        let db = match self.db.take() {
            Some(db) => db,
            None => self.open().await?,
        };
        db.keep_no_log_for(&self.place).await
    }
}

impl OrderTable {
    async fn open(&self) -> Result<OrderDb> {
        OrderDb::open(&self.settings.url, self.settings.password.reveal()).await
    }

    fn db(&self) -> Result<&OrderDb> {
        self.db
            .as_ref()
            .ok_or_else(|| Error::permanent("not started"))
    }
}

/// The databases of the tests, by their `url`.
static DATABASES: Mutex<BTreeMap<String, OrderLog>> = Mutex::new(BTreeMap::new());

/// Each commit writes one order, whose id is a tenth of its place in the log.
#[derive(Default)]
struct OrderLog {
    commits: Vec<u64>,
    /// The log has nothing at or before this place any more.
    dropped: u64,
    /// How far each reader of the log has read.
    readers: BTreeMap<String, u64>,
}

/// The database of the example: a table and its log. It is the author's.
struct OrderDb(String);

struct Commit {
    changes: Changes,
    end: u64,
}

struct Table {
    at: u64,
    rows: BoxStream<'static, Result<Change>>,
}

fn row(id: u64) -> Change {
    Change::insert(Node::new("Order", id.to_string()).set("total", id as f64))
}

impl OrderDb {
    async fn open(url: &str, password: &str) -> Result<Self> {
        match password {
            "secret" => Ok(Self(url.to_owned())),
            _ => Err(Error::permanent("no such user")),
        }
    }

    fn log<T>(&self, work: impl FnOnce(&mut OrderLog) -> T) -> T {
        work(DATABASES.lock_recover().entry(self.0.clone()).or_default())
    }

    /// A commit at this place, from another program.
    fn commit(&self, at: u64) {
        self.log(|log| log.commits.push(at));
    }

    /// Makes the place at the end of the log, or finds the one that is there.
    async fn keep_log_for(&self, reader: &str) -> Result<()> {
        self.log(|log| {
            let end = log.commits.last().copied().unwrap_or(0);
            log.readers.entry(reader.to_owned()).or_insert(end);
        });
        Ok(())
    }

    async fn keep_no_log_for(&self, reader: &str) -> Result<()> {
        self.log(|log| log.readers.remove(reader));
        Ok(())
    }

    async fn has_read(&self, reader: &str, up_to: u64) -> Result<()> {
        self.log(|log| log.readers.insert(reader.to_owned(), up_to));
        Ok(())
    }

    async fn end_of_log(&self) -> Result<u64> {
        Ok(self.log(|log| log.commits.last().copied().unwrap_or(0)))
    }

    /// None when the log has begun after this place.
    async fn log_after(&self, from: u64) -> Result<Option<BoxStream<'static, Result<Commit>>>> {
        let (dropped, commits) = self.log(|log| (log.dropped, log.commits.clone()));
        if dropped > from {
            return Ok(None);
        }
        let commits = commits.into_iter().filter(move |at| *at > from).map(|end| {
            Ok(Commit {
                changes: row(end / 10).into(),
                end,
            })
        });
        Ok(Some(futures::stream::iter(commits).boxed()))
    }

    async fn read_all(&self) -> Result<Table> {
        let commits = self.log(|log| log.commits.clone());
        let at = commits.last().copied().unwrap_or(0);
        let rows = commits.into_iter().map(|at| Ok(row(at / 10)));
        Ok(Table {
            at,
            rows: futures::stream::iter(rows).boxed(),
        })
    }
}

fn settings(url: &str) -> serde_json::Value {
    serde_json::json!({ "url": url, "password": "secret" })
}

/// The database of one test, with a commit at 10, and its source.
fn table(url: &str) -> Result<(OrderDb, LoneComponent)> {
    let db = OrderDb(url.to_owned());
    db.commit(10);
    Ok((db, LoneComponent::of::<OrderTable>(settings(url))?))
}

#[tokio::test]
async fn b4_the_table_and_each_push_say_where_they_stand_in_the_log() -> Result<()> {
    let (db, mut graph) = table("b4")?;
    graph.start().await?;
    db.commit(20);
    // `run` has read nothing yet, and `present_state` does not wait for it.
    let (position, rows) = graph.present_state("orders").await?;
    assert_eq!((position, rows), (Some(20), vec![row(1), row(2)]));

    // It goes on after the place that `start` took, and not from the start of the log.
    db.commit(30);
    let ended = graph.run_until("orders", 3).await.unwrap_err();
    assert_eq!(ended.to_string(), "the log of the database ended");
    let side = graph.side();
    assert_eq!(side.sent("orders"), [row(2), row(3)]);
    let positions = side.log_positions("orders");
    assert_eq!(positions, [Some(20), Some(30)]);
    // What the graph does for a reader: it skips what the table has.
    let records = side.records("orders").into_iter().zip(positions);
    let after = records.filter(|(_, at)| *at > position);
    let after: Vec<_> = after.map(|(changes, _)| changes).collect();
    assert_eq!(after, [vec![row(3)]]);
    assert_eq!(graph.state().get::<u64>("log").await?, Some(30));
    // The database can drop its log up to there.
    assert_eq!(db.log(|log| log.readers.values().copied().next()), Some(30));
    graph.dispose(Data::Erase).await?;
    assert!(db.log(|log| log.readers.is_empty()));
    Ok(())
}

/// The program in which it ran has ended, and it is removed before the next one has started it.
#[tokio::test]
async fn p10_an_object_that_never_started_erases_what_is_outside() -> Result<()> {
    let (db, mut graph) = table("p10")?;
    graph.start().await?;
    graph.rebuild(settings("p10"))?;
    assert_eq!(db.log(|log| log.readers.len()), 1);
    graph.dispose(Data::Erase).await?;
    assert_eq!(db.log(|log| log.readers.len()), 0);
    Ok(())
}

#[tokio::test]
async fn b6_a_source_that_begins_again_sends_nothing_old() -> Result<()> {
    let (db, mut graph) = table("b6")?;
    graph.start().await?;
    db.commit(20);
    graph.run_until("orders", 1).await?;
    db.commit(30);
    graph.begin_again(settings("b6")).await?;
    graph.start().await?;
    db.commit(40);
    graph.run_until("orders", 2).await?;
    assert_eq!(graph.side().sent("orders"), [row(2), row(4)]);
    Ok(())
}

#[tokio::test]
async fn g2_a_log_that_is_gone_is_a_failure_that_the_graph_does_not_retry() -> Result<()> {
    let (db, mut graph) = table("g2")?;
    graph.start().await?;
    db.commit(20);
    graph.run_until("orders", 1).await?;
    db.commit(30);
    db.log(|log| log.dropped = 30);
    let gone = graph.run().await.unwrap_err();
    assert!(!gone.is_retryable());
    assert_eq!(
        gone.to_string(),
        "the database has no log after 20 any more"
    );
    // The way out of the person.
    graph.begin_again(settings("g2")).await?;
    graph.start().await?;
    db.commit(40);
    graph.run_until("orders", 2).await
}

#[tokio::test]
async fn b4_one_position_is_for_every_port_of_a_push() -> Result<()> {
    let graph = LoneComponent::started::<Two>(serde_json::json!({})).await?;
    graph.run().await?;
    assert_eq!(graph.side().log_positions("orders"), [Some(7), Some(8)]);
    assert_eq!(graph.side().log_positions("lines"), [Some(7)]);
    Ok(())
}

#[derive(Settings)]
struct Two {}

#[component("example/two")]
impl Source for Two {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        ports.output("lines");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        out.push("orders", row(1))
            .as_of(7)
            .and("lines", row(2))
            .await?;
        out.push("orders", row(3)).as_of(8).await?;
        Ok(())
    }
}

#[tokio::test]
async fn f1_a_source_that_does_not_run_or_is_switched_off_is_not_asked_for_its_state() -> Result<()>
{
    let refused = async |graph: &LoneComponent| {
        let refused = graph.present_state("orders").await;
        refused.err().map(|error| error.to_string())
    };
    let (_, mut graph) = table("f1")?;
    let why = refused(&graph).await.unwrap_or_default();
    assert!(why.contains("not started"), "{why}");
    graph.start().await?;
    graph.side().switch_off("maintenance");
    let why = refused(&graph).await.unwrap_or_default();
    assert!(why.contains("maintenance"), "{why}");
    graph.side().switch_on();
    assert_eq!(refused(&graph).await, None);
    Ok(())
}
