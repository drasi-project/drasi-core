// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What every story needs: the few lines of a host program, and the systems outside.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{
    application::ResultsView,
    contract::prelude::*,
    definition::{GraphDefinition, GraphDefinitionExt},
    graph::LifecycleState,
    management::{ApplyOutcome, ChangeRequest},
    status::{ChangeEnd, LogSelector},
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{
    Hook, Script, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts,
};
use futures::StreamExt;
use serde_json::Value as Json;

use crate::component_creation_identity::{Store, StoreOwner};
pub use crate::real_query::in_time;
pub use crate::support::scripted_instance::numbers;

/// For what does not come.
const LIMIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------
// The program.
// ---------------------------------------------------------------------

/// The definition file `name` of the stories.
pub fn file(name: &str) -> PathBuf {
    let stories = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stories");
    PathBuf::from(stories).join(name)
}

pub fn definition(name: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_path(file(name))?)
}

/// A program with the kinds that the stories use.
pub fn program(scripts: &Scripts) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ContinuousQuery>()
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedReaction>()
}

/// Builds the instance, starts it, and waits until the graph has settled.
pub async fn started(program: DrasiLibBuilder) -> anyhow::Result<DrasiLib> {
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settled(&core).await?;
    Ok(core)
}

/// Waits until the graph has settled on the configuration of now.
pub async fn settled(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.configuration()?.revision;
    in_time("the graph", core.settled(revision)).await?;
    Ok(())
}

/// Waits until the graph has carried out its changes and has processed all the data that it
/// can process.
pub async fn at_rest(core: &DrasiLib) -> anyhow::Result<()> {
    settled(core).await?;
    in_time("the data", core.idle()).await?;
    Ok(())
}

/// Sends the change, and waits until the graph has carried it out.
pub async fn done(core: &DrasiLib, change: ChangeRequest<'_, ApplyOutcome>) -> anyhow::Result<()> {
    let revision = change.await?.revision;
    let settled = in_time("the change", core.settled(revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    Ok(())
}

/// Everything that waits is processed, and then the instance ends.
pub async fn shut_down(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

pub async fn state(core: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(core.component(name).await?.state)
}

pub async fn all_run(core: &DrasiLib, names: &[&str]) -> anyhow::Result<()> {
    for name in names {
        assert_eq!(state(core, name).await?, LifecycleState::Running, "{name}");
    }
    Ok(())
}

/// What needs fixing, as a program prints it.
pub async fn needs_fixing(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let causes = core.needs_fixing().await?;
    Ok(causes.iter().map(ToString::to_string).collect())
}

/// Waits until the log of the component `name` has a line with this text.
pub async fn logged(core: &DrasiLib, name: &str, text: &str) -> anyhow::Result<()> {
    let log = core.logs(LogSelector::Component(name.to_owned())).await?;
    let mut log = std::pin::pin!(log);
    in_time(text, async {
        while !log
            .next()
            .await
            .context("the log has ended")?
            .message
            .contains(text)
        {}
        Ok(())
    })
    .await
}

/// The rows of `query`, as the command `demo.py results` of the tutorials shows them: a
/// view of the results is added, read and removed. A change of the data takes its time,
/// so the view follows the changes until it has these rows.
pub async fn shows(core: &DrasiLib, query: &str, expected: &[&str]) -> anyhow::Result<()> {
    let view = core.add_results_view("results", [query]).await?;
    let mut last = Vec::new();
    let expected = sorted(expected.iter().map(ToString::to_string).collect());
    let shown = tokio::time::timeout(LIMIT, async {
        last = lines(&view).await?;
        let mut changes = view.changes::<Json>();
        while last != expected {
            let change = changes.next().await;
            change.context("the view has ended")??;
            last = lines(&view).await?;
        }
        anyhow::Ok(())
    })
    .await;
    match shown {
        Ok(shown) => shown?,
        Err(_) => anyhow::bail!("{query} has {last:#?}\nand not {expected:#?}"),
    }
    done(core, core.remove_component("results")).await
}

async fn lines(view: &ResultsView) -> anyhow::Result<Vec<String>> {
    let rows: Vec<Json> = view.rows().await?;
    Ok(sorted(rows.iter().map(Json::to_string).collect()))
}

/// Rows have no order, and neither have records of two senders.
pub fn sorted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    lines
}

/// A store that keeps the configuration of an instance for the next process.
#[derive(Clone, Default)]
pub struct ConfigurationFile(Arc<Store>);

impl ConfigurationFile {
    pub fn open(&self) -> Arc<StoreOwner> {
        Arc::new(StoreOwner(self.0.clone()))
    }
}

// ---------------------------------------------------------------------
// The systems outside.
// ---------------------------------------------------------------------

/// A database, and the source that follows it. The source gives the rows of the
/// database as its present state, and sends each change of its log.
pub struct Database {
    source: Script,
    rows: BTreeMap<String, Change>,
    log: Vec<Change>,
    /// How much of the log the source has sent.
    sent: usize,
    /// How often the source has begun to follow the log.
    runs: usize,
}

impl Database {
    /// The database that the source `name` follows. Its rows are one hour old.
    pub fn behind(scripts: &Scripts, name: &str, rows: impl IntoIterator<Item = Node>) -> Self {
        let then = now().saturating_sub(3_600_000);
        let old = |row: Node| Change::insert(row).at(SourceTime::from_millis(then));
        let rows = rows.into_iter().map(old);
        let database = Self {
            source: scripts.script(name),
            rows: rows.map(|row| (row.id().to_owned(), row)).collect(),
            log: Vec::new(),
            sent: 0,
            runs: 1,
        };
        database.shows();
        database
    }

    pub async fn insert(&mut self, row: Node) -> anyhow::Result<()> {
        self.write(Change::insert(row));
        self.send().await
    }

    pub async fn update(&mut self, row: Node) -> anyhow::Result<()> {
        self.write(Change::update(row));
        self.send().await
    }

    pub async fn delete(&mut self, id: &str) -> anyhow::Result<()> {
        self.write(Change::delete(id));
        self.send().await
    }

    /// A change of the database that its source does not see yet.
    pub fn write(&mut self, change: Change) {
        let change = change.at(SourceTime::from_millis(now()));
        let id = change.id().to_owned();
        match change.item() {
            Some(row) => {
                let row = Change::insert(row.clone());
                let row = row.at(SourceTime::from_millis(now()));
                self.rows.insert(id, row);
            }
            None => drop(self.rows.remove(&id)),
        }
        self.log.push(change);
        self.shows();
    }

    /// The source was stopped, and follows the log again from where it was.
    pub async fn goes_on(&mut self) -> anyhow::Result<()> {
        self.runs += 1;
        self.send().await
    }

    /// The source is another one, and follows the log from its present end.
    pub async fn begins_again(&mut self) -> anyhow::Result<()> {
        self.sent = self.log.len();
        self.goes_on().await
    }

    /// How often a reader has loaded the rows.
    pub fn loads(&self) -> usize {
        self.source.count(Hook::PresentState)
    }

    fn shows(&self) {
        let rows = self.rows.values().cloned();
        self.source.present_state_as_of(self.log.len() as u64, rows);
    }

    async fn send(&mut self) -> anyhow::Result<()> {
        let runs = self.source.wait_count(Hook::Run, self.runs).await;
        runs.map_err(anyhow::Error::msg)?;
        while let Some(change) = self.log.get(self.sent) {
            self.sent += 1;
            let sent = self
                .source
                .push_as_of("out", self.sent as u64, change.clone());
            sent.await.map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

/// The time of now, in milliseconds.
fn now() -> u64 {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    u64::try_from(now.as_millis()).unwrap_or_default()
}

/// What a reaction printed, when it has printed this many lines or more.
pub async fn printed(reaction: &Script, lines: usize) -> anyhow::Result<Vec<String>> {
    in_time("the lines", async {
        loop {
            // First, so that a record that comes now ends the wait below.
            let records = reaction.records().len();
            let printed = all_printed(reaction);
            if printed.len() >= lines {
                return Ok(printed);
            }
            let next = reaction.wait_records(records + 1).await;
            next.map_err(anyhow::Error::msg)?;
        }
    })
    .await
}

/// Every line that a reaction has printed, as the log reaction of the tutorials writes
/// it: `ADD` and the row, `UPDATE` and both rows, or `DELETE` and the row.
pub fn all_printed(reaction: &Script) -> Vec<String> {
    let row = |item: &Item| Json::Object(item.properties().into()).to_string();
    let line = |change: &Change| match (change.before().map(row), change.item().map(row)) {
        (None, Some(after)) => format!("ADD {after}"),
        (Some(before), Some(after)) => format!("UPDATE {before} -> {after}"),
        (Some(before), None) => format!("DELETE {before}"),
        (None, None) => format!("DELETE without a row: {}", change.id()),
    };
    reaction.received().iter().map(line).collect()
}

/// The object of the component is the first one, and it was started once: no change of
/// the graph has touched it.
pub fn is_untouched(component: &Script) {
    let hooks: Vec<_> = component
        .hooks()
        .into_iter()
        .map(|(hook, _)| hook)
        .collect();
    let name = component.component();
    assert_eq!(
        hooks,
        [Hook::Build, Hook::Initialize, Hook::Start],
        "{name}"
    );
}

/// The reaction has every record that its sender sent since the first one here, each once,
/// and the sender has not begun again in the meantime.
#[track_caller]
pub fn nothing_is_missing(reaction: &Script, port: &str) {
    let numbers = numbers(reaction, port);
    let next = |pair: &[(u64, u64)]| pair[1] == (pair[0].0, pair[0].1 + 1);
    let name = reaction.component();
    assert!(!numbers.is_empty(), "`{name}` got nothing");
    assert!(numbers.windows(2).all(next), "`{name}`: {numbers:?}");
}
