// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeSet, time::Duration};

use anyhow::{Context, Result};
use drasi_lib::application::{ApplicationReaction, PropertyMapBuilder};
use drasi_lib::{channels::QueryResult, graph::*, ComponentStatus, DrasiLib, Query};
use serde_json::json;
use tokio::sync::mpsc;

const DEADLINE: Duration = Duration::from_secs(10);

/// A built-in graph source named `name`, ready to add to an instance.
fn graph_source(
    name: &str,
    id: &str,
) -> Result<(
    ComponentBatch,
    drasi_lib::application::ApplicationSourceHandle,
)> {
    let id = ComponentId::try_new(id)?;
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(ComponentName::try_new(name)?, Box::new(source))
        .bind_stream(output, stream)
        .build()?;
    Ok((batch, handle))
}

fn named_id(core: &DrasiLib, name: &drasi_core::ComponentName) -> Result<ComponentId> {
    Ok(core.component_by_name(name)?.id().clone())
}

fn named_component(core: &DrasiLib, name: &drasi_core::ComponentName) -> Result<ComponentHandle> {
    let id = named_id(core, name)?;
    Ok(core.component_by_id(&id)?)
}

/// Query results reaching an application reaction connected to a query's output.
struct ResultReceiver(mpsc::Receiver<InputEnvelope>);

impl ResultReceiver {
    async fn recv(&mut self) -> Option<QueryResult> {
        let input = self.0.recv().await?;
        Some(QueryChangeCodec::to_query_result(&input.envelope).expect("query result envelope"))
    }
}

async fn add_application_reaction(
    core: &DrasiLib,
    name: drasi_core::ComponentName,
    query_name: &str,
) -> Result<ResultReceiver> {
    let query = named_id(core, &drasi_core::ComponentName::try_new(query_name)?)?;
    let (reaction, receiver) = ApplicationReaction::channel(
        ComponentId::generate(),
        QueryChangeCodec::schema().descriptor().clone(),
        std::num::NonZeroUsize::new(16).expect("capacity"),
    )?;
    let input = reaction.input();
    let mut batch = ComponentBatch::builder()
        .reaction(name, Box::new(reaction))
        .build()?;
    batch.definition.relationships.push(DesiredRelationship {
        definition: EdgeDefinition::new(
            Endpoint::new(query, PortId::try_new("out")?),
            input.clone(),
        ),
        pipe: DesiredPipe::Bounded { capacity: 16 },
        policy: RelationshipPolicy::default(),
    });
    core.add_components(batch).await?;
    core.component_by_id(&input.component)?
        .wait_created()
        .await?;
    Ok(ResultReceiver(receiver))
}

async fn settle_managed(core: &DrasiLib) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            let status = core.reconcile_desired_state().await?;
            if let Some(error) = status.error {
                anyhow::bail!("managed reconciliation failed: {error}");
            }
            if core.desired_configuration()?.pending_updates.is_empty() {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .context("managed reconciliation timed out")?
}

async fn accept_removal(core: &DrasiLib, components: &BTreeSet<ComponentId>) -> Result<()> {
    let saved = core.desired_configuration()?;
    let mut desired = saved.desired;
    let topology = &mut desired.topology;
    topology
        .components
        .retain(|component| !components.contains(component.descriptor.id()));
    topology.relationships.retain(|relationship| {
        !components.contains(&relationship.definition.from.component)
            && !components.contains(&relationship.definition.to.component)
    });
    topology.boundary_relationships.retain(|relationship| {
        !components.contains(&relationship.definition.from.component)
            && !components.contains(&relationship.definition.to.component)
    });
    topology
        .control_connections
        .retain(|(from, to)| !components.contains(from) && !components.contains(to));
    topology
        .subscriptions
        .retain(|(from, to)| !components.contains(from) && !components.contains(to));
    topology
        .recovery_requirements
        .retain(|requirement| !components.contains(&requirement.subscriber));
    topology
        .readiness_required
        .retain(|component| !components.contains(component));
    topology
        .component_resources
        .retain(|component, _| !components.contains(component));
    topology
        .component_plugins
        .retain(|component, _| !components.contains(component));
    core.apply_desired_state(
        saved.revision,
        core.new_configuration_request_id().await?,
        desired,
    )
    .await?;
    Ok(())
}

async fn remove_graph_components(
    core: &DrasiLib,
    components: &BTreeSet<ComponentId>,
) -> Result<()> {
    accept_removal(core, components).await?;
    settle_managed(core).await
}

async fn query_mutations(plugin: bool) -> Result<()> {
    let (left, left_input) = graph_source("left", "00000000-0000-0000-0000-0000000007a1")?;
    let (right, right_input) = graph_source("right", "00000000-0000-0000-0000-0000000007a2")?;
    let core = lib_integration_tests::query_builder()
        .with_allow_external_component_ids(true)
        .with_id(format!("mutation-{plugin}"))
        .with_components(left)
        .with_components(right)
        .build()
        .await?;
    for id in ["left", "right"] {
        named_component(&core, &drasi_core::ComponentName::try_new(id)?)?
            .wait_created()
            .await?;
    }
    let config =
        Query::cypher(drasi_core::ComponentName::try_new("items").expect("fixture component name"))
            .query("MATCH (n:Item) RETURN n.value AS value")
            .with_input_by_name(
                drasi_core::ComponentName::try_new("left").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build();
    let sibling = Query::cypher(
        drasi_core::ComponentName::try_new("sibling").expect("fixture component name"),
    )
    .query("MATCH (n:Item) RETURN n.value AS value")
    .with_input_by_name(drasi_core::ComponentName::try_new("left").expect("fixture component name"))
    .enable_bootstrap(false)
    .build();
    core.add_continuous_model(config).await?;
    core.add_continuous_model(sibling).await?;
    let graph_items: Option<BTreeSet<ComponentId>> = None;
    let mut received = add_application_reaction(
        &core,
        drasi_core::ComponentName::try_new("capture").expect("fixture component name"),
        "items",
    )
    .await?;
    let mut sibling_received = add_application_reaction(
        &core,
        drasi_core::ComponentName::try_new("sibling-capture").expect("fixture component name"),
        "sibling",
    )
    .await?;
    core.start().await?;
    for id in ["capture", "sibling-capture"] {
        tokio::time::timeout(
            DEADLINE,
            named_component(&core, &drasi_core::ComponentName::try_new(id)?)?.wait_started(),
        )
        .await??;
    }
    let root = core.graph_info().await?.id;
    left_input
        .send_node_insert(
            "before",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 7).build(),
        )
        .await?;
    tokio::time::timeout(DEADLINE, received.recv())
        .await
        .context("waiting for initial query result")?
        .context("initial result")?;
    tokio::time::timeout(DEADLINE, sibling_received.recv())
        .await
        .context("waiting for initial sibling result")?
        .context("initial sibling result")?;
    assert_eq!(
        drasi_lib::test_support::results::query_rows_by_name(
            &core,
            "items",
            std::time::Duration::from_secs(10)
        )
        .await?,
        vec![json!({"value":7})]
    );

    // A change the factory refuses (the query does not parse) leaves the
    // query, its inputs and its dependents as they were; a valid change of
    // its inputs would be planned from its fingerprints and rebuild it (7.3).
    let replacement =
        Query::cypher(drasi_core::ComponentName::try_new("items").expect("fixture component name"))
            .query("MATCH (n:Item RETURN n.value * 2 AS value")
            .with_input_by_name(
                drasi_core::ComponentName::try_new("right").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build();
    let error = core
        .update_continuous_model_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
            replacement,
        )
        .await
        .expect_err("the query factory refuses an unparsable query");
    assert!(
        format!("{error:#}").contains("validation failed"),
        "unexpected replacement failure: {error:#}"
    );
    let current = core
        .get_continuous_model_config_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
        )
        .await?
        .into_query()
        .expect("query form");
    assert_eq!(
        current.name,
        drasi_core::ComponentName::try_new("items").expect("fixture component name")
    );
    assert_eq!(current.query, "MATCH (n:Item) RETURN n.value AS value");
    assert_eq!(
        current.inputs[0].component.as_id(),
        Some(&named_id(
            &core,
            &drasi_core::ComponentName::try_new("left").expect("fixture component name")
        )?)
    );
    assert_eq!(
        core.get_continuous_model_status_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_continuous_model_status_by_name(
            &drasi_core::ComponentName::try_new("sibling").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core::ComponentName::try_new("left").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core::ComponentName::try_new("right").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        drasi_lib::test_support::results::query_rows_by_name(
            &core,
            "items",
            std::time::Duration::from_secs(10)
        )
        .await?,
        vec![json!({"value":7})]
    );
    right_input
        .send_node_insert(
            "after",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 11).build(),
        )
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), received.recv())
            .await
            .is_err(),
        "the refused update must not rewire the query to the right source"
    );
    left_input
        .send_node_insert(
            "after-left",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 13).build(),
        )
        .await?;
    let event = tokio::time::timeout(DEADLINE, received.recv())
        .await?
        .context("result after rejected update")?;
    assert!(matches!(
        &event.results[..],
        [drasi_lib::channels::ResultDiff::Add { data, .. }] if data == &json!({"value":13})
    ));
    let rows = drasi_lib::test_support::results::query_rows_by_name(
        &core,
        "items",
        std::time::Duration::from_secs(10),
    )
    .await?;
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&json!({"value":7})));
    assert!(rows.contains(&json!({"value":13})));

    if plugin {
        assert!(
            remove_graph_components(&core, graph_items.as_ref().expect("query component set"),)
                .await
                .is_err(),
            "live dependents must protect their query"
        );
    } else {
        assert!(
            core.remove_continuous_model_by_name(
                &drasi_core::ComponentName::try_new("items").expect("fixture component name")
            )
            .await
            .is_err(),
            "live dependents must protect their query"
        );
    }
    assert_eq!(
        core.get_continuous_model_status_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    core.remove_reaction_by_name(
        &drasi_core::ComponentName::try_new("capture").expect("fixture component name"),
    )
    .await?;
    let items_id = named_id(
        &core,
        &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
    )?;
    if plugin {
        remove_graph_components(&core, graph_items.as_ref().expect("query component set")).await?;
    } else {
        core.remove_continuous_model_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
        )
        .await?;
    }
    assert!(core
        .get_continuous_model_config_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core.component_by_id(&items_id).is_err());
    assert_eq!(core.graph_info().await?.id, root);
    assert_eq!(
        core.get_continuous_model_status_by_name(
            &drasi_core::ComponentName::try_new("sibling").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    left_input
        .send_node_insert(
            "sibling-after-removal",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 13).build(),
        )
        .await?;
    let event = tokio::time::timeout(DEADLINE, sibling_received.recv())
        .await?
        .context("sibling after removal")?;
    assert!(matches!(
        &event.results[..],
        [drasi_lib::channels::ResultDiff::Add { data, .. }] if data == &json!({"value":13})
    ));
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn refused_query_updates_leave_its_bindings_and_dependents_undisturbed() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), query_mutations(false)).await?
}
