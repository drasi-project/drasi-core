// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::replication::{tests::config, MySqlOutput, MySqlRetention};
use drasi_core_types::interface::StorageDurability;
use std::num::NonZeroU64;

struct Progress {
    id: ComponentId,
    snapshot: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl SourceProgressProvider for Progress {
    fn graph_id(&self) -> &str {
        "graph"
    }
    fn component_id(&self) -> &ComponentId {
        &self.id
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.snapshot.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.snapshot.subscribe()))
    }
}

struct State {
    durability: StorageDurability,
    bytes: Mutex<Option<Bytes>>,
}

#[async_trait::async_trait]
impl BootstrapState for State {
    fn durability(&self) -> StorageDurability {
        self.durability
    }
    async fn read(&self) -> Result<Option<Bytes>> {
        Ok(self.bytes.lock().expect("state").clone())
    }
    async fn write(&self, state: Bytes) -> Result<()> {
        *self.bytes.lock().expect("state") = Some(state);
        Ok(())
    }
}

/// A subscriber's snapshot with fresh progress (`persistent`, reset
/// `generation` times) and `saved` handover state.
fn subscriber(
    persistent: bool,
    generation: u64,
    saved: Option<&Handover>,
) -> Result<(MySqlSnapshot, State)> {
    let mut settings = config(3306, MySqlOutput::Transactions);
    settings.replay = Some(MySqlRetention::UntilProcessed);
    settings.start = MySqlStartPosition::Snapshot {
        lock_timeout_ms: NonZeroU64::new(1000).expect("timeout"),
    };
    let progress = SourceProgressView::new(Arc::new(Progress {
        id: ComponentId::try_new("5ac0e4a1-0b1c-5d2e-8f3a-4b5c6d7e8f90")?,
        snapshot: watch::channel(Arc::new(SourceProgressSnapshot {
            ready: true,
            recovered: true,
            persistent,
            reset_generation: generation,
            ..Default::default()
        }))
        .0,
    }));
    let snapshot = MySqlSnapshot::new(
        ComponentId::try_new("93512f85-f44f-5305-95b6-2da879375a03")?,
        StreamId::try_new("changes")?,
        settings,
        progress,
    )?;
    let state = State {
        durability: if persistent {
            StorageDurability::LOCAL_PROCESS_RESTART
        } else {
            StorageDurability::VOLATILE
        },
        bytes: Mutex::new(saved.map(serde_json::to_vec).transpose()?.map(Bytes::from)),
    };
    Ok((snapshot, state))
}

fn completed(snapshot: &MySqlSnapshot, generation: u64) -> Result<Handover> {
    Ok(Handover {
        version: 1,
        scope: snapshot.scope()?,
        position: Some(Position {
            version: 2,
            binding: [7; 32],
            file: "mysql-bin.000001".into(),
            start: 4,
            end: 400,
            digest: [9; 32],
        }),
        completed: true,
        generation,
    })
}

#[tokio::test]
async fn a_memory_subscriber_takes_a_snapshot_with_volatile_state() -> Result<()> {
    let (snapshot, state) = subscriber(false, 0, None)?;
    assert_eq!(
        snapshot.prepare_with_state(&state).await?,
        BootstrapPreparation::Ready
    );
    let (durable, volatile) = subscriber(true, 0, None)?;
    let volatile = State {
        durability: StorageDurability::VOLATILE,
        ..volatile
    };
    assert!(
        durable.prepare_with_state(&volatile).await.is_err(),
        "a durable subscriber keeps its handover durably"
    );
    Ok(())
}

#[tokio::test]
async fn a_reset_subscriber_starts_a_new_snapshot_over_its_old_handover() -> Result<()> {
    let (probe, _) = subscriber(true, 1, None)?;
    let old = completed(&probe, 0)?;
    let (reset, state) = subscriber(true, 1, Some(&old))?;
    assert_eq!(
        reset.prepare_with_state(&state).await?,
        BootstrapPreparation::Ready
    );
    // Without a reset, completed handover state over fresh progress is
    // still refused.
    let (fresh, state) = subscriber(true, 0, Some(&old))?;
    assert!(fresh.prepare_with_state(&state).await.is_err());
    Ok(())
}
