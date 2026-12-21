// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::graph::InMemoryStateStore;
use drasi_lib::{graph::*, DrasiLib};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

fn id(value: &str) -> ComponentId {
    numeric_id(match value {
        "source" => 77,
        "left" => 5,
        "right" => 6,
        "left-reaction" => 7,
        "right-reaction" => 8,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}
fn numeric_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("stream")
}
fn endpoint(value: &str, port: &str) -> Endpoint {
    Endpoint::new(id(value), PortId::try_new(port).expect("port"))
}

struct TestReaction {
    descriptor: ComponentDescriptor,
    outputs: mpsc::Sender<ChangeEnvelope>,
}

#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.outputs.send(input.envelope).await?;
        Ok(())
    }
}

fn values(results: &LiveResults) -> Result<Vec<Value>> {
    results
        .snapshot()?
        .rows
        .values()
        .map(|row| {
            Ok(QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(row)?.values,
            ))
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires isolated Podman MySQL"]
async fn rows_preserve_logged_myisam_changes_when_innodb_rolls_back() -> Result<()> {
    myisam_rows().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires isolated Podman MySQL"]
async fn rows_preserve_logged_myisam_changes_multi_thread() -> Result<()> {
    myisam_rows().await
}

async fn myisam_rows() -> Result<()> {
    let container = mysql(MySqlVersion::V8_4)
        .with_args(binlog_args(&[]))
        .start("components/host-sdk/tests/mysql_replication/rows.rs")
        .await?;
    let mut settings = config(container.port(), MySqlOutput::Changes);
    settings.tables = vec!["items".into(), "tx".into()];
    let mut admin = connection::Connection::connect(
        &settings.connection,
        settings.max_protocol_bytes.get(),
        settings.timeout(),
    )
    .await?;
    admin
        .execute("CREATE TABLE items(id INT PRIMARY KEY,value VARCHAR(80) NOT NULL) ENGINE=MyISAM")
        .await?;
    admin
        .execute("CREATE TABLE tx(id INT PRIMARY KEY,value VARCHAR(80) NOT NULL) ENGINE=InnoDB")
        .await?;
    let owners = ["left", "right"].map(|name| {
        Arc::new(QuerySourceProgress::new(ComponentBatch::GRAPH_ID, id(name)).unwrap())
    });
    let source = MySqlSource::new(numeric_id(77), stream("changes"), settings, None)?;
    let mut builder = ComponentBatch::builder()
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-2")
                .expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(endpoint("source", "out"), stream("changes"));
    let mut results = Vec::new();
    let mut outputs = Vec::new();
    for (owner, (name, reaction)) in owners
        .iter()
        .zip([("left", "left-reaction"), ("right", "right-reaction")])
    {
        let query = LiveQuery::new(
            ContinuousQueryDefinition {
                graph_id: ComponentBatch::GRAPH_ID.into(),
                id: owner.component_id().clone(),
                query: "MATCH (n) RETURN n.id AS id,n.value AS value".into(),
                language: GraphQueryLanguage::Cypher,
                output_stream: stream(&format!("{name}/out")),
                outbox_capacity: NonZeroUsize::new(32).unwrap(),
            },
            Arc::new(InMemoryStateStore),
        )?
        .configured(QueryRecoveryPolicy::Strict, None)?
        .with_source_progress(owner.clone())?;
        results.push(query.results());
        let (sender, receiver) = mpsc::channel(32);
        outputs.push(receiver);
        builder = builder
            .continuous_model(
                drasi_lib::graph::ComponentName::try_new(name).expect("fixture component name"),
                Box::new(query.into_component()),
            )
            .reaction(
                drasi_lib::graph::ComponentName::try_new(reaction).expect("fixture component name"),
                Box::new(TestReaction {
                    descriptor: ComponentDescriptor::try_new(
                        id(reaction),
                        vec![PortDescriptor::new(
                            PortId::try_new("in")?,
                            PortDirection::Input,
                            QueryChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    outputs: sender,
                }),
            )
            .bind_stream(endpoint(name, "out"), stream(&format!("{name}/out")))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in")),
                Box::new(BoundedPipeConfig { capacity: 4 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(name, "out"), endpoint(reaction, "in")),
                Box::new(BoundedPipeConfig { capacity: 4 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(crate::management_support::query_factories(
            plugin_query_factory()?,
        )?)
        .with_id("mysql-nontransactional-rows")
        .with_components(builder.build()?)
        .build()
        .await?;
    let proof = async {
        core.start().await?;
        admin.execute("BEGIN").await?;
        admin
            .execute("INSERT INTO tx VALUES(1,'must roll back')")
            .await?;
        admin
            .execute("INSERT INTO items VALUES(1,'retained'),(2,'also retained')")
            .await?;
        admin.execute("ROLLBACK").await?;
        for output in &mut outputs {
            for _ in 0..2 {
                tokio::time::timeout(Duration::from_secs(10), output.recv())
                    .await?
                    .context("logged nontransactional row")?;
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), output.recv())
                    .await
                    .is_err()
            );
        }
        for result in &results {
            let mut rows = values(result)?;
            rows.sort_by_key(Value::to_string);
            assert_eq!(
                rows,
                [
                    json!({"id":1,"value":"retained"}),
                    json!({"id":2,"value":"also retained"})
                ]
            );
        }
        Result::<()>::Ok(())
    }
    .await;
    let cleanup = core.shutdown().await.result.map_err(anyhow::Error::from);
    let connection_cleanup = admin.close().await;
    let failures: Vec<_> = [proof, cleanup, connection_cleanup]
        .into_iter()
        .filter_map(Result::err)
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(drasi_lib::error::OperationFailures::new(
            "MySQL nontransactional row proof failed",
            failures,
        )
        .into())
    }
}
