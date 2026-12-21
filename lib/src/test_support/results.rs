// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Helpers for tests that read what a query or another producer holds:
//! results views ([`crate::application::ResultsView`]) added by merging a
//! definition, reactions that hand each input to the test, and direct reads
//! of a component's output.
//!
//! Results leave a graph only through a reaction. A [`ResultsView`] is the
//! state of an application reaction whose input is a snapshot input
//! ([`crate::application::snapshot_input`]): at every start it replaces what
//! it holds for each input stream with that stream's starting state, then
//! applies each change. It keeps each element by namespace and ID, its
//! properties as one JSON object.
//!
//! [`ResultsView::constructor`] is the reaction's constructor, for a
//! definition that declares it (`kind: application`, `completion: handled`),
//! and [`add`] adds one to an instance by merging a definition.
//! [`add_output`] adds a reaction that hands each change it receives to the
//! test, and [`add_reaction`] any application reaction.

use std::time::Duration;

use anyhow::Context as _;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::application::ResultsView;
use crate::application::{ApplicationConstructor, ApplicationContext, ApplicationReaction};
use crate::graph::{ConstructedComponent, InputEnvelope};

/// Adds an application results view named `name`, reading `inputs` by
/// name, to the instance `core` ([`add_reaction`]), and returns its view
/// once it has started.
///
/// # Errors
///
/// As for [`add_reaction`].
pub async fn add(
    core: &crate::DrasiLib,
    name: &str,
    inputs: &[&str],
) -> anyhow::Result<ResultsView> {
    let view = ResultsView::new();
    add_reaction(core, name, inputs, "handled", view.constructor()).await?;
    Ok(view)
}

/// Adds an application reaction named `name`, reading `inputs` by name,
/// that receives each change of its inputs on the returned channel, to the
/// instance `core` ([`add_reaction`]).
///
/// # Errors
///
/// As for [`add_reaction`].
pub async fn add_output(
    core: &crate::DrasiLib,
    name: &str,
    inputs: &[&str],
) -> anyhow::Result<mpsc::Receiver<InputEnvelope>> {
    add_output_with_capacity(core, name, inputs, 1024).await
}

/// As [`add_output`], with a channel, and input pipes, that each hold at
/// most `capacity` changes; a full channel holds back the reaction's
/// inputs.
///
/// # Errors
///
/// As for [`add_reaction`], and when `capacity` is zero.
pub async fn add_output_with_capacity(
    core: &crate::DrasiLib,
    name: &str,
    inputs: &[&str],
    capacity: usize,
) -> anyhow::Result<mpsc::Receiver<InputEnvelope>> {
    let capacity = std::num::NonZeroUsize::new(capacity).context("capacity")?;
    // Every construction of the reaction hands its inputs to the one
    // channel; once the test drops the receiver, they are discarded.
    let (sender, receiver) = mpsc::channel(capacity.get());
    add_reaction_with(
        core,
        name,
        inputs,
        "handled",
        Some(capacity.get()),
        move |context: ApplicationContext| {
            let sender = sender.clone();
            let reaction = ApplicationReaction::callback_for(&context, move |input| {
                let sender = sender.clone();
                async move {
                    let _ = sender.send(input).await;
                    Ok(())
                }
            })?;
            Ok(ConstructedComponent::reaction(Box::new(reaction)))
        },
    )
    .await?;
    Ok(receiver)
}

/// Adds the application reaction `name`, built by `constructor` and
/// reading `inputs` by name, that completes an input when `completion`
/// (`accepted` or `handled`), to the instance `core` by merging a
/// definition. Returns once it has started; on an instance that is not
/// running, the reaction is started on its own.
///
/// # Errors
///
/// When the definition does not apply or the reaction does not start
/// within ten seconds.
pub async fn add_reaction(
    core: &crate::DrasiLib,
    name: &str,
    inputs: &[&str],
    completion: &str,
    constructor: impl ApplicationConstructor,
) -> anyhow::Result<()> {
    add_reaction_with(core, name, inputs, completion, None, constructor).await
}

async fn add_reaction_with(
    core: &crate::DrasiLib,
    name: &str,
    inputs: &[&str],
    completion: &str,
    pipe_capacity: Option<usize>,
    constructor: impl ApplicationConstructor,
) -> anyhow::Result<()> {
    use crate::definition::GraphDefinitionExt as _;
    core.supply_application_component(name, constructor)?;
    let inputs: Vec<String> = inputs
        .iter()
        .map(|input| match pipe_capacity {
            Some(capacity) => format!("{{from: {input}, pipe: {{capacity: {capacity}}}}}"),
            None => (*input).to_owned(),
        })
        .collect();
    let definition = crate::definition::GraphDefinition::from_yaml(&format!(
        "version: 1\nreactions:\n  {name}:\n    kind: drasi.reaction/application\n    completion: {completion}\n    inputs: [{}]\n",
        inputs.join(", ")
    ))?;
    core.apply(crate::management::Request::merge(definition))
        .await?;
    let component = crate::ComponentName::try_new(name)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        let handle = loop {
            if let Ok(handle) = core.graph_control()?.component_handle_by_name(&component) {
                break handle;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        if !core.status().await?.running {
            handle.wait_created().await?;
            core.start_component(name).await?;
        }
        handle.wait_started().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .with_context(|| format!("the reaction {name} did not start"))??;
    Ok(())
}

/// The current contents of `query`'s `out` port in the graph `control`
/// runs, read as a reaction's starting state is, once the output is ready
/// (within `timeout`).
///
/// # Errors
///
/// When the output does not resolve, is not ready within `timeout`, or
/// its read fails.
pub async fn query_snapshot(
    control: &crate::graph::GraphControl,
    query: &crate::graph::ComponentId,
    timeout: Duration,
) -> anyhow::Result<crate::graph::OutputSnapshot> {
    let endpoint = crate::graph::OutputEndpoint::new(
        query.clone(),
        crate::graph::PortId::try_new("out").context("port")?,
    );
    let catalogue = crate::graph::OutputCatalogue::new(control.clone());
    tokio::time::timeout(timeout, async {
        loop {
            let read = match catalogue.resolve(&endpoint) {
                Ok(handle) => handle.snapshot().await,
                Err(error) => Err(error),
            };
            match read {
                Err(crate::graph::OutputReadError::NotReady(_)) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                result => return Ok::<_, anyhow::Error>(result?),
            }
        }
    })
    .await
    .with_context(|| format!("the output of {query} is not ready"))?
}

/// The changes `query` in the graph `control` runs published after its
/// output sequence `after`, as query results, from the history its output
/// retains (within `timeout`).
///
/// # Errors
///
/// When the output does not resolve or is not ready within `timeout`, when
/// the history no longer holds the changes after `after`
/// ([`crate::graph::OutputReadError::Gap`]), or when a change does not decode.
pub async fn query_history(
    control: &crate::graph::GraphControl,
    query: &crate::graph::ComponentId,
    after: u64,
    timeout: Duration,
) -> anyhow::Result<Vec<crate::query_results::QueryResult>> {
    let endpoint = crate::graph::OutputEndpoint::new(
        query.clone(),
        crate::graph::PortId::try_new("out").context("port")?,
    );
    let catalogue = crate::graph::OutputCatalogue::new(control.clone());
    let replay = tokio::time::timeout(timeout, async {
        loop {
            let read = match catalogue.resolve(&endpoint) {
                Ok(handle) => match handle.committed_head().await {
                    Ok(head) => handle.replay_after(&head.at_sequence(after)).await,
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            match read {
                Err(crate::graph::OutputReadError::NotReady(_)) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                result => return Ok::<_, anyhow::Error>(result?),
            }
        }
    })
    .await
    .with_context(|| format!("the output of {query} is not ready"))??;
    replay
        .into_envelopes()
        .iter()
        .map(|envelope| Ok(crate::graph::QueryChangeCodec::to_query_result(envelope)?))
        .collect()
}

/// The rows of a query output's `snapshot` by row signature, each its
/// row's properties as JSON.
///
/// # Errors
///
/// When a row does not decode.
pub fn keyed_rows(
    snapshot: &crate::graph::OutputSnapshot,
) -> anyhow::Result<std::collections::HashMap<u64, Value>> {
    snapshot
        .records()
        .values()
        .map(|record| {
            let row = crate::graph::QueryChangeCodec::decode_row(record)?;
            let signature = row.signature.context("a result row without a signature")?;
            Ok((
                signature,
                crate::graph::QueryChangeCodec::row_values_to_json(&row.values),
            ))
        })
        .collect()
}

/// The current rows of `query` in the graph `control` runs
/// ([`query_snapshot`], [`keyed_rows`]), in no particular order.
///
/// # Errors
///
/// As for [`query_snapshot`] and [`keyed_rows`].
pub async fn query_rows(
    control: &crate::graph::GraphControl,
    query: &crate::graph::ComponentId,
    timeout: Duration,
) -> anyhow::Result<Vec<Value>> {
    Ok(keyed_rows(&query_snapshot(control, query, timeout).await?)?
        .into_values()
        .collect())
}

/// As [`query_snapshot`], for the query named `name` in the instance
/// `core`.
///
/// # Errors
///
/// When no query has that name, and as for [`query_snapshot`].
pub async fn query_snapshot_by_name(
    core: &crate::DrasiLib,
    name: &str,
    timeout: Duration,
) -> anyhow::Result<crate::graph::OutputSnapshot> {
    let id = core.component(name).await?.id;
    query_snapshot(&core.graph_control()?, &id, timeout).await
}

/// As [`query_rows`], for the query named `name` in the instance `core`.
///
/// # Errors
///
/// As for [`query_snapshot_by_name`] and [`keyed_rows`].
pub async fn query_rows_by_name(
    core: &crate::DrasiLib,
    name: &str,
    timeout: Duration,
) -> anyhow::Result<Vec<Value>> {
    Ok(
        keyed_rows(&query_snapshot_by_name(core, name, timeout).await?)?
            .into_values()
            .collect(),
    )
}

/// The current results of a query an instance declares, with the query's
/// progress at those results.
#[derive(Debug, Clone)]
pub struct QueryResults {
    /// The rows by row signature, each its properties as JSON.
    pub rows: std::collections::HashMap<u64, Value>,
    /// The output sequence the rows reflect.
    pub as_of_sequence: u64,
    /// The query's configuration hash.
    pub config_hash: u64,
    /// The query's output generation.
    pub output_generation: u64,
}

impl QueryResults {
    /// The number of rows.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows, in no particular order.
    pub fn to_vec(&self) -> Vec<Value> {
        self.rows.values().cloned().collect()
    }
}

/// The current results of the query named `name` in the instance `core`
/// ([`query_snapshot_by_name`]), once the query's progress has reached
/// them (within `timeout`).
///
/// # Errors
///
/// When no query has that name, its results are not ready within
/// `timeout`, or a row does not decode.
pub async fn query_results_by_name(
    core: &crate::DrasiLib,
    name: &str,
    timeout: Duration,
) -> anyhow::Result<QueryResults> {
    let id = core.component(name).await?.id;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let snapshot = query_snapshot(&core.graph_control()?, &id, remaining).await?;
        let progress = core
            .progress_metrics()?
            .into_iter()
            .find(|progress| progress.component_id == id);
        if let Some(progress) = progress {
            if progress.output_sequence == snapshot.cursor().sequence() {
                return Ok(QueryResults {
                    rows: keyed_rows(&snapshot)?,
                    as_of_sequence: snapshot.cursor().sequence(),
                    config_hash: progress.config_hash,
                    output_generation: progress.output_generation,
                });
            }
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the results of {name} were not ready"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits, within `timeout`, until the current rows of the query named
/// `name` in the instance `core` satisfy `reached`, and returns them.
///
/// # Errors
///
/// When they do not within `timeout`; the error names the last rows read.
pub async fn wait_query_rows_by_name(
    core: &crate::DrasiLib,
    name: &str,
    timeout: Duration,
    reached: impl Fn(&[Value]) -> bool,
) -> anyhow::Result<Vec<Value>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let last = match query_rows_by_name(core, name, remaining).await {
            Ok(rows) if reached(&rows) => return Ok(rows),
            Ok(rows) => Ok(rows),
            Err(error) => Err(error.to_string()),
        };
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("the rows of {name} did not reach the expected state; last {last:?}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
