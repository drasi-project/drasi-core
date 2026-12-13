// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.network/grpc-delivery`, handed operations as the host
//! `DeliveryRunner` hands them.

use super::*;
use drasi_plugin_sdk::contracts::{
    DeliveryBatch, DeliveryFailureClass, DeliveryScope, EnvelopeCodec, GraphChangeCodec,
    GraphProducerIdentity, GraphProducerProgress,
};
use drasi_plugin_sdk::testing::create_request;
use drasi_plugin_sdk::{Component, ControlSender, PluginDeliveryReaction};
use std::num::NonZeroUsize;

fn delivery_reaction(configuration: Value) -> Result<Box<dyn PluginDeliveryReaction>> {
    let factory = GrpcDeliveryReactionFactory;
    let mut request = create_request(&factory, &ComponentId::try_new(ID)?, configuration);
    request.inputs = inputs();
    match factory
        .create(
            &request,
            ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none(),
        )?
        .component
    {
        Component::DeliveryReaction(reaction) => Ok(reaction),
        _ => anyhow::bail!("factory did not create a delivery reaction"),
    }
}

async fn started(configuration: Value) -> Result<Box<dyn PluginDeliveryReaction>> {
    let mut reaction = delivery_reaction(configuration)?;
    reaction.initialize(&contexts::initialize()).await?;
    reaction.start(&mut contexts::start()).await?;
    Ok(reaction)
}

/// A durable producer's batch of `rooms` inserts at `sequence`.
fn batch(sequence: u64, rooms: usize) -> Result<DeliveryBatch> {
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).context("bound")?);
    codec.register_schema(GraphChangeCodec::schema())?;
    let producer = GraphProducerIdentity::new(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new(Q)?,
        StreamId::try_new("q/out")?,
        true,
    )?;
    let mut input = input_of(sequence, rooms)?;
    GraphProducerProgress::annotate(&mut input.envelope, &producer, sequence)?;
    DeliveryBatch::new(
        DeliveryScope::new("instance".into(), "graph".into(), ComponentId::try_new(ID)?)?,
        input,
        &codec,
    )
}

fn class(error: &anyhow::Error) -> Option<DeliveryFailureClass> {
    drasi_plugin_sdk::contracts::delivery_failure_class(error)
}

#[test]
fn metadata_declares_delivery_tracking_without_host_batching() -> Result<()> {
    let metadata = GrpcDeliveryReactionFactory.metadata();
    assert_eq!(metadata.implementation.name.as_ref(), NETWORK_GRPC_DELIVERY);
    assert_eq!(
        metadata.capabilities.services.delivery_reaction,
        Some(DeliveryReactionMode::External)
    );
    assert!(!metadata.capabilities.services.reaction_batching);
    assert!(metadata.capabilities.binds_inputs && metadata.capabilities.erases_owned_state);
    for field in config::BATCHING_FIELDS {
        assert!(
            !metadata.configuration.fields.contains_key(field),
            "{field}"
        );
    }
    assert!(metadata.configuration.fields["tlsClientPrivateKeyPem"].secret);
    Ok(())
}

#[test]
fn configuration_refuses_batching_and_round_trips() -> Result<()> {
    for field in config::BATCHING_FIELDS {
        let value = with(base("grpc://127.0.0.1:50052"), json!({ field: 1 }));
        assert!(GrpcDeliveryConfig::parse(value).is_err(), "{field}");
    }
    let value = with(
        base("grpc://127.0.0.1:50052"),
        json!({"metadata": {"x-tenant": "a"}, "onPermanentFailure": "skip", "outputFormat": "proto"}),
    );
    let reaction = delivery_reaction(value.clone())?;
    let exposed = reaction.configuration()?;
    for field in config::BATCHING_FIELDS {
        assert!(exposed.get(field).is_none(), "{field}");
    }
    assert_eq!(
        GrpcDeliveryConfig::parse(exposed)?,
        GrpcDeliveryConfig::parse(value)?
    );
    Ok(())
}

#[test]
fn assessment_follows_the_grpc_reaction() -> Result<()> {
    let id = ComponentId::try_new(ID)?;
    let current = base("grpc://127.0.0.1:50052");
    let mut moved = inputs();
    moved[0].stream = StreamId::try_new("q/moved")?;
    let assess = |proposed: Value, inputs: &[InputBinding]| {
        let mut request =
            update_request(&GrpcDeliveryReactionFactory, &id, current.clone(), proposed);
        request.proposed.inputs = inputs.to_vec();
        request.current.inputs = self::inputs();
        GrpcDeliveryReactionFactory
            .update_planner()
            .expect("factory planner")
            .assess(&request)
            .ok()
            .and_then(|assessment| assessment.plan())
            .map(|plan| UpdateBoundary::from(plan.mode))
    };
    let unchanged = self::inputs();
    assert_eq!(
        assess(
            with(current.clone(), json!({"metadata": {"x-a": "b"}})),
            &unchanged
        ),
        Some(UpdateBoundary::Pause)
    );
    assert_eq!(
        assess(base("grpc://127.0.0.1:50053"), &unchanged),
        Some(UpdateBoundary::Stop)
    );
    assert_eq!(
        assess(
            with(current.clone(), json!({"onPermanentFailure": "skip"})),
            &unchanged
        ),
        Some(UpdateBoundary::Replace)
    );
    assert_eq!(
        assess(current.clone(), &moved),
        Some(UpdateBoundary::Replace),
        "a change to the bound inputs replaces it"
    );
    assert_eq!(
        assess(
            with(current.clone(), json!({"maxBatchSize": 10})),
            &unchanged
        ),
        None
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn each_operation_is_one_request_with_its_delivery_id() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(with(
        base(&receiver.endpoint()),
        json!({"metadata": {"x-query-sequence": "items"}}),
    ))
    .await?;
    let batch = batch(4, 2)?;
    reaction.handle(batch.item(0)?).await?;
    reaction.handle(batch.item(1)?).await?;
    assert_eq!(receiver.state.calls(), 2, "one request per operation");
    for index in 0..2 {
        let expected = batch.item(index)?.id.to_string();
        assert_eq!(
            receiver.state.header(index, "x-drasi-delivery-id"),
            Some(expected.clone())
        );
        let request = receiver.state.request(index);
        assert_eq!(request.metadata["x-drasi-delivery-id"], expected);
        assert_eq!(request.metadata["x-query-sequence"], "items");
        let changes = request.changes.context("changes")?;
        assert_eq!(changes.changes.len(), 1);
        let output = changes.output.context("output")?;
        assert_eq!(
            (output.component.as_str(), output.port.as_str()),
            (Q, "out")
        );
    }
    assert_ne!(
        receiver.state.header(0, "x-drasi-delivery-id"),
        receiver.state.header(1, "x-drasi-delivery-id")
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_retried_operation_carries_the_same_delivery_id() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    let batch = batch(9, 1)?;
    receiver.state.fail(Code::Unavailable, 1);
    let error = reaction
        .handle(batch.item(0)?)
        .await
        .expect_err("transient");
    assert_eq!(
        class(&error),
        Some(DeliveryFailureClass::Transient {
            retry_after_ms: None
        })
    );
    reaction.handle(batch.item(0)?).await?;
    assert_eq!(receiver.state.calls(), 2);
    assert_eq!(
        receiver.state.header(0, "x-drasi-delivery-id"),
        receiver.state.header(1, "x-drasi-delivery-id")
    );
    assert_eq!(receiver.state.request(0), receiver.state.request(1));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_rejected_operation_is_settled_as_skipped_only_under_skip() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    receiver.state.reject.store(true, Ordering::SeqCst);
    let batch = batch(2, 1)?;
    let mut stall = started(base(&receiver.endpoint())).await?;
    let error = stall.handle(batch.item(0)?).await.expect_err("rejected");
    assert_eq!(class(&error), Some(DeliveryFailureClass::Permanent));
    let mut skip = started(with(
        base(&receiver.endpoint()),
        json!({"onPermanentFailure": "skip"}),
    ))
    .await?;
    let error = skip.handle(batch.item(0)?).await.expect_err("skipped");
    assert_eq!(class(&error), Some(DeliveryFailureClass::Skipped));
    receiver.state.fail(Code::Unavailable, 1);
    let error = skip.handle(batch.item(0)?).await.expect_err("transient");
    assert_eq!(
        class(&error),
        Some(DeliveryFailureClass::Transient {
            retry_after_ms: None
        }),
        "only a permanent failure is settled"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_stopped_delivery_reaction_refuses_delivery() -> Result<()> {
    let receiver = Receiver::start("127.0.0.1:0", None).await?;
    let mut reaction = started(base(&receiver.endpoint())).await?;
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(reaction.handle(batch(1, 1)?.item(0)?).await.is_err());
    assert_eq!(receiver.state.calls(), 0);
    for attempt in [1, 2] {
        reaction
            .dispose(&contexts::dispose(
                drasi_plugin_sdk::lifecycle::DisposeReason::Removal,
                drasi_plugin_sdk::lifecycle::StateIntent::Erase,
                attempt,
            )?)
            .await?;
    }
    Ok(())
}
