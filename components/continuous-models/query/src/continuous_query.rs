// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Query as a component on the component contract
//! (`drasi_contracts::contract`).
//!
//! The query engine of `drasi-core` computes the results. Its indexes are in the
//! index store of the component, and the rows of the result are in the state of
//! the component. Both change in the transaction of a step.

mod changes;
mod rows;
mod settings;
mod text;

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    evaluation::{
        context::QueryPartEvaluationContext, EvaluationError, FunctionError,
        FunctionEvaluationError,
    },
    interface::{FutureElementRef, IndexError, QueryBuilderError},
    models::{ChangeOrdering, SourceChange},
    query::QueryEvaluator,
};

use rows::ChangedRows;
pub use settings::{QueryJoin, QueryJoinKey, QueryLanguage, QuerySettings, ResultSettings};

/// The OUT port, which carries the rows of the result.
const OUT: &str = "out";
/// The port for the notices that delayed work is due.
const DUE: &str = "due";
/// The one notice that the query asks for: at the time of its first entry.
const FIRST: &str = "first";
/// The state that holds the time of that notice.
const ASKED: &str = "asked";

/// The most entries of delayed work that one step handles. The rest gets a notice at
/// once, so that no step runs for ever: the work of an entry can make another one that
/// is due already.
const MOST_ENTRIES: usize = 1000;

/// Runs one Continuous Query.
pub struct ContinuousQuery {
    settings: QuerySettings,
    index: IndexHandle,
    /// From `start` to `stop`.
    engine: Option<QueryEvaluator>,
}

#[component("drasi/query")]
impl ContinuousModel for ContinuousQuery {
    type Settings = QuerySettings;

    fn ports(settings: &QuerySettings, ports: &mut Ports) -> Result<()> {
        let mut faults = settings.check();
        let query = faults.take(text::parse(settings))?;
        faults.into_result()?;
        let Some(query) = query else {
            return Ok(());
        };
        ports.inputs().labels(text::labels(&query, &settings.joins));
        for (port, labels) in &settings.labels {
            let place = format!("config.labels.{port}");
            ports.input(port).named_at(place).labels(labels);
        }
        ports.notice(DUE);
        let rows = text::rows(&query, &settings.result.label);
        ports.output(OUT).schema(Schema::Row(rows));
        ports.needs(Need::IndexStore);
        if text::reads_the_past(&query) {
            ports.needs(Need::Archive);
        }
        Ok(())
    }

    fn build(settings: QuerySettings, build: &Build) -> Result<Self> {
        Ok(Self {
            index: build.index()?,
            settings,
            engine: None,
        })
    }

    async fn start(&mut self) -> Result<()> {
        let mut engine = text::engine(&self.settings)
            .with_element_index(self.index.elements.clone())
            .with_result_index(self.index.results.clone())
            .with_future_queue(self.index.delayed.clone());
        if let Some(archive) = &self.index.archive {
            engine = engine.with_archive_index(archive.clone());
        }
        let engine = engine.try_build_evaluator().await;
        self.engine = Some(engine.map_err(|error| match error {
            QueryBuilderError::IndexSetup(error) => failed(error.into()),
            error => text::refused(error),
        })?);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut rows = ChangedRows::default();
        if record.is_notice() {
            // The notice is used up. When its entry is not due yet, because the clock
            // was set back over a restart, the query must ask for it again.
            step.state().remove(ASKED).await?;
            for _ in 0..MOST_ENTRIES {
                let Some(entry) = self.next_due(step.graph_time()).await? else {
                    break;
                };
                let time = SourceTime::from_millis(entry.due_time);
                let change = SourceChange::Future { future_ref: entry };
                let results = self.evaluate(change).await?;
                rows.add(results, time, step.state()).await?;
            }
        } else {
            for change in record.changes() {
                let time = change.time().unwrap_or(record.source_time());
                let change = changes::source_change(&record, change, time)?;
                let results = self.evaluate(change).await?;
                rows.add(results, time, step.state()).await?;
            }
        }
        let changes = rows.store(step.state()).await?;
        step.push(OUT, changes)?;
        self.ask_for_the_next(step).await
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.engine = None;
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        Ok(Present::from(rows::present(state)))
    }
}

impl ContinuousQuery {
    async fn evaluate(&self, change: SourceChange) -> Result<Vec<QueryPartEvaluationContext>> {
        let engine = self.engine.as_ref();
        let engine = engine.ok_or_else(|| Error::permanent("the query is not started"))?;
        // The graph gives the records of one sender in their order, and that order
        // counts, whatever their Source Times are.
        let results =
            engine.evaluate_changes_with_ordering(vec![change], ChangeOrdering::ProducerSequence);
        results.await.map_err(failed)
    }

    /// Takes one entry of delayed work that is due out of the store (Rule C10).
    async fn next_due(&self, now: GraphTime) -> Result<Option<FutureElementRef>> {
        let first = self.index.delayed.peek_due_time().await;
        if !matches!(first.map_err(of_the_store)?, Some(due) if due <= now.as_millis()) {
            return Ok(None);
        }
        self.index.delayed.pop().await.map_err(of_the_store)
    }

    /// Asks the graph for a notice at the time of the first entry, when that time
    /// has changed. When that time has passed, the notice comes at once.
    async fn ask_for_the_next(&self, step: &mut Step<'_>) -> Result<()> {
        let first = self.index.delayed.peek_due_time().await;
        let first = first.map_err(of_the_store)?.map(GraphTime::from_millis);
        if step.state().get::<GraphTime>(ASKED).await? == first {
            return Ok(());
        }
        match first {
            Some(at) => {
                step.state().put(ASKED, at).await?;
                step.notify_at(DUE, FIRST, at).await
            }
            None => {
                step.state().remove(ASKED).await?;
                step.withdraw_notice(DUE, FIRST).await
            }
        }
    }
}

/// Most errors of the store can pass. An error of the data or of the query comes
/// back each time.
fn failed(error: EvaluationError) -> Error {
    if store_error(&error).is_some_and(can_pass) {
        Error::retryable(error)
    } else {
        Error::permanent(error)
    }
}

fn of_the_store(error: IndexError) -> Error {
    failed(error.into())
}

/// Returns whether the same call can succeed later.
fn can_pass(error: &IndexError) -> bool {
    match error {
        IndexError::IoError | IndexError::ConnectionFailed(_) | IndexError::Other(_) => true,
        IndexError::NotSupported
        | IndexError::ArchiveNotEnabled
        | IndexError::CorruptedData
        | IndexError::UnknownStore(_) => false,
    }
}

fn store_error(error: &EvaluationError) -> Option<&IndexError> {
    match error {
        EvaluationError::IndexError(error) => Some(error),
        EvaluationError::FunctionError(FunctionError { error, .. }) => match error {
            FunctionEvaluationError::IndexError(error) => Some(error),
            FunctionEvaluationError::EvaluationError(error) => store_error(error),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests;
