// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A durable admission journal takes its subscribers from their edges. A
//! subscriber that subscribes after a restart, at the oldest position the
//! journal still holds, receives everything from there, and the journal keeps
//! that history until the subscriber has handled it. Rebuilds the retired gRPC
//! source's `wal_restart_preserves_late_subscriber_*`.

use std::{collections::BTreeMap, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use drasi_core::{
    computation::ComputationIndexProvider,
    interface::FailureMode,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;

const SOURCE: &str = "f3d5c0a2-71f6-5a49-8d5e-5c2b0e4f7a10";
const CLIENT: &str = "1c7e9b4d-3a2f-5e68-9b0c-4d5e6f7a8b9c";
/// The journal retains the latest 20 inputs.
const CAPACITY: usize = 20;
const TOTAL: u64 = 100;

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero bound")
}

fn event(sequence: u64) -> Result<ChangeEnvelope> {
    Ok(GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("ingress", &sequence.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::default(),
            },
        },
        StreamId::try_new("ingress/out")?,
        sequence,
        None,
    )?)
}

async fn journal(path: &Path) -> Result<Arc<QosChannel>> {
    let provider = RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("bounded storage"),
        ),
    );
    Ok(QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: StreamId::try_new("ingress/out")?,
            capacity: size(CAPACITY),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        },
        provider
            .create_indexes("late-subscribers", &ComponentId::try_new(SOURCE)?)
            .await?,
        FactoryRegistry::standard().envelope_codec(size(1 << 20))?,
        "ingress",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: "late-subscribers".into(),
            graph_id: "late-subscribers".into(),
            component_id: ComponentId::try_new(SOURCE)?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(1),
            receipts_per_producer: size(4),
        }),
    )
    .await?)
}

/// Binds `subscriber`'s edge, as the graph does.
async fn bind(channel: &Arc<QosChannel>, subscriber: &str) -> Result<ProvidedPipe> {
    let resource = ResourceId::try_new("ingress-journal")?;
    Ok(channel
        .definition()
        .pipe(resource.clone(), subscriber, SubscriptionStart::Earliest)
        .bind(&BTreeMap::from([(resource, channel.resource())]))
        .await?)
}

async fn handle(receiver: &mut dyn EnvelopeReceiver, position: u64) -> Result<()> {
    let delivery = tokio::time::timeout(Duration::from_secs(5), receiver.receive())
        .await
        .with_context(|| format!("journal position {position}"))??
        .context("journal entry")?;
    assert_eq!(delivery.envelope().system().sequence(), position);
    delivery
        .into_parts()
        .2
        .context("acknowledgement")?
        .complete(HandlingOutcome::Handled)
        .await?;
    Ok(())
}

async fn restored_journal_holds_history_for_a_late_subscriber() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let client = ComponentId::try_new(CLIENT)?;
    {
        let channel = journal(directory.path()).await?;
        let mut fast = bind(&channel, "fast").await?;
        let mut receiver = fast.pipe.take_receiver()?;
        let session = channel.register_producer(client.clone()).await?;
        for sequence in 1..=TOTAL {
            channel.admit(&session, sequence, &event(sequence)?).await?;
            handle(receiver.as_mut(), sequence).await?;
        }
        fast.control.cancel();
        channel.shutdown().await?;
    }

    let channel = journal(directory.path()).await?;
    let progress = channel.progress().await?;
    assert_eq!(progress.accepted, TOTAL);
    assert_eq!(progress.processed, BTreeMap::from([("fast".into(), TOTAL)]));
    let floor = TOTAL - CAPACITY as u64;
    assert_eq!(progress.earliest_available, Some(floor + 1));
    let error = channel
        .subscribe("too-late", SubscriptionStart::After(floor - 1))
        .await
        .err()
        .context("a position below the retained history")?;
    assert!(
        error.to_string().contains("unavailable history"),
        "{error:#}"
    );
    channel
        .subscribe("slow", SubscriptionStart::After(floor))
        .await?;
    let mut fast = bind(&channel, "fast").await?;
    let mut fast_receiver = fast.pipe.take_receiver()?;
    let session = channel.register_producer(client).await?;
    // The late subscriber holds the retained history: new input waits.
    assert!(matches!(
        channel.admit(&session, TOTAL + 1, &event(TOTAL + 1)?).await,
        Err(PipeError::CapacityExhausted)
    ));
    let mut slow = bind(&channel, "slow").await?;
    let mut slow_receiver = slow.pipe.take_receiver()?;
    for position in floor + 1..=TOTAL {
        handle(slow_receiver.as_mut(), position).await?;
    }
    assert_eq!(
        channel
            .admit(&session, TOTAL + 1, &event(TOTAL + 1)?)
            .await?
            .position,
        TOTAL + 1
    );
    handle(slow_receiver.as_mut(), TOTAL + 1).await?;
    handle(fast_receiver.as_mut(), TOTAL + 1).await?;
    let progress = channel.progress().await?;
    assert_eq!(progress.processed["fast"], TOTAL + 1);
    assert_eq!(progress.processed["slow"], TOTAL + 1);
    assert!(!progress.processed.contains_key("too-late"));
    fast.control.cancel();
    slow.control.cancel();
    channel.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn wal_restart_preserves_late_subscriber_current_thread() -> Result<()> {
    restored_journal_holds_history_for_a_late_subscriber().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wal_restart_preserves_late_subscriber_multiple_threads() -> Result<()> {
    restored_journal_holds_history_for_a_late_subscriber().await
}
