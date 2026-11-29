// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A source with byte positions, an ordering rule, a re-read on resume and a
//! catch-up answer, for subscription tests.
//!
//! Each change is an `Item` node whose position is its big-endian `u64` index
//! in a shared [`ReplayLog`]. Its logical sequence equals its position, so a
//! re-read emits the same logical numbering; the transport sequence always
//! increases. Tests append to the log, ask the running source to re-read from
//! a position, or read the history after a position as a catch-up answer.
//!
//! With a port view ([`ReplayableSource::with_port_view`]) the source starts
//! like a CDC source: it waits until its view is ready, resumes after the
//! confirmed position and numbers its changes above the reserved floor.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};

use crate::computation::v1::{
    ComponentDescriptor, ComponentId, ComponentRecovery, EnvelopeSource, GraphChangeCodec,
    InputPositionComparator, InputPositionPolicy, OutputEnvelope, PipeRequirements, PortDescriptor,
    PortDirection, PortId, QuerySourceProgress, SourceProgressKey, SourceProgressSnapshot,
    StreamId,
};
use drasi_contracts::exchange::{SourceEvent, SourceEventWrapper};

pub(crate) fn position(value: u64) -> Bytes {
    Bytes::copy_from_slice(&value.to_be_bytes())
}

pub(crate) fn position_value(bytes: &[u8]) -> anyhow::Result<u64> {
    Ok(u64::from_be_bytes(bytes.try_into()?))
}

struct Ordinal;

impl InputPositionComparator for Ordinal {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
        Ok(position_value(event)? > position_value(handled)?)
    }
}

#[derive(Default)]
struct LogState {
    /// Number of changes; change `n` (from 1) has position `n`.
    len: u64,
    /// The position after which the source reads next.
    cursor: u64,
    /// Re-read from this position at the next start.
    resume_after: Option<u64>,
    /// How many times the source has started.
    starts: u64,
    /// The port view each start resumed from.
    started_with: Vec<Arc<SourceProgressSnapshot>>,
}

/// The source's history, shared with the test.
#[derive(Default)]
pub(crate) struct ReplayLog {
    state: Mutex<LogState>,
    changed: tokio::sync::Notify,
}

impl ReplayLog {
    fn state(&self) -> std::sync::MutexGuard<'_, LogState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Append `count` changes and return the last position.
    pub(crate) fn append(&self, count: u64) -> u64 {
        let last = {
            let mut state = self.state();
            state.len += count;
            state.len
        };
        self.changed.notify_waiters();
        last
    }

    /// Make the running source re-read every change after `after`.
    pub(crate) fn reread_after(&self, after: u64) {
        self.state().cursor = after;
        self.changed.notify_waiters();
    }

    /// Re-read every change after `after` when the source next starts.
    pub(crate) fn reread_on_start(&self, after: u64) {
        self.state().resume_after = Some(after);
    }

    /// How many times the source has started, so tests can tell that it was
    /// not restarted.
    pub(crate) fn starts(&self) -> u64 {
        self.state().starts
    }

    /// The port view each start resumed from.
    pub(crate) fn started_with(&self) -> Vec<Arc<SourceProgressSnapshot>> {
        self.state().started_with.clone()
    }

    /// The positions a catch-up request after `after` is answered with.
    pub(crate) fn catch_up_after(&self, after: u64) -> Vec<u64> {
        (after + 1..=self.state().len).collect()
    }

    async fn next(&self) -> u64 {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.state();
                if state.cursor < state.len {
                    state.cursor += 1;
                    return state.cursor;
                }
            }
            changed.await;
        }
    }
}

pub(crate) struct ReplayableSource {
    descriptor: ComponentDescriptor,
    source_id: ComponentId,
    stream: StreamId,
    log: Arc<ReplayLog>,
    policy: Arc<InputPositionPolicy>,
    transport: u64,
    port: Option<Arc<QuerySourceProgress>>,
}

impl ReplayableSource {
    pub(crate) fn new(id: ComponentId, stream: StreamId, log: Arc<ReplayLog>) -> Self {
        let policy = Arc::new(
            InputPositionPolicy::new(SourceProgressKey::Source(id.clone()), Arc::new(Ordinal))
                .expect("fixture ordering rule"),
        );
        Self {
            descriptor: ComponentDescriptor::try_new(
                id.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("out").expect("fixture port"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("fixture descriptor"),
            source_id: id,
            stream,
            log,
            policy,
            transport: 0,
            port: None,
        }
    }

    /// Bind the source's own port view.
    pub(crate) fn with_port_view(mut self, view: Arc<QuerySourceProgress>) -> Self {
        self.port = Some(view);
        self
    }

    pub(crate) fn policy(&self) -> Arc<InputPositionPolicy> {
        self.policy.clone()
    }
}

/// The source change at `position`, as the fixture emits it.
pub(crate) fn change(source: &ComponentId, position: u64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source.as_str(), &position.to_string()),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: position,
            },
            properties: ElementPropertyMap::from(serde_json::json!({ "position": position })),
        },
    }
}

#[async_trait::async_trait]
impl crate::computation::v1::ComputationComponent for ReplayableSource {
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        crate::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::default().with_consumer_positions(self.policy.clone())
    }
    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        let view = match &self.port {
            Some(port) => Some(port.wait_ready().await?),
            None => None,
        };
        let mut state = self.log.state();
        state.starts += 1;
        if let Some(view) = view {
            if let Some(confirmed) = view
                .checkpoints
                .get(&SourceProgressKey::Source(self.source_id.clone()))
                .and_then(|checkpoint| checkpoint.source_position.as_deref())
            {
                state.cursor = position_value(confirmed)?;
            }
            self.transport = self.transport.max(
                view.transport_sequences
                    .get(&self.stream)
                    .copied()
                    .unwrap_or(0),
            );
            state.started_with.push(view);
        }
        if let Some(after) = state.resume_after.take() {
            state.cursor = after;
        }
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    crate::passive_component_lifecycle!(@hook stop, StopContext);
    crate::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait::async_trait]
impl EnvelopeSource for ReplayableSource {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.port.clone()
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        let at = self.log.next().await;
        self.transport += 1;
        let event = SourceEventWrapper::new(
            self.source_id.clone(),
            SourceEvent::Change(change(&self.source_id, at)),
            chrono::Utc::now(),
            at,
        )
        .with_source_position(position(at));
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_source_event(
                Arc::new(event),
                &self.source_id,
                self.stream.clone(),
                self.transport,
                None,
            )?,
        }))
    }
}
