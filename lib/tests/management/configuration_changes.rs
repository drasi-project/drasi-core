// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `drasi.source/configuration-changes` source (7.6): a query over it
//! starts from the current configuration and sees one change set per
//! revision, in order, so its results follow the configuration.

use crate::support::results;
use std::{collections::BTreeSet, num::NonZeroUsize, time::Duration};

use anyhow::Context;
use drasi_core::models::{Element, SourceChange};
use drasi_lib::application::{ApplicationContext, ApplicationReaction};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::ComponentConstruction;
use drasi_lib::graph::*;
use drasi_lib::management::ApplyOptions;
use drasi_lib::DrasiLib;
use tokio::sync::mpsc;

use crate::support::definition::{self, Application};

/// The configuration source of 7.6, the query that lists the reactions in
/// use, a query of the revisions, and two reactions: one told of the
/// reactions in use, one reading the changes themselves.
const FIRST: &str = r#"
version: 1
sources:
  configuration:
    kind: drasi.source/configuration-changes
continuousModels:
  reactions-in-use:
    kind: drasi.continuous-model/query
    inputs: [configuration]
    config:
      query: MATCH (c:Component) WHERE c.role = 'reaction' RETURN c.name AS name, c.kind AS kind
  revisions:
    kind: drasi.continuous-model/query
    inputs: [configuration]
    config:
      query: MATCH (c:ConfigurationChange) RETURN c.revision AS revision, c.requestId AS request
reactions:
  alerts: {kind: drasi.reaction/application, completion: accepted, inputs: [reactions-in-use]}
  changes: {kind: drasi.reaction/application, completion: accepted, inputs: [configuration]}
"#;

/// [`FIRST`] with one more reaction.
fn second() -> String {
    format!(
        "{FIRST}  pager: {{kind: drasi.reaction/application, completion: accepted, inputs: [reactions-in-use]}}\n"
    )
}

/// Waits until the results of `query` are `expected`.
async fn rows(
    core: &DrasiLib,
    query: &str,
    expected: BTreeSet<String>,
) -> anyhow::Result<BTreeSet<String>> {
    let name = ComponentName::try_new(query)?;
    let mut last = BTreeSet::new();
    let reached = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            // A query an update restarts has no results until it runs.
            if let Ok(Ok(snapshot)) = tokio::time::timeout(
                Duration::from_millis(200),
                results::snapshot(core, name.as_str()),
            )
            .await
            {
                last = snapshot.rows.values().map(|row| row.to_string()).collect();
            }
            if last == expected {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match reached {
        Ok(result) => result.map(|()| last),
        Err(_) => anyhow::bail!("`{query}` has {last:?}, not {expected:?}"),
    }
}

fn reaction(name: &str, kind: &str) -> String {
    serde_json::json!({"name": name, "kind": kind}).to_string()
}

fn revision(revision: u64, request: &str) -> String {
    serde_json::json!({"revision": revision, "request": request}).to_string()
}

/// The next change set the reaction `changes` receives: its sequence and
/// its changes.
async fn change_set(
    changes: &mut mpsc::Receiver<InputEnvelope>,
) -> anyhow::Result<(u64, Vec<SourceChange>)> {
    loop {
        let input = tokio::time::timeout(Duration::from_secs(20), changes.recv())
            .await
            .context("no change set arrived")?
            .context("the reaction closed")?;
        let decoded = GraphChangeCodec::decode_changes(&input.envelope)?;
        if !decoded.is_empty() {
            return Ok((input.envelope.system().sequence(), decoded));
        }
    }
}

fn labelled<'c>(changes: &'c [SourceChange], label: &str) -> Vec<&'c SourceChange> {
    changes
        .iter()
        .filter(|change| {
            let metadata = match change {
                SourceChange::Insert { element }
                | SourceChange::Replace { element }
                | SourceChange::Update { element, .. } => element.metadata(),
                SourceChange::Delete { metadata } => metadata,
                SourceChange::Future { .. } => return false,
            };
            metadata.labels.iter().any(|each| &**each == label)
        })
        .collect()
}

fn property(element: &Element, name: &str) -> serde_json::Value {
    (&element.properties()[name]).into()
}

#[tokio::test]
async fn a_query_over_the_configuration_follows_its_changes() -> anyhow::Result<()> {
    let application = Application::default();
    let core = application
        .reaction(
            application.reaction(definition::builder(FIRST), "alerts"),
            "changes",
        )
        .build()
        .await?;
    core.start().await?;
    let mut changes = application.output("changes");
    let mut alerts = application.output("alerts");
    let kind = core
        .desired_configuration()?
        .desired
        .topology
        .components
        .iter()
        .find_map(|component| match &component.construction {
            ComponentConstruction::Factory(specification)
                if component.name.as_str() == "alerts" =>
            {
                Some(specification.implementation.name.to_string())
            }
            _ => None,
        })
        .context("the application reaction's kind")?;

    // The queries start from the configuration at the source's start: the
    // two reactions, and no change.
    rows(
        &core,
        "reactions-in-use",
        [reaction("alerts", &kind), reaction("changes", &kind)].into(),
    )
    .await?;
    rows(&core, "revisions", BTreeSet::new()).await?;
    let seeded = core.desired_configuration()?.revision;

    // A reaction is added: the query gains a row, and the reactions it
    // tells are told.
    while alerts.try_recv().is_ok() {}
    core.supply_application_component("pager", move |context: ApplicationContext| {
        let (reaction, receiver) =
            ApplicationReaction::channel_for(&context, NonZeroUsize::new(8).expect("capacity"))?;
        drop(receiver);
        Ok(ConstructedComponent::reaction(Box::new(reaction)))
    })?;
    let added = core
        .apply_definition(
            &GraphDefinition::from_yaml(&second())?,
            ApplyOptions::default(),
        )
        .await?;
    let added = added.receipt.revision;
    assert_eq!(added, seeded + 1);
    rows(
        &core,
        "reactions-in-use",
        [reaction("alerts", &kind), reaction("changes", &kind), reaction("pager", &kind)].into(),
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(20), alerts.recv())
        .await
        .context("`alerts` was not told")?
        .context("the reaction closed")?;

    // The change set of the revision: its own node first, then the new
    // reaction, its graph and its connection.
    let (sequence, set) = change_set(&mut changes).await?;
    assert_eq!(sequence, added);
    let SourceChange::Insert { element } = &set[0] else {
        anyhow::bail!("a change set starts with its change's node: {set:?}");
    };
    assert_eq!(property(element, "revision"), serde_json::json!(added));
    let components = labelled(&set, "Component");
    assert!(
        components.iter().any(|change| matches!(
            change,
            SourceChange::Insert { element } if property(element, "name") == "pager"
        )),
        "{components:?}"
    );
    assert_eq!(labelled(&set, "HAS_COMPONENT").len(), 1);
    assert_eq!(labelled(&set, "FLOWS_TO").len(), 1);

    // The reaction is removed: the query loses the row.
    let removed = core
        .apply_definition(&GraphDefinition::from_yaml(FIRST)?, ApplyOptions::default())
        .await?
        .receipt
        .revision;
    assert_eq!(removed, added + 1);
    rows(
        &core,
        "reactions-in-use",
        [reaction("alerts", &kind), reaction("changes", &kind)].into(),
    )
    .await?;
    let (sequence, set) = change_set(&mut changes).await?;
    assert_eq!(sequence, removed);
    assert!(labelled(&set, "Component")
        .iter()
        .all(|change| matches!(change, SourceChange::Delete { .. })));
    assert_eq!(labelled(&set, "FLOWS_TO").len(), 1);

    // One change set per revision, in order.
    let requests: Vec<_> = core
        .configuration_changes(seeded)
        .await?
        .into_iter()
        .map(|change| revision(change.revision, &change.request_id))
        .collect();
    rows(&core, "revisions", requests.into_iter().collect()).await?;
    core.shutdown().await?;
    Ok(())
}
