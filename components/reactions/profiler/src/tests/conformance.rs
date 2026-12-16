// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared reaction conformance scenarios, linked, on both Tokio flavours.

use crate::ProfilerReactionFactory;
use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::{
    ComponentId, FingerprintChange, InputEnvelope, PortId, QueryChangeCodec, QueryOutputMetadata,
    ResultNodeProjector, StreamId, SystemMetadata,
};
use drasi_plugin_sdk::lifecycle::{FailureKind, StopMode};
use drasi_plugin_sdk::testing::{contexts, create_reaction, ReactionConformance, ReactionProbe};
use drasi_plugin_sdk::types::evaluation::context::QueryPartEvaluationContext;
use drasi_plugin_sdk::types::evaluation::variable_value::VariableValue;
use drasi_plugin_sdk::types::profiling::ProfilingMetadata;
use serde_json::{json, Value};

const ID: &str = "3a9e2c71-0d4b-4f86-9b1e-6c2d8f5a7e03";
const QUERY: &str = "7b1d4e90-2c6a-4f3e-8d5b-9a0c1e2f3d45";

/// Builds query outputs that carry profiling metadata. The profiler's only
/// effect is its periodic report, so a handled input is the delivery.
struct Probe;

#[async_trait::async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        let query = ComponentId::try_new(QUERY)?;
        let row = QueryPartEvaluationContext::Adding {
            after: [("value".into(), VariableValue::Integer(1.into()))].into(),
            row_signature: sequence,
        };
        let envelope = QueryChangeCodec::encode_evaluation(
            None,
            &query,
            SystemMetadata::new(StreamId::try_new(format!("{QUERY}/out"))?, sequence),
            &ResultNodeProjector::try_new(&format!("{QUERY}/out"), None)?,
            &[row],
            QueryOutputMetadata {
                query_id: drasi_plugin_sdk::types::ComponentId::try_new(QUERY)?,
                input_origin: None,
                timestamp: Default::default(),
                metadata: Default::default(),
                profiling: Some(ProfilingMetadata {
                    source_send_ns: Some(1),
                    query_receive_ns: Some(2),
                    ..Default::default()
                }),
            },
        )?
        .context("the row is an output")?;
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope,
        })
    }

    async fn expect_delivered(&self, _configuration: &Value, _count: usize) -> Result<()> {
        Ok(())
    }
}

fn conformance() -> ReactionConformance<'static> {
    ReactionConformance::new(&ProfilerReactionFactory, ID, Vec::new()).expect("conformance")
}

macro_rules! both_flavors {
    ($name:ident, $body:expr) => {
        mod $name {
            use super::*;

            #[tokio::test(flavor = "current_thread")]
            async fn current_thread() -> Result<()> {
                $body.await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn multi_thread() -> Result<()> {
                $body.await
            }
        }
    };
}

both_flavors!(lifecycle, async {
    conformance()
        .lifecycle(json!({"reportIntervalMs": 10}), &Probe)
        .await
});

both_flavors!(dispose_matrix, async {
    conformance().dispose_matrix(json!({})).await
});

#[test]
fn configuration_round_trips() -> Result<()> {
    conformance().configuration_round_trip(&[
        json!({}),
        json!({"windowSize": 10, "reportIntervalMs": 250, "onPermanentFailure": "skip"}),
    ])
}

#[test]
fn every_change_rebuilds_the_reaction() -> Result<()> {
    let current = json!({});
    conformance().change_matrix(
        &current,
        &[
            (current.clone(), Some(FingerprintChange::None)),
            (json!({"windowSize": 10}), Some(FingerprintChange::Runtime)),
            (
                json!({"reportIntervalMs": 250}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"windowSize": 0}), None),
            (json!({"reportIntervalSecs": 1}), None),
        ],
    )
}

#[tokio::test]
async fn a_pre_cancelled_start_starts_nothing_and_the_reaction_starts_afterwards() -> Result<()> {
    let mut reaction =
        create_reaction(&ProfilerReactionFactory, conformance().id(), json!({}), &[])?;
    let error = reaction
        .start(&mut contexts::cancelled_start())
        .await
        .err()
        .context("a cancelled start must fail")?;
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert!(reaction.handle(Probe.input(1)?).await.is_err());
    reaction.start(&mut contexts::start()).await?;
    reaction.handle(Probe.input(1)?).await?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[tokio::test]
async fn an_input_without_query_metadata_fails_permanently() -> Result<()> {
    let mut reaction =
        create_reaction(&ProfilerReactionFactory, conformance().id(), json!({}), &[])?;
    reaction.start(&mut contexts::start()).await?;
    let mut input = Probe.input(1)?;
    input.envelope = drasi_plugin_sdk::contracts::GraphChangeCodec::encode_changes(
        &[],
        StreamId::try_new("source/out")?,
        1,
        None,
    )?;
    let error = reaction.handle(input).await.err().context("must fail")?;
    assert!(drasi_plugin_sdk::contracts::delivery_failure_class(&error)
        .is_some_and(|class| class.is_permanent()));
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}
