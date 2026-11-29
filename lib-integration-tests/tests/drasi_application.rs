// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{Context, Result};
use drasi_core::{
    computation::InMemoryComputationProvider,
    models::{Element, ElementMetadata, ElementReference, SourceChange},
};
use drasi_lib::application::{
    ApplicationBootstrapProvider, ApplicationReaction, ApplicationSource, PropertyMapBuilder,
};
use drasi_lib::computation::v1::*;
use serde_json::{json, Value};
use std::{num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::sync::{mpsc, RwLock};

async fn receive_name(
    receiver: &mut mpsc::Receiver<InputEnvelope>,
    name: &str,
    deleted: bool,
) -> Result<ChangeEnvelope> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let input = receiver
                .recv()
                .await
                .context("application receiver closed")?;
            for operation in input.envelope.changes().operations() {
                let record = match (operation, deleted) {
                    (ChangeOperation::Added { after, .. }, false)
                    | (ChangeOperation::Updated { after, .. }, false) => Some(after),
                    (
                        ChangeOperation::Deleted {
                            before: Some(before),
                            ..
                        },
                        true,
                    ) => Some(before),
                    _ => None,
                };
                if let Some(record) = record {
                    let row = QueryChangeCodec::decode_row(record)?;
                    if QueryChangeCodec::row_values_to_json(&row.values)["name"] == name {
                        return Ok(input.envelope);
                    }
                }
            }
        }
    })
    .await
    .with_context(|| format!("application did not receive {name}"))?
}

async fn scenario() -> Result<()> {
    let source_id = ComponentId::try_new("82b42b6d-37cb-5958-b375-5c86884cd4df")?;
    let query_id = ComponentId::try_new("0bdfa1d5-f204-5328-8f48-638ffdd9c875")?;
    let reaction_id = ComponentId::try_new("945a2ccb-cea7-5d8f-a0cb-428b3aaf0a30")?;
    let source_stream = StreamId::try_new("input/out")?;
    let query_stream = StreamId::try_new("query/out")?;
    let (source, input) = ApplicationSource::channel(
        "application-test",
        "plugin-application-trio",
        source_id.clone(),
        source_stream.clone(),
        NonZeroUsize::new(4).context("capacity")?,
    )?;
    let output = source.output();
    let snapshot = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source_id.as_str(), "alice"),
                labels: Arc::from(vec![Arc::from("Person")]),
                effective_from: 1,
            },
            properties: PropertyMapBuilder::new()
                .with_string("name", "Alice")
                .build(),
        },
    };
    let bootstrap = Arc::new(ApplicationBootstrapProvider::with_shared_data(Arc::new(
        RwLock::new(vec![snapshot]),
    )));
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        json!({
            "query": "MATCH (n:Person) RETURN n.name AS name",
            "stream": query_stream.as_str(),
            "outbox_capacity": 16,
        }),
    )?;
    let indexes = ResourceId::try_new("query-indexes")?;
    let catalog_id = ResourceId::try_new("query-catalog")?;
    let bootstrap_id = ResourceId::try_new("query-bootstrap")?;
    for (name, id) in [
        ("indexes", &indexes),
        ("catalog", &catalog_id),
        ("bootstrap", &bootstrap_id),
    ] {
        query.dependencies.insert(Arc::from(name), vec![id.clone()]);
    }
    let catalog = QueryResultsCatalog::new("plugin-application-trio")?;
    let (reaction, mut received) = ApplicationReaction::channel(
        reaction_id.clone(),
        QueryChangeCodec::schema().descriptor().clone(),
        NonZeroUsize::new(16).context("application capacity")?,
    )?;
    let reaction_input = reaction.input();
    let query_output = Endpoint::new(query_id.clone(), PortId::try_new("out")?);
    let mut graph = ComputationGraph::builder("plugin-application-trio")
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes,
            QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                Arc::new(InMemoryComputationProvider),
            ),
        )?
        .declare_resource(ResourceSpecification {
            id: catalog_id.clone(),
            role: ResourceRole::QueryCatalog,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-catalog".into(),
        })?
        .provide_resource(
            catalog_id,
            ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog.clone())),
        )?
        .declare_resource(ResourceSpecification {
            id: bootstrap_id.clone(),
            role: ResourceRole::Bootstrap,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-bootstrap".into(),
        })?
        .provide_resource(
            bootstrap_id,
            ResourceHandle::new(
                ResourceRole::Bootstrap,
                Arc::new(QueryBootstrapResource(bootstrap)),
            ),
        )?
        .source(
            drasi_lib::computation::v1::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
            Box::new(source),
        )
        .component(
            drasi_lib::computation::v1::ComponentName::try_new("fixture-transformer-1")
                .expect("fixture component name"),
            query,
            query_factory,
        )
        .sink(
            drasi_lib::computation::v1::ComponentName::try_new("fixture-sink-1")
                .expect("fixture component name"),
            Box::new(reaction),
        )
        .bind_stream(output.clone(), source_stream)
        .bind_stream(query_output.clone(), query_stream)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(query_id.clone(), PortId::try_new("in")?),
            ),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .connect(
            EdgeDefinition::new(query_output, reaction_input),
            Box::new(BoundedPipeConfig { capacity: 4 }),
        )
        .build()?;
    input
        .send_node_insert(
            "bob",
            vec!["Person"],
            PropertyMapBuilder::new().with_string("name", "Bob").build(),
        )
        .await?;
    let current_rows = || async {
        let mut rows = catalog
            .snapshot(&query_id, Duration::from_secs(5))
            .await?
            .rows
            .values()
            .map(|record| {
                Ok(QueryChangeCodec::row_values_to_json(
                    &QueryChangeCodec::decode_row(record)?.values,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        rows.sort_by_key(Value::to_string);
        Ok::<_, anyhow::Error>(rows)
    };
    let run = graph.start()?;
    let control = run.control();
    let exercise = async {
        let result = async {
            control.startup_report().await?;
            assert_eq!(control.observed().components.len(), 3);
            let live = receive_name(&mut received, "Bob", false).await?;
            assert!(live.system().sequence() > 0);
            assert_eq!(
                current_rows().await?,
                [json!({"name":"Alice"}), json!({"name":"Bob"})]
            );

            let source = control.component_handle_by_id(&source_id)?;
            source.stop().await?;
            input
                .send_node_update(
                    "alice",
                    vec!["Person"],
                    PropertyMapBuilder::new()
                        .with_string("name", "Alicia")
                        .build(),
                )
                .await?;
            assert_eq!(
                current_rows().await?,
                [json!({"name":"Alice"}), json!({"name":"Bob"})]
            );
            source.start().await?;
            receive_name(&mut received, "Alicia", false).await?;
            assert_eq!(
                current_rows().await?,
                [json!({"name":"Alicia"}), json!({"name":"Bob"})]
            );

            // A stopped reaction's edge is switched off: the query does not
            // wait for it, and the change made while it was stopped is not
            // held for it. It receives the changes after it starts again.
            let reaction = control.component_handle_by_id(&reaction_id)?;
            reaction.stop().await?;
            input.send_delete("bob", vec!["Person"]).await?;
            tokio::time::timeout(Duration::from_secs(5), async {
                while current_rows().await? != [json!({"name":"Alicia"})] {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            reaction.start().await?;
            input
                .send_node_insert(
                    "carol",
                    vec!["Person"],
                    PropertyMapBuilder::new()
                        .with_string("name", "Carol")
                        .build(),
                )
                .await?;
            receive_name(&mut received, "Carol", false).await?;
            assert!(
                received.try_recv().is_err(),
                "nothing was held for the stopped reaction"
            );
            assert_eq!(
                current_rows().await?,
                [json!({"name":"Alicia"}), json!({"name":"Carol"})]
            );
            Ok::<(), anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (result, exercise) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(run, exercise)
    })
    .await?;
    exercise?;
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    graph.shutdown().await?;
    Ok(())
}

#[test]
fn application_snapshot_and_live_changes_share_one_graph() -> Result<()> {
    for current_thread in [true, false] {
        let mut builder = if current_thread {
            tokio::runtime::Builder::new_current_thread()
        } else {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(2);
            builder
        };
        builder.enable_all().build()?.block_on(scenario())?;
    }
    Ok(())
}
