// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg(test)]

#![cfg(feature = "computation-middleware-tests")]

use anyhow::{Context, Result};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    SourceMiddlewareConfig,
};
use drasi_core::{evaluation::variable_value::VariableValue, middleware::MiddlewareTypeRegistry};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::{
    channels::{SourceEvent, SourceEventWrapper},
    computation::v1::*,
};
use std::{io::Write, num::NonZeroUsize, process::Stdio, sync::Arc, time::Duration};

fn definition() -> Result<MiddlewareTransformerDefinition> {
    Ok(MiddlewareTransformerDefinition {
        id: ComponentId::try_new("d889fe2c-fbf9-5298-a756-05cabcc875f4")?,
        output_stream: StreamId::try_new("middleware/out")?,
        middleware: vec![SourceMiddlewareConfig::new(
            "unwind",
            "children",
            serde_json::json!({"Parent": [{
                "selector":"$.items[*]", "label":"Child", "key":"$.id"
            }]})
            .as_object()
            .expect("config")
            .clone(),
        )],
        pipeline: vec!["children".into()],
    })
}

fn input(sequence: u64, update: bool) -> Result<InputEnvelope> {
    source_input(sequence, update, true)
}

fn source_input(sequence: u64, update: bool, raw_metadata: bool) -> Result<InputEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", "parent"),
            labels: Arc::from([Arc::from("Parent")]),
            effective_from: sequence,
        },
        properties: ElementPropertyMap::from(if update {
            serde_json::json!({"items":[{"id":"a"}]})
        } else {
            serde_json::json!({"items":[{"id":"a"},{"id":"b"}]})
        }),
    };
    let change = if update {
        SourceChange::update(element)
    } else {
        SourceChange::Insert { element }
    };
    let timestamp = chrono::DateTime::from_timestamp_millis(sequence as i64).expect("time");
    if !raw_metadata {
        return Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: GraphChangeCodec::encode_change(
                change,
                StreamId::try_new("source/out")?,
                sequence,
                Some(timestamp),
            )?,
        });
    }
    let source_id = ComponentId::try_new("aa4b0192-1f0f-5bb8-a458-820438ee7bea")?;
    let source = SourceEventWrapper::with_sequence(
        source_id.clone(),
        SourceEvent::Change(change),
        timestamp,
        sequence,
        None,
    );
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_source_event(
            Arc::new(source),
            &source_id,
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?,
    })
}

type Query = drasi_host_sdk::computation::NativeComponentProxy;

async fn persistent_query(path: &std::path::Path) -> Result<Query> {
    persistent_query_named(
        path,
        ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c")?,
        StreamId::try_new("query/out")?,
    )
    .await
}

/// A persistent query from the continuous query plugin, driven directly.
async fn persistent_query_named(
    path: &std::path::Path,
    id: ComponentId,
    output_stream: StreamId,
) -> Result<Query> {
    let plugin = drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin()?,
    )?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .context("indexed query factory")?;
    let mut query = factory.create_component_with_processing(
        id,
        serde_json::json!({
            "query": "MATCH (n:Child) RETURN n.id AS id",
            "stream": output_stream.as_str(),
            "outboxCapacity": 8,
        }),
        drasi_computation_plugin_sdk::Scope {
            instance_id: "middleware-durability".into(),
            graph_id: "middleware-durability".into(),
            generation: 1,
        },
        LegacyIndexProviderAdapter::new(Arc::new(RocksDbIndexProvider::new(path, false, false))),
    )?;
    query.initialize(&lifecycle_contexts::initialize()).await?;
    query.start(&lifecycle_contexts::start()).await?;
    Ok(query)
}

async fn durable_middleware(
    path: &std::path::Path,
    registry: Arc<MiddlewareTypeRegistry>,
    capacity: usize,
) -> Result<MiddlewareTransformer> {
    let mut middleware = MiddlewareTransformer::new_durable(
        definition()?,
        registry,
        LegacyIndexProviderAdapter::new(Arc::new(RocksDbIndexProvider::new(path, false, false))),
        DurableMiddlewareOptions {
            graph_id: "middleware-durability".into(),
            outbox_capacity: NonZeroUsize::new(capacity).expect("capacity"),
        },
    )
    .await?;
    middleware.start(&lifecycle_contexts::start()).await?;
    Ok(middleware)
}

async fn child_ids(query: &Query) -> Result<Vec<String>> {
    let mut values = Vec::new();
    let rows = query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")?
        .recovery_view(None)
        .await?
        .snapshot
        .rows;
    for row in rows.values() {
        let row = QueryChangeCodec::decode_row(row)?;
        let Some(VariableValue::String(value)) = row.values.get("id") else {
            anyhow::bail!("query row omitted its child ID");
        };
        values.push(value.to_string());
    }
    values.sort();
    Ok(values)
}

async fn deliver(query: &mut Query, outputs: &[OutputEnvelope]) -> Result<usize> {
    let mut emitted = 0;
    for output in outputs {
        let output = query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: output.envelope.clone(),
            })
            .await?;
        query.delivery_completed(&output).await?;
        emitted += output.len();
    }
    Ok(emitted)
}

#[tokio::test]
async fn persistent_query_must_not_silently_accept_volatile_stateful_middleware() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut middleware = MiddlewareTransformer::new(
        definition()?,
        drasi_computation_transformer_query::default_middleware_registry(),
    )?;
    middleware.start(&lifecycle_contexts::start()).await?;
    let mut query = persistent_query(directory.path()).await?;
    let mut output = middleware.transform(input(1, false)?).await?;
    assert_eq!(output.len(), 1);
    let accepted = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output.remove(0).envelope,
        })
        .await;
    assert!(accepted.is_err(), "persistent query must reject a known volatile middleware boundary rather than imply restart safety");
    assert!(
        format!("{:#}", accepted.as_ref().expect_err("rejected input"))
            .contains("cannot recover through volatile middleware"),
        "{accepted:?}"
    );
    // A query that refused its first input has no published results yet.
    match query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")?
        .recovery_view(None)
        .await
    {
        Ok(view) => assert!(view.snapshot.rows.is_empty()),
        Err(drasi_computation_contracts::OutputReadError::NotReady(_)) => {}
        Err(error) => return Err(error.into()),
    }
    middleware.stop(&lifecycle_contexts::stop()).await?;
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn durable_unwind_reconstruction_recovers_state_and_unconfirmed_delivery() -> Result<()> {
    let registry = drasi_computation_transformer_query::default_middleware_registry();
    for raw_metadata in [false, true] {
        for delivered_before_restart in [false, true] {
            let directory = tempfile::tempdir()?;
            let middleware_path = directory.path().join("middleware");
            let query_path = directory.path().join("query");
            let first_output = {
                let mut middleware =
                    durable_middleware(&middleware_path, registry.clone(), 8).await?;
                let mut query = persistent_query(&query_path).await?;
                let output = middleware
                    .transform(source_input(1, false, raw_metadata)?)
                    .await?;
                assert_eq!(output.len(), 1);
                if delivered_before_restart {
                    assert_eq!(deliver(&mut query, &output).await?, 1);
                    assert_eq!(child_ids(&query).await?, ["a", "b"]);
                }
                // No completion callback: publication or its acknowledgement was lost.
                middleware.stop(&lifecycle_contexts::stop()).await?;
                query.stop(&lifecycle_contexts::stop()).await?;
                output[0].envelope.clone()
            };

            let mut middleware = durable_middleware(&middleware_path, registry.clone(), 8).await?;
            let mut query = persistent_query(&query_path).await?;
            assert!(middleware.has_pending_emissions());
            let replay = middleware.on_wakeup().await?;
            assert_eq!(replay.len(), 1);
            assert_eq!(
                replay[0].envelope.changes().id(),
                first_output.changes().id()
            );
            assert!(replay[0].envelope.system().sequence() > first_output.system().sequence());
            assert_eq!(
                GraphProducerProgress::from_envelope(&replay[0].envelope)?,
                GraphProducerProgress::from_envelope(&first_output)?,
            );
            assert_eq!(
                GraphChangeCodec::source_metadata(&replay[0].envelope)?,
                GraphChangeCodec::source_metadata(&first_output)?,
            );
            assert_eq!(
                deliver(&mut query, &replay).await?,
                usize::from(!delivered_before_restart),
                "logical progress, not fresh transport sequence, controls duplicate handling"
            );
            assert_eq!(child_ids(&query).await?, ["a", "b"]);
            middleware.delivery_completed(&replay).await?;
            assert!(!middleware.has_pending_emissions());

            let update = middleware
                .transform(source_input(2, true, raw_metadata)?)
                .await?;
            assert_eq!(update.len(), 1);
            deliver(&mut query, &update).await?;
            assert_eq!(
                child_ids(&query).await?,
                ["a"],
                "removed children must not survive reconstruction"
            );
            middleware.delivery_completed(&update).await?;
            middleware.stop(&lifecycle_contexts::stop()).await?;
            query.stop(&lifecycle_contexts::stop()).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn full_middleware_retention_preserves_input_for_retry_after_durable_confirmation(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut middleware = durable_middleware(
        &directory.path().join("middleware"),
        drasi_computation_transformer_query::default_middleware_registry(),
        1,
    )
    .await?;
    let mut query = persistent_query(&directory.path().join("query")).await?;
    let first = middleware.transform(input(1, false)?).await?;
    let error = middleware
        .transform(input(2, true)?)
        .await
        .expect_err("unconfirmed output is retained");
    assert!(matches!(
        error.downcast_ref::<MiddlewareRecoveryError>(),
        Some(MiddlewareRecoveryError::RetentionExhausted)
    ));
    assert!(child_ids(&query).await?.is_empty());
    deliver(&mut query, &first).await?;
    middleware.delivery_completed(&first).await?;
    let second = middleware.transform(input(2, true)?).await?;
    deliver(&mut query, &second).await?;
    assert_eq!(child_ids(&query).await?, ["a"]);
    middleware.delivery_completed(&second).await?;
    middleware.stop(&lifecycle_contexts::stop()).await?;
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

const CRASH_EXIT: i32 = 73;

#[tokio::test]
#[ignore = "subprocess worker invoked by durable middleware crash scenarios"]
async fn middleware_recovery_crash_worker() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("DRASI_MIDDLEWARE_CRASH_ROOT")?);
    let phase = std::env::var("DRASI_MIDDLEWARE_CRASH_PHASE")?;
    let boundary = std::env::var("DRASI_MIDDLEWARE_CRASH_BOUNDARY")?;
    let raw_metadata = std::env::var("DRASI_MIDDLEWARE_CRASH_RAW")? == "true";
    let mut middleware = durable_middleware(
        &root.join("middleware"),
        drasi_computation_transformer_query::default_middleware_registry(),
        8,
    )
    .await?;
    let mut first = persistent_query_named(
        &root.join("first"),
        ComponentId::try_new("00000000-0000-0000-0000-000000000001")?,
        StreamId::try_new("first/out")?,
    )
    .await?;
    let mut second = persistent_query_named(
        &root.join("second"),
        ComponentId::try_new("00000000-0000-0000-0000-000000000002")?,
        StreamId::try_new("second/out")?,
    )
    .await?;
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(64 * 1024 * 1024).expect("limit"));
    codec.register_schema(GraphChangeCodec::schema())?;

    if phase == "seed" {
        let output = middleware
            .transform(source_input(1, false, raw_metadata)?)
            .await?;
        assert_eq!(output.len(), 1);
        let mut saved = std::fs::File::create(root.join("initial-envelope.bin"))?;
        saved.write_all(&codec.encode(&output[0].envelope)?)?;
        saved.sync_all()?;
        if boundary != "before-delivery" {
            deliver(&mut first, &output).await?;
            assert_eq!(child_ids(&first).await?, ["a", "b"]);
        }
        if matches!(boundary.as_str(), "after-delivery" | "after-confirmation") {
            deliver(&mut second, &output).await?;
            assert_eq!(child_ids(&second).await?, ["a", "b"]);
        }
        if boundary == "after-confirmation" {
            middleware.delivery_completed(&output).await?;
        }
        // Intentionally bypass all component stops and destructors.
        std::process::exit(CRASH_EXIT);
    }

    anyhow::ensure!(phase == "recover", "unknown crash worker phase");
    let original = codec.decode(&std::fs::read(root.join("initial-envelope.bin"))?)?;
    if boundary == "after-confirmation" {
        assert!(!middleware.has_pending_emissions());
    } else {
        assert!(middleware.has_pending_emissions());
        let replay = middleware.on_wakeup().await?;
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].envelope.changes().id(), original.changes().id());
        assert!(replay[0].envelope.system().sequence() > original.system().sequence());
        assert_eq!(
            GraphProducerProgress::from_envelope(&replay[0].envelope)?,
            GraphProducerProgress::from_envelope(&original)?,
        );
        assert_eq!(
            deliver(&mut first, &replay).await?,
            usize::from(boundary == "before-delivery"),
        );
        assert_eq!(
            deliver(&mut second, &replay).await?,
            usize::from(boundary != "after-delivery"),
        );
        middleware.delivery_completed(&replay).await?;
    }
    assert_eq!(child_ids(&first).await?, ["a", "b"]);
    assert_eq!(child_ids(&second).await?, ["a", "b"]);

    let update = middleware
        .transform(source_input(2, true, raw_metadata)?)
        .await?;
    assert_eq!(
        GraphProducerProgress::from_envelope(&update[0].envelope)?
            .expect("logical progress")
            .sequence(),
        2
    );
    deliver(&mut first, &update).await?;
    deliver(&mut second, &update).await?;
    middleware.delivery_completed(&update).await?;
    assert_eq!(child_ids(&first).await?, ["a"]);
    assert_eq!(child_ids(&second).await?, ["a"]);
    middleware.stop(&lifecycle_contexts::stop()).await?;
    first.stop(&lifecycle_contexts::stop()).await?;
    second.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn abrupt_process_exit_recovers_state_delivery_and_partial_fanout() -> Result<()> {
    let executable = std::env::current_exe()?;
    for raw_metadata in [false, true] {
        for boundary in [
            "before-delivery",
            "partial-fanout",
            "after-delivery",
            "after-confirmation",
        ] {
            let directory = tempfile::tempdir()?;
            for phase in ["seed", "recover"] {
                let child = tokio::process::Command::new(&executable)
                    .args([
                        "--ignored",
                        "--exact",
                        "middleware_recovery_crash_worker",
                        "--nocapture",
                    ])
                    .env("DRASI_MIDDLEWARE_CRASH_ROOT", directory.path())
                    .env("DRASI_MIDDLEWARE_CRASH_PHASE", phase)
                    .env("DRASI_MIDDLEWARE_CRASH_BOUNDARY", boundary)
                    .env("DRASI_MIDDLEWARE_CRASH_RAW", raw_metadata.to_string())
                    .env("RUST_LOG", "error")
                    .kill_on_drop(true)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let output =
                    tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
                        .await
                        .with_context(|| format!("{phase}/{boundary} worker timed out"))??;
                let expected = if phase == "seed" { CRASH_EXIT } else { 0 };
                anyhow::ensure!(
                    output.status.code() == Some(expected),
                    "{phase}/{boundary}, raw={raw_metadata}: expected exit {expected}, got {}; stdout={}; stderr={}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
        }
    }
    Ok(())
}

#[allow(dead_code)]
mod lifecycle_contexts {
    use drasi_lib::computation::v1::{
        CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
        PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    };

    fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }

    pub fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }

    pub fn start() -> StartContext {
        StartContext::new(scope())
    }

    pub fn pause() -> PauseContext {
        PauseContext::new(scope())
    }

    pub fn resume() -> ResumeContext {
        ResumeContext::new(scope())
    }

    pub fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }

    pub fn dispose() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
            .expect("shutdown preserves state")
    }

    pub fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("removal may erase state")
    }
}
