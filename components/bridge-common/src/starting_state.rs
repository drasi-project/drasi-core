// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The producer's current contents a volatile link carries (4.6). The sender
//! sends them at the start of each session, before any change; the receiver
//! keeps them current with every change it admits and serves them, at the
//! position of its last output, as the starting state of the bridge source's
//! subscribers. The rows and that position change together, so a subscriber that
//! starts from them skips exactly the outputs they cover.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

use drasi_contracts::{
    sync::MutexExt, ChangeEnvelope, ChangeOperation, GraphChangeCodec, GraphProducerIdentity,
    OutputCursor, OutputReadError, OutputSnapshot, Record, RecordImage, StreamId,
};
use drasi_core_types::models::{Element, SourceChange};
use drasi_plugin_sdk::continuous_model::Rows;
use tokio::sync::watch;

use crate::{BridgeError, PortableEnvelopeCodec};

/// What the receiver holds of the producer's current contents.
pub(crate) enum Contents {
    /// No session has said yet: a subscriber waits.
    Waiting,
    /// The producer gives no starting state: a subscriber starts empty.
    Absent,
    /// The producer's current contents.
    Rows(Rows),
}

/// One activation of the receiver: its output identity, the position of its
/// last output and the contents as of that output.
pub(crate) struct View {
    pub(crate) identity: GraphProducerIdentity,
    pub(crate) emitted: u64,
    pub(crate) contents: Contents,
}

/// The starting state the bridge source serves, shared by the source's
/// snapshot provider and each activation's receiver.
pub struct StartingState {
    view: Mutex<Option<View>>,
    changes: watch::Sender<u64>,
    /// The position the next activation's outputs follow.
    floor: AtomicU64,
}

impl Default for StartingState {
    fn default() -> Self {
        Self {
            view: Mutex::new(None),
            changes: watch::channel(0).0,
            floor: AtomicU64::new(0),
        }
    }
}

impl StartingState {
    /// Has the next activation's outputs follow position `floor`: the
    /// sequence of the source's last output, which its graph keeps when the
    /// source starts again or is recreated.
    pub fn continue_after(&self, floor: u64) {
        self.floor.store(floor, Ordering::Release);
    }

    /// Begins an activation with output `identity`: nothing is emitted after
    /// the floor and no session has said what it carries.
    pub(crate) fn begin(&self, identity: GraphProducerIdentity) {
        let emitted = self.floor.load(Ordering::Acquire);
        self.update(|view| {
            *view = Some(View {
                identity,
                emitted,
                contents: Contents::Waiting,
            })
        });
    }

    /// Ends the activation: a subscriber is told the source is not running.
    pub fn end(&self) {
        self.update(|view| *view = None);
    }

    /// Runs `change` on the current activation's view and wakes waiting
    /// subscribers.
    pub(crate) fn update<T>(&self, change: impl FnOnce(&mut Option<View>) -> T) -> T {
        let result = change(&mut self.view.lock_recover());
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
        result
    }

    /// The position of the last output of the current activation.
    pub(crate) fn emitted(&self) -> u64 {
        self.view
            .lock_recover()
            .as_ref()
            .map_or(0, |view| view.emitted)
    }

    /// The contents at the position of the last output, once a session has
    /// said what it carries: empty when the producer gives no starting state.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError::NotReady`] while the source is not running.
    pub async fn snapshot(&self, dataset: &str) -> Result<OutputSnapshot, OutputReadError> {
        let mut changes = self.changes.subscribe();
        loop {
            {
                let view = self.view.lock_recover();
                let Some(view) = view.as_ref() else {
                    return Err(OutputReadError::NotReady(
                        "the bridge source is not running".into(),
                    ));
                };
                let records = match &view.contents {
                    Contents::Waiting => None,
                    Contents::Absent => Some(Rows::new()),
                    Contents::Rows(rows) => Some(rows.clone()),
                };
                if let Some(records) = records {
                    return OutputSnapshot::try_new(
                        OutputCursor::try_new(view.identity.clone(), view.emitted)?,
                        dataset,
                        GraphChangeCodec::schema().descriptor().clone(),
                        records,
                    );
                }
                changes.borrow_and_update();
            }
            changes
                .changed()
                .await
                .map_err(|_| OutputReadError::Retired)?;
        }
    }
}

/// Adds the rows of one part of the producer's contents to `rows`.
///
/// # Errors
///
/// Returns an error unless every operation adds a full record.
pub(crate) fn add_contents(rows: &mut Rows, operations: &[ChangeOperation]) -> crate::Result<()> {
    for operation in operations {
        let ChangeOperation::Added { after, .. } = operation else {
            return Err(BridgeError::invalid(
                "the producer's contents are additions of full records",
            ));
        };
        if after.image() != RecordImage::Full {
            return Err(BridgeError::invalid(
                "the producer's contents are additions of full records",
            ));
        }
        rows.insert(after.identity().clone(), after.clone());
    }
    Ok(())
}

/// The producer's contents `rows` as encoded frames of additions on
/// `stream`, each within the link's limits; one empty frame when there are
/// none.
///
/// # Errors
///
/// Returns an error when a record does not fit in a frame.
pub fn encode_contents(
    codec: &PortableEnvelopeCodec,
    stream: &StreamId,
    rows: &Rows,
    max_operations: usize,
) -> crate::Result<Vec<Vec<u8>>> {
    let records: Vec<Record> = rows.values().cloned().collect();
    let mut pending: std::collections::VecDeque<&[Record]> =
        records.chunks(max_operations.max(1)).collect();
    let mut parts = Vec::new();
    while let Some(chunk) = pending.pop_front() {
        let sequence = u64::try_from(parts.len())
            .ok()
            .and_then(|part| part.checked_add(1))
            .ok_or_else(|| BridgeError::invalid("too many parts of the producer's contents"))?;
        match additions(stream, sequence, chunk).and_then(|envelope| codec.encode(&envelope)) {
            Ok(bytes) => parts.push(bytes),
            // Larger than a frame: halve it.
            Err(_) if chunk.len() > 1 => {
                let (front, back) = chunk.split_at(chunk.len() / 2);
                pending.push_front(back);
                pending.push_front(front);
            }
            Err(error) => return Err(error),
        }
    }
    if parts.is_empty() {
        parts.push(Vec::new());
    }
    Ok(parts)
}

fn additions(
    stream: &StreamId,
    sequence: u64,
    records: &[Record],
) -> crate::Result<ChangeEnvelope> {
    let changes = records
        .iter()
        .map(|record| {
            Ok(SourceChange::Insert {
                element: Element::try_from(
                    GraphChangeCodec::decode_element(record).map_err(BridgeError::invalid_cause)?,
                )
                .map_err(BridgeError::invalid_cause)?,
            })
        })
        .collect::<crate::Result<Vec<_>>>()?;
    GraphChangeCodec::encode_changes(&changes, stream.clone(), sequence, None)
        .map_err(BridgeError::invalid_cause)
}
