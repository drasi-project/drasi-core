// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host subscriber of the per-output read extension. Each declared provider is a
//! real shared `SnapshotProvider`/`ReplayProvider` over one producer-owned
//! handle. Reads never use the component's data-operation slot, so they are
//! independent of pending `next`/`transform` work. A provider keeps no reference
//! to the component; a fence ends reads on stop, restart and release.

use crate::plugins::proxy::{plugin_operation_cause, RemoteComponent};
use drasi_contracts::sync::{MutexExt, RwLockExt};
mod recovery;
mod transfer;
use anyhow::Context as _;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_lib::graph::*;
use drasi_plugin_abi::{self as abi, output_reads as ext};
use drasi_plugin_sdk::wire::StateReadMode;
use drasi_plugin_sdk::{
    __host::metadata::FactoryMetadata,
    __host::transport::{
        checked_table, take_status, Failure, OperationCancellation, OperationFuture, ReceivedBytes,
    },
    output_reads::{Outcome, WireCursor, WireQueryHead},
};
use serde::Deserialize;
use std::result::Result;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, RwLock,
};
use tokio::sync::watch;
#[cfg(test)]
use {
    drasi_plugin_sdk::output_reads::{WireQueryView, WireReplay, WireSnapshot},
    std::collections::HashSet,
};

/// Ends reads that straddle a stop/restart (`advance`) or the proxy's release
/// (`retire`), whatever the plugin library does.
pub(crate) struct Fence {
    generation: AtomicU64,
    retired: AtomicBool,
    updating: AtomicBool,
    changed: watch::Sender<()>,
    recovery_ready: AtomicBool,
    recovery_changed: watch::Sender<()>,
    operations: Mutex<Vec<OperationCancellation>>,
}

impl Fence {
    pub(crate) fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            retired: AtomicBool::new(false),
            updating: AtomicBool::new(false),
            changed: watch::channel(()).0,
            recovery_ready: AtomicBool::new(false),
            recovery_changed: watch::channel(()).0,
            operations: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn advance(&self) {
        self.cancel_operations();
        self.recovery_ready.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.changed.send_modify(|_| ());
        self.recovery_changed.send_modify(|_| ());
    }

    pub(crate) fn retire(&self) {
        self.cancel_operations();
        self.retired.store(true, Ordering::Release);
        self.changed.send_modify(|_| ());
        self.recovery_changed.send_modify(|_| ());
    }

    pub(crate) fn enter(&self) -> Result<(u64, watch::Receiver<()>), OutputReadError> {
        let changed = self.changed.subscribe();
        if self.retired.load(Ordering::Acquire) {
            return Err(OutputReadError::Retired);
        }
        if self.updating.load(Ordering::Acquire) {
            return Err(OutputReadError::NotReady(
                "output update is not complete".into(),
            ));
        }
        Ok((self.generation.load(Ordering::Acquire), changed))
    }

    pub(crate) fn track(&self, operation: &OperationFuture) {
        let mut operations = self.operations.lock_recover();
        operations.retain(OperationCancellation::is_active);
        operations.push(operation.cancellation());
    }

    fn cancel_operations(&self) {
        let operations = std::mem::take(&mut *self.operations.lock_recover());
        for operation in operations {
            let _ = operation.cancel();
        }
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        !self.retired.load(Ordering::Acquire)
            && !self.updating.load(Ordering::Acquire)
            && self.generation.load(Ordering::Acquire) == generation
    }
}

/// One producer-owned provider handle, released exactly once when dropped.
struct ReadHandle(ext::OutputReadHandle);
// SAFETY: The ABI permits concurrent bounded requests and release on any thread.
unsafe impl Send for ReadHandle {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ReadHandle {}

impl ReadHandle {
    unsafe fn new(raw: ext::OutputReadHandle) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        if raw.state.is_null() || table.release.is_none() {
            return Err(Failure::protocol("incomplete output read handle"));
        }
        let handle = Self(raw);
        // Dropping an incomplete handle releases it.
        if table.request.is_none() {
            return Err(Failure::protocol("incomplete output read handle"));
        }
        Ok(handle)
    }

    fn begin(&self, code: u32, input: &[u8]) -> Result<OperationFuture, Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(table.request.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.0.state,
                code,
                abi::BorrowedBytes::new(input),
                &mut operation,
            ))?;
            OperationFuture::new(operation)
        }
    }

    fn transfer(&self, code: u32, input: &[u8]) -> Result<Self, Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        let begin = table
            .transfer
            .ok_or_else(|| Failure::protocol("output provider omitted bounded transfers"))?;
        let mut handle = ext::OutputReadHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(begin(
                self.0.state,
                code,
                abi::BorrowedBytes::new(input),
                &mut handle,
            ))?;
            Self::new(handle)
        }
    }
}

impl Drop for ReadHandle {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { table.release.expect("validated")(self.0.state) };
    }
}

pub(crate) fn failure_error(failure: Failure) -> OutputReadError {
    match failure.code {
        abi::status::CLOSED => OutputReadError::Retired,
        abi::status::PROTOCOL => {
            invalid(format!("output read protocol error: {}", failure.message))
        }
        ext::status::NOT_ACTIVE | abi::status::BUSY => OutputReadError::NotReady(failure.message),
        _ => OutputReadError::Failed(plugin_operation_cause(failure)),
    }
}

pub(crate) fn invalid(message: impl std::fmt::Display) -> OutputReadError {
    OutputReadError::invalid(message.to_string())
}

/// What every provider of one output shares: its identity, declared schema,
/// codec and retirement fence, plus the checks of everything a producer sends.
pub(crate) struct Context {
    pub(crate) endpoint: OutputEndpoint,
    pub(crate) capability: OutputCapability,
    pub(crate) schema: Arc<Schema>,
    pub(crate) codec: Arc<BinaryEnvelopeCodec>,
    pub(crate) fence: Arc<Fence>,
}

struct Reader {
    handle: ReadHandle,
    context: Context,
}

impl std::ops::Deref for Reader {
    type Target = Context;

    fn deref(&self) -> &Context {
        &self.context
    }
}

impl Reader {
    async fn read(&self, code: u32, input: &[u8]) -> Result<ReceivedBytes, OutputReadError> {
        let (generation, mut changed) = self.fence.enter()?;
        let operation = self.handle.begin(code, input).map_err(failure_error)?;
        self.fence.track(&operation);
        let bytes = tokio::select! {
            biased;
            _ = changed.changed() => return Err(OutputReadError::Retired),
            result = operation => result.map_err(failure_error)?,
        };
        if !self.fence.is_current(generation) {
            return Err(OutputReadError::Retired);
        }
        if bytes.len() > ext::MAX_READ_BYTES {
            return Err(invalid("output read reply exceeds its negotiated bound"));
        }
        Ok(bytes)
    }
}

struct PluginProjector(
    Reader,
    SchemaDescriptor,
    Option<drasi_contracts::OutputNamespace>,
);

#[async_trait::async_trait]
impl StateProjector for PluginProjector {
    fn cut_namespace(&self) -> Option<&drasi_contracts::OutputNamespace> {
        self.2.as_ref()
    }

    async fn project(&self, batch: ChangeEnvelope) -> Result<ChangeEnvelope, OutputReadError> {
        drasi_contracts::validate_state_batch(&batch, &self.1)?;
        let input = self.0.codec.encode(&batch).map_err(invalid)?;
        if input.len() > ext::MAX_READ_BYTES {
            return Err(invalid("state projection input exceeds page bound"));
        }
        let bytes = self.0.read(ext::operation::PROJECT_BATCH, &input).await?;
        let frame: drasi_plugin_sdk::output_reads::WireFrame<'_> = self.0.outcome(&bytes)?;
        let batch = self.0.envelope(&frame.envelope)?;
        drasi_contracts::validate_state_batch(&batch, self.0.schema.descriptor())?;
        Ok(batch)
    }
}

impl Context {
    pub(crate) fn outcome<'a, T: Deserialize<'a>>(
        &self,
        bytes: &'a [u8],
    ) -> Result<T, OutputReadError> {
        decode_bounded_messagepack::<Outcome<T>>(bytes, ext::MAX_READ_BYTES)
            .map_err(|error| invalid(format!("malformed output read reply: {error}")))?
            .into_result(&self.endpoint, self.capability)
    }

    fn check_cursor(&self, cursor: &OutputCursor) -> Result<(), OutputReadError> {
        if cursor.producer().component_id() == &self.endpoint.component {
            Ok(())
        } else {
            Err(invalid(format!(
                "output {} reported another component's position",
                self.endpoint
            )))
        }
    }

    #[cfg(test)]
    pub(crate) fn snapshot_from(&self, bytes: &[u8]) -> Result<OutputSnapshot, OutputReadError> {
        let wire: WireSnapshot<'_> = self.outcome(bytes)?;
        self.snapshot_wire(wire)
    }

    #[cfg(test)]
    fn snapshot_wire(&self, wire: WireSnapshot<'_>) -> Result<OutputSnapshot, OutputReadError> {
        if &wire.schema != self.schema.descriptor() {
            return Err(invalid(
                "snapshot schema differs from the declared output schema",
            ));
        }
        if wire.records.len() > ext::MAX_SNAPSHOT_RECORDS {
            return Err(invalid("snapshot exceeds its negotiated record bound"));
        }
        let cursor = wire.cursor.into_cursor()?;
        self.check_cursor(&cursor)?;
        let mut seen = HashSet::with_capacity(wire.records.len());
        let mut records = Vec::with_capacity(wire.records.len());
        for record in &wire.records {
            let value = self.record(record)?;
            if !seen.insert(value.identity().clone()) {
                return Err(invalid("snapshot contains a duplicate record identity"));
            }
            records.push((value.identity().clone(), value));
        }
        OutputSnapshot::try_new(
            cursor,
            wire.dataset,
            wire.schema,
            records.into_iter().collect(),
        )
    }

    fn record(
        &self,
        wire: &drasi_plugin_sdk::output_reads::WireRecord<'_>,
    ) -> Result<Record, OutputReadError> {
        if wire.image != 0 {
            return Err(invalid(
                "snapshot contains a record that is not a full image",
            ));
        }
        let identity = RecordId::try_new(&*wire.namespace, Bytes::copy_from_slice(&wire.identity))
            .map_err(invalid)?;
        Record::try_new(
            &self.schema,
            identity,
            RecordImage::Full,
            Bytes::copy_from_slice(&wire.payload),
        )
        .map_err(invalid)
    }

    fn envelope(&self, bytes: &[u8]) -> Result<ChangeEnvelope, OutputReadError> {
        let envelope = self.codec.decode(bytes).map_err(invalid)?;
        if envelope.changes().schema() != self.schema.descriptor() {
            return Err(invalid(
                "replayed envelope has another schema than the output",
            ));
        }
        Ok(envelope)
    }

    fn head_from(&self, bytes: &[u8]) -> Result<OutputCursor, OutputReadError> {
        let wire: WireCursor = self.outcome(bytes)?;
        let head = wire.into_cursor()?;
        self.check_cursor(&head)?;
        Ok(head)
    }

    #[cfg(test)]
    fn replay_from(
        &self,
        bytes: &[u8],
        after: &OutputCursor,
    ) -> Result<OutputReplay, OutputReadError> {
        let wire: WireReplay<'_> = self.replay_outcome(bytes, after)?;
        self.replay_wire(wire, after)
    }

    fn replay_outcome<'a, T: Deserialize<'a>>(
        &self,
        bytes: &'a [u8],
        after: &OutputCursor,
    ) -> Result<T, OutputReadError> {
        self.outcome(bytes).map_err(|error| match error {
            OutputReadError::Gap { requested, .. } if requested != after.sequence() => {
                invalid("replay reported a gap for another cursor")
            }
            OutputReadError::EpochChanged { requested, current }
                if &*requested != after.producer()
                    || current.validate().is_err()
                    || current.component_id() != &self.endpoint.component =>
            {
                invalid("replay reported an inconsistent epoch change")
            }
            error => error,
        })
    }

    #[cfg(test)]
    fn replay_wire(
        &self,
        wire: WireReplay<'_>,
        after: &OutputCursor,
    ) -> Result<OutputReplay, OutputReadError> {
        if wire.envelopes.len() > ext::MAX_REPLAY_ENVELOPES {
            return Err(invalid("replay exceeds its negotiated envelope bound"));
        }
        let reported_after = wire.after.into_cursor()?;
        let head = wire.head.into_cursor()?;
        self.check_cursor(&head)?;
        if &reported_after != after {
            return Err(invalid("replay answers a different cursor than requested"));
        }
        let mut envelopes = Vec::with_capacity(wire.envelopes.len());
        for frame in &wire.envelopes {
            envelopes.push(self.envelope(&frame.envelope)?);
        }
        OutputReplay::try_new(reported_after, head, envelopes)
    }
}

struct PluginSnapshotProvider(Reader);

#[async_trait]
impl SnapshotProvider for PluginSnapshotProvider {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        match self.0.transfer(ext::operation::SNAPSHOT, &[], None).await? {
            transfer::Read::Snapshot(snapshot) => Ok(snapshot),
            _ => Err(invalid("snapshot transfer returned another read kind")),
        }
    }
}

struct PluginReplayProvider(Reader);

#[async_trait]
impl ReplayProvider for PluginReplayProvider {
    async fn committed_head(&self) -> Result<OutputCursor, OutputReadError> {
        let bytes = self.0.read(ext::operation::COMMITTED_HEAD, &[]).await?;
        self.0.head_from(&bytes)
    }

    async fn replay_after(&self, after: &OutputCursor) -> Result<OutputReplay, OutputReadError> {
        let request = encode_bounded_messagepack(&WireCursor::new(after), ext::MAX_REQUEST_BYTES)
            .map_err(invalid)?;
        match self
            .0
            .transfer(ext::operation::REPLAY_AFTER, &request, Some(after))
            .await?
        {
            transfer::Read::Replay(replay) => Ok(replay),
            _ => Err(invalid("replay transfer returned another read kind")),
        }
    }
}

struct PluginQueryProvider {
    reader: Reader,
    description: RwLock<drasi_contracts::QueryDescription>,
    observations: bool,
    recovery_views: bool,
}

impl PluginQueryProvider {
    fn current_description(&self) -> Result<drasi_contracts::QueryDescription, OutputReadError> {
        self.description
            .read_checked("query description")
            .map(|description| description.clone())
            .map_err(invalid)
    }

    fn validate_cursor(&self, cursor: &OutputCursor) -> Result<(), OutputReadError> {
        self.reader.check_cursor(cursor)?;
        let description = self.current_description()?;
        if cursor.producer().stream() != &description.output_stream
            || cursor.producer().graph_id() != description.graph_id
            || cursor.producer().persistent() == description.volatile
        {
            return Err(invalid(
                "query output disagrees with its construction description",
            ));
        }
        Ok(())
    }

    fn validate_replay(
        &self,
        replay: &OutputReplay,
        generation: u64,
    ) -> Result<(), OutputReadError> {
        self.validate_cursor(replay.head())?;
        let producer = replay.head().producer();
        let description = self.current_description()?;
        for envelope in replay.envelopes() {
            let identity = QueryRecoveryIdentity::from_query_output(envelope).map_err(invalid)?;
            let progress = GraphProducerProgress::from_envelope(envelope)
                .map_err(invalid)?
                .ok_or_else(|| invalid("query replay has no producer progress"))?;
            if identity.configuration_hash() != description.configuration_hash
                || identity.graph_id() != producer.graph_id()
                || identity.construction_scope() != producer.construction_scope()
                || identity.query_id() != producer.component_id()
                || identity.incarnation()
                    != (!producer.persistent()).then_some(producer.incarnation())
                || QueryChangeCodec::query_generation(envelope).map_err(invalid)? != generation
                || QueryChangeCodec::query_sequence(envelope).map_err(invalid)?
                    != progress.sequence()
                || envelope.system().sequence() != progress.sequence()
            {
                return Err(invalid(
                    "query replay has inconsistent identity, configuration or generation",
                ));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn view_from(
        &self,
        bytes: &[u8],
    ) -> Result<(OutputCursor, drasi_contracts::QueryOutputView), OutputReadError> {
        let wire: WireQueryView<'_> = self.reader.outcome(bytes)?;
        let snapshot = self.reader.snapshot_wire(wire.snapshot)?;
        let after = wire.retained.after.clone().into_cursor()?;
        let replay = self.reader.replay_wire(wire.retained, &after)?;
        self.view(snapshot, replay, wire.generation, wire.config_hash)
    }

    fn view(
        &self,
        snapshot: OutputSnapshot,
        replay: OutputReplay,
        generation: u64,
        config_hash: u64,
    ) -> Result<(OutputCursor, drasi_contracts::QueryOutputView), OutputReadError> {
        self.validate_cursor(snapshot.cursor())?;
        let producer = snapshot.cursor().producer();
        let description = self.current_description()?;
        if config_hash != description.configuration_hash {
            return Err(invalid("query view has inconsistent configuration"));
        }
        if replay.head() != snapshot.cursor() {
            return Err(invalid(
                "query view snapshot and history have different heads",
            ));
        }
        self.validate_replay(&replay, generation)?;
        let view = drasi_contracts::QueryOutputView {
            snapshot: QueryResultSnapshot {
                projector: ResultNodeProjector::try_new(
                    snapshot.dataset(),
                    description.execution.result.label.as_deref(),
                )
                .map_err(invalid)?,
                as_of_sequence: snapshot.cursor().sequence(),
                generation,
                rows: snapshot.records().clone(),
            },
            retained: replay.into_envelopes(),
            config_hash,
            incarnation: (!producer.persistent()).then_some(producer.incarnation()),
        };
        Ok((snapshot.cursor().clone(), view))
    }
}

#[async_trait]
impl drasi_contracts::QueryViewProvider for PluginQueryProvider {
    fn description(&self) -> drasi_contracts::QueryDescription {
        // Each update replaces the whole description, so it stays valid.
        self.description.read_recover().clone()
    }

    fn supports_observations(&self) -> bool {
        self.observations
    }

    fn supports_recovery_views(&self) -> bool {
        self.recovery_views
    }

    fn recovery_reader(self: Arc<Self>) -> Option<Arc<dyn drasi_contracts::QueryRecoveryReader>> {
        self.recovery_views
            .then_some(self)
            .map(|reader| reader as Arc<dyn drasi_contracts::QueryRecoveryReader>)
    }

    async fn query_recovery_observation(
        &self,
    ) -> Result<drasi_contracts::QueryOutputObservation, OutputReadError> {
        self.require_recovery()?;
        self.read_observation(ext::operation::QUERY_RECOVERY_OBSERVATION)
            .await
    }

    async fn query_recovery_view(
        &self,
    ) -> Result<(OutputCursor, drasi_contracts::QueryOutputView), OutputReadError> {
        self.require_recovery()?;
        self.read_view(ext::operation::QUERY_RECOVERY_VIEW).await
    }

    async fn query_observation(
        &self,
    ) -> Result<drasi_contracts::QueryOutputObservation, OutputReadError> {
        if !self.observations {
            return Err(invalid("query observations were not negotiated"));
        }
        self.read_observation(ext::operation::QUERY_OBSERVATION)
            .await
    }

    async fn query_head(&self) -> Result<(OutputCursor, u64), OutputReadError> {
        let bytes = self.reader.read(ext::operation::QUERY_HEAD, &[]).await?;
        let wire: WireQueryHead = self.reader.outcome(&bytes)?;
        let cursor = wire.cursor.into_cursor()?;
        self.validate_cursor(&cursor)?;
        Ok((cursor, wire.generation))
    }

    async fn query_snapshot(&self) -> Result<(OutputSnapshot, u64), OutputReadError> {
        match self
            .reader
            .transfer(ext::operation::QUERY_SNAPSHOT, &[], None)
            .await?
        {
            transfer::Read::QuerySnapshot(snapshot, generation) => {
                self.validate_cursor(snapshot.cursor())?;
                Ok((snapshot, generation))
            }
            _ => Err(invalid(
                "query snapshot transfer returned another read kind",
            )),
        }
    }

    async fn query_view(
        &self,
    ) -> Result<(OutputCursor, drasi_contracts::QueryOutputView), OutputReadError> {
        self.read_view(ext::operation::QUERY_VIEW).await
    }

    async fn query_replay(
        &self,
        after: &OutputCursor,
    ) -> Result<(OutputReplay, u64), OutputReadError> {
        let request = encode_bounded_messagepack(&WireCursor::new(after), ext::MAX_REQUEST_BYTES)
            .map_err(invalid)?;
        match self
            .reader
            .transfer(ext::operation::QUERY_REPLAY, &request, Some(after))
            .await?
        {
            transfer::Read::QueryReplay(replay, generation) => {
                self.validate_replay(&replay, generation)?;
                Ok((replay, generation))
            }
            _ => Err(invalid("query replay transfer returned another read kind")),
        }
    }
}

/// A proxy's captured providers and their retirement fence.
pub(crate) struct PluginOutputReads {
    fence: Arc<Fence>,
    readers: OutputReaders,
    queries: std::collections::BTreeMap<PortId, Arc<PluginQueryProvider>>,
}

impl PluginOutputReads {
    /// Open exactly the providers factory metadata declares. A declared provider
    /// the constructed component does not serve fails construction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind(
        extension: Option<ext::PluginOutputReads>,
        follow: Option<abi::output_follow::PluginOutputFollow>,
        component: &Arc<RemoteComponent>,
        descriptor: &ComponentDescriptor,
        metadata: &FactoryMetadata,
        queries: &std::collections::BTreeMap<PortId, drasi_contracts::QueryDescription>,
        state_reads: &std::collections::BTreeMap<PortId, StateReadMode>,
        schemas: &[Arc<Schema>],
        codec: &Arc<BinaryEnvelopeCodec>,
    ) -> anyhow::Result<Option<Self>> {
        let capabilities = &metadata.capabilities;
        for (port, mode) in state_reads {
            anyhow::ensure!(
                capabilities.output_projections.contains_key(port)
                    && (*mode != StateReadMode::Materialized
                        || capabilities.output_snapshots.contains(port)),
                "instance selected an undeclared state reader on {port}"
            );
        }
        if !capabilities.declares_output_reads() && !capabilities.declares_output_follows() {
            return Ok(None);
        }
        let fence = Arc::new(Fence::new());
        let context = |port: &PortId, kind: OutputCapability| {
            let declared = descriptor
                .ports()
                .iter()
                .find(|declared| {
                    declared.id() == port && declared.direction() == PortDirection::Output
                })
                .with_context(|| format!("output reader names undeclared output {port}"))?;
            let schema = schemas
                .iter()
                .find(|schema| schema.descriptor() == declared.schema())
                .cloned()
                .with_context(|| format!("output {port} uses an unregistered schema"))?;
            Ok::<_, anyhow::Error>(Context {
                endpoint: OutputEndpoint::new(descriptor.id().clone(), port.clone()),
                capability: kind,
                schema,
                codec: codec.clone(),
                fence: fence.clone(),
            })
        };
        let open = |port: &PortId, capability: u32, kind: OutputCapability| {
            let extension = extension.context("output reads were not negotiated")?;
            let context = context(port, kind)?;
            let mut raw = ext::OutputReadHandle::null();
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe {
                take_status(extension.open.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(
                    component.state(),
                    abi::BorrowedBytes::new(port.as_str().as_bytes()),
                    capability,
                    &mut raw,
                ))
                .map_err(plugin_operation_cause)?;
            }
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            let handle = unsafe { ReadHandle::new(raw) }.map_err(plugin_operation_cause)?;
            Ok::<_, anyhow::Error>(Reader { handle, context })
        };
        let mut readers = OutputReaders::new();
        for port in &capabilities.output_snapshots {
            if capabilities.output_projections.contains_key(port)
                && state_reads.get(port) != Some(&StateReadMode::Materialized)
            {
                continue;
            }
            let reader = open(port, ext::capability::SNAPSHOT, OutputCapability::Snapshot)?;
            readers = readers.with_snapshot(port.clone(), Arc::new(PluginSnapshotProvider(reader)));
        }
        for (port, input) in &capabilities.output_projections {
            if let Some(StateReadMode::Projected { cut_namespace }) = state_reads.get(port) {
                if let Some(owner) = cut_namespace {
                    owner.validate()?;
                    anyhow::ensure!(
                        owner.component_id() == descriptor.id(),
                        "invalid projected output owner for {port}"
                    );
                }
                let schema = descriptor
                    .ports()
                    .iter()
                    .find(|p| p.id() == input && p.direction() == PortDirection::Input)
                    .context("missing state projection input")?
                    .schema()
                    .clone();
                let reader = open(
                    port,
                    ext::capability::PROJECTION,
                    OutputCapability::Snapshot,
                )?;
                readers = readers.with_projection(
                    port.clone(),
                    input.clone(),
                    Arc::new(PluginProjector(reader, schema, cut_namespace.clone())),
                );
            }
        }
        for port in &capabilities.output_replays {
            let reader = open(port, ext::capability::REPLAY, OutputCapability::Replay)?;
            readers = readers.with_replay(port.clone(), Arc::new(PluginReplayProvider(reader)));
        }
        for port in &capabilities.output_follows {
            let extension = follow.context("output follow was not negotiated")?;
            let provider = super::follow::PluginFollowProvider::open(
                extension,
                component,
                port,
                context(port, OutputCapability::SnapshotFollow)?,
            )?;
            readers = readers.with_snapshot_follow(port.clone(), Arc::new(provider));
        }
        let mut query_providers = std::collections::BTreeMap::new();
        for port in &capabilities.output_queries {
            let description = queries
                .get(port)
                .context("query output omitted its construction description")?
                .clone();
            let reader = open(port, ext::capability::QUERY, OutputCapability::Snapshot)?;
            let provider = Arc::new(PluginQueryProvider {
                reader,
                description: RwLock::new(description),
                observations: capabilities.query_observations,
                recovery_views: capabilities.query_recovery_views,
            });
            readers = readers.with_query(port.clone(), provider.clone());
            query_providers.insert(port.clone(), provider);
        }
        readers.validate(descriptor)?;
        Ok(Some(Self {
            fence,
            readers,
            queries: query_providers,
        }))
    }

    pub(crate) fn refresh_queries(
        &self,
        descriptions: &std::collections::BTreeMap<PortId, drasi_contracts::QueryDescription>,
        data: ComponentUpdateData,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.queries.keys().eq(descriptions.keys()),
            "update changed its declared query readers"
        );
        let mut descriptions = self
            .queries
            .values()
            .zip(descriptions.values())
            .map(|(provider, proposed)| {
                let current = provider.description.write_checked("query description")?;
                anyhow::ensure!(
                    current.graph_id == proposed.graph_id
                        && current.output_stream == proposed.output_stream
                        && current.volatile == proposed.volatile
                        && (data != ComponentUpdateData::Preserve
                            || current.configuration_hash == proposed.configuration_hash),
                    "update changed the identity or preservation contract of its query output"
                );
                Ok((current, proposed))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        for (current, proposed) in &mut descriptions {
            **current = (*proposed).clone();
        }
        Ok(())
    }

    pub(crate) fn readers(&self) -> OutputReaders {
        self.readers.clone()
    }

    pub(crate) fn begin_update(&self) {
        self.fence.updating.store(true, Ordering::Release);
        self.fence.advance();
    }

    pub(crate) fn finish_update(&self) {
        self.fence.generation.fetch_add(1, Ordering::AcqRel);
        self.fence.updating.store(false, Ordering::Release);
        self.fence.changed.send_modify(|_| ());
        self.published();
    }

    /// Stop/restart: reads begun before this call can no longer succeed.
    pub(crate) fn advance(&self) {
        self.fence.advance();
    }

    pub(crate) fn recovery_ready(&self) {
        self.fence.recovery_ready.store(true, Ordering::Release);
        self.published();
    }

    pub(crate) fn published(&self) {
        self.fence.recovery_changed.send_modify(|_| ());
    }

    /// Proxy release: every current and future read reports `Retired`.
    pub(crate) fn retire(&self) {
        self.fence.retire();
    }
}

#[cfg(test)]
mod tests;
