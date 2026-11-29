// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::computation::InMemoryComputationProvider;
use drasi_lib::{computation::v1::*, DrasiLib};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

fn id(value: &str) -> ComponentId {
    numeric_id(match value {
        "source" => 77,
        "left" => 5,
        "right" => 6,
        "left-sink" => 7,
        "right-sink" => 8,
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

struct Sink {
    descriptor: ComponentDescriptor,
    outputs: mpsc::Sender<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &drasi_lib::computation::v1::StartContext) -> Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::computation::v1::StopContext) -> Result<()> {
        Ok(())
    }

    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !context.erases_owned_state(),
            "this component does not support permanent state removal"
        );
        Ok(())
    }
}
#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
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
    let request = Mysql::default()
        .with_env_var("MYSQL_DATABASE", "test")
        .with_env_var("MYSQL_ROOT_PASSWORD", "root")
        .with_cmd([
            "--log-bin=mysql-bin",
            "--binlog-format=ROW",
            "--binlog-row-image=FULL",
            "--binlog-row-metadata=FULL",
            "--server-id=1",
        ]);
    let container = start_mysql_fixture(
        request,
        "components/sources/mysql/tests/live_replication/rows.rs",
    )
    .await?;
    let mut settings = config(
        container.get_host_port_ipv4(3306).await?,
        MySqlOutput::Changes,
    );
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
            drasi_lib::computation::v1::ComponentName::try_new("fixture-source-2")
                .expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(endpoint("source", "out"), stream("changes"));
    let mut results = Vec::new();
    let mut outputs = Vec::new();
    for (owner, (name, sink)) in owners
        .iter()
        .zip([("left", "left-sink"), ("right", "right-sink")])
    {
        let query = LiveQuery::new(
            ContinuousQueryDefinition {
                graph_id: ComponentBatch::GRAPH_ID.into(),
                id: owner.component_id().clone(),
                query: "MATCH (n) RETURN n.id AS id,n.value AS value".into(),
                language: ComputationQueryLanguage::Cypher,
                output_stream: stream(&format!("{name}/out")),
                outbox_capacity: NonZeroUsize::new(32).unwrap(),
            },
            Arc::new(InMemoryComputationProvider),
        )?
        .configured(QueryRecoveryPolicy::Strict, None)?
        .with_source_progress(owner.clone())?;
        results.push(query.results());
        let (sender, receiver) = mpsc::channel(32);
        outputs.push(receiver);
        builder = builder
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new(name)
                    .expect("fixture component name"),
                Box::new(query.into_component()),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new(sink)
                    .expect("fixture component name"),
                Box::new(Sink {
                    descriptor: ComponentDescriptor::try_new(
                        id(sink),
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
                EdgeDefinition::new(endpoint(name, "out"), endpoint(sink, "in")),
                Box::new(BoundedPipeConfig { capacity: 4 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(plugin_query_factory()?)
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
    let cleanup = core.shutdown().await.map_err(anyhow::Error::from);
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
