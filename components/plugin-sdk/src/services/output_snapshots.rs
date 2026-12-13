// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-provided read capability over graph output snapshots.
//!
//! A component names one real output endpoint (component and port) of a source,
//! continuous model or query. The host answers with the output's logical position
//! (producer epoch and sequence), dataset and declared schema, then streams the
//! full-image records one bounded call at a time. Typed read outcomes (absent
//! capability, unknown output, not ready, retired) arrive as
//! [`OutputReadError`](drasi_contracts::OutputReadError), never as an empty snapshot.

use crate::{
    abi::{self, output_snapshots::*},
    output_reads::{Outcome, WireCursor, WireRecord},
    transport::{checked_table, take_status, Failure, OperationFuture, ReceivedBytes},
    wire,
};
use bytes::Bytes;
use drasi_contracts::{
    ComponentId, OutputCapability, OutputCursor, OutputEndpoint, PortId, Record, RecordId,
    RecordImage, Schema, SchemaDescriptor,
};
use serde::{Deserialize, Serialize};
use std::{pin::Pin, sync::Arc};

/// The bounded open request: the endpoint whose snapshot is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotOpen {
    /// The output's component.
    pub component: ComponentId,
    /// The output port.
    pub port: PortId,
}

impl SnapshotOpen {
    /// Creates the request for `endpoint`.
    pub fn new(endpoint: &OutputEndpoint) -> Self {
        Self {
            component: endpoint.component.clone(),
            port: endpoint.port.clone(),
        }
    }

    /// Returns the requested endpoint.
    pub fn endpoint(&self) -> OutputEndpoint {
        OutputEndpoint::new(self.component.clone(), self.port.clone())
    }
}

/// PREPARE reply: the captured snapshot's endpoint, logical position, dataset
/// and declared schema. Records follow through NEXT.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSnapshotHeader {
    /// The output's component.
    pub component: ComponentId,
    /// The output port.
    pub port: PortId,
    /// The output's logical position at capture.
    pub cursor: WireCursor,
    /// The output's dataset name.
    pub dataset: String,
    /// The output's declared schema.
    pub schema: SchemaDescriptor,
}

/// A captured output snapshot whose records stream in.
pub struct HostOutputSnapshot {
    /// The output read.
    pub endpoint: OutputEndpoint,
    /// The output's producer epoch and logical sequence at capture.
    pub cursor: OutputCursor,
    /// The output's dataset name.
    pub dataset: String,
    /// The snapshot's full-image records, validated against the caller's schema.
    pub records: Pin<Box<dyn futures::Stream<Item = anyhow::Result<Record>> + Send + 'static>>,
}

checked_table! {
    struct CheckedSnapshots(OutputSnapshots) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        open: unsafe extern "C" fn(*mut std::ffi::c_void, abi::BorrowedBytes, *mut abi::output_snapshots::OutputSnapshotHandle) -> abi::Status,
    }
}

struct RetainedSnapshots(CheckedSnapshots);
// SAFETY: Only producer callbacks dereference context; the capability permits
// concurrent bounded readers and thread-safe retain/release.
unsafe impl Send for RetainedSnapshots {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedSnapshots {}
impl Drop for RetainedSnapshots {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// The Host's output snapshot read service: reads other components' outputs.
///
/// Clones share one bound capability.
#[derive(Clone)]
pub struct HostOutputSnapshots(Arc<RetainedSnapshots>);

impl HostOutputSnapshots {
    /// Binds the Host's snapshot table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The host table must obey the version-1 snapshot contract and remain
    /// callable until the retained capability is released.
    pub unsafe fn from_borrowed(raw: *const OutputSnapshots) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedSnapshots::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete output-snapshot capability"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(Arc::new(RetainedSnapshots(raw))))
    }

    /// Captures `endpoint`'s snapshot. `schema` is the schema the caller
    /// decodes: the output's declared schema must be identical, and every
    /// record is validated against it.
    ///
    /// # Errors
    ///
    /// Returns a typed
    /// [`OutputReadError`](drasi_contracts::OutputReadError) (absent
    /// capability, unknown output, not ready, retired), or an error when the
    /// answer does not match the endpoint or schema.
    pub async fn snapshot(
        &self,
        endpoint: &OutputEndpoint,
        schema: &Arc<Schema>,
    ) -> anyhow::Result<HostOutputSnapshot> {
        let reader = self.open(endpoint)?;
        let bytes = reader.request(operation::PREPARE).await?;
        let outcome: Outcome<OutputSnapshotHeader> = wire::decode(&bytes)?;
        let header = outcome.into_result(endpoint, OutputCapability::Snapshot)?;
        anyhow::ensure!(
            header.component == endpoint.component && header.port == endpoint.port,
            "output snapshot answered for another endpoint"
        );
        anyhow::ensure!(
            &header.schema == schema.descriptor(),
            "output snapshot does not use the expected schema"
        );
        let cursor = header.cursor.into_cursor()?;
        anyhow::ensure!(
            cursor.producer().component_id() == &endpoint.component,
            "output snapshot position belongs to another component"
        );
        let schema = schema.clone();
        Ok(HostOutputSnapshot {
            endpoint: endpoint.clone(),
            cursor,
            dataset: header.dataset,
            records: Box::pin(futures::stream::try_unfold(reader, move |reader| {
                let schema = schema.clone();
                async move {
                    let bytes = reader.request(operation::NEXT).await?;
                    let next: Option<WireRecord<'_>> = wire::decode(&bytes)?;
                    let Some(wire_record) = next else {
                        return Ok(None);
                    };
                    anyhow::ensure!(
                        wire_record.image == 0,
                        "snapshot record is not a full image"
                    );
                    let identity = RecordId::try_new(
                        &*wire_record.namespace,
                        Bytes::copy_from_slice(&wire_record.identity),
                    )?;
                    let record = Record::try_new(
                        &schema,
                        identity,
                        RecordImage::Full,
                        Bytes::copy_from_slice(&wire_record.payload),
                    )?;
                    Ok(Some((record, reader)))
                }
            })),
        })
    }

    fn open(&self, endpoint: &OutputEndpoint) -> anyhow::Result<Reader> {
        let request = wire::encode(&SnapshotOpen::new(endpoint))?;
        anyhow::ensure!(
            request.len() <= MAX_OPEN_BYTES,
            "output snapshot request is too large"
        );
        let raw = &self.0 .0;
        let mut reader = OutputSnapshotHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status((raw.open)(
                raw.context,
                abi::BorrowedBytes::new(&request),
                &mut reader,
            ))?;
        }
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        Ok(unsafe { Reader::new(reader)? })
    }
}

checked_table! {
    struct CheckedReader(abi::output_snapshots::OutputSnapshotVtable) {
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        request: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            u32,
            *mut abi::OperationHandle,
        ) -> abi::Status,
    }
}

/// A reader handle with its checked vtable copied out of the static table.
struct Reader {
    state: *mut std::ffi::c_void,
    table: CheckedReader,
}
// SAFETY: Reader operations are serialized by the owning stream, and host callbacks
// enforce independent operation/lifetime guards.
unsafe impl Send for Reader {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Reader {}
impl Reader {
    unsafe fn new(raw: OutputSnapshotHandle) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        let table = CheckedReader::check(*table)
            .filter(|_| !raw.state.is_null())
            .ok_or_else(|| Failure::protocol("incomplete output-snapshot reader"))?;
        Ok(Self {
            state: raw.state,
            table,
        })
    }

    async fn request(&self, code: u32) -> Result<ReceivedBytes, Failure> {
        self.begin(code)?.await
    }

    fn begin(&self, code: u32) -> Result<OperationFuture, Failure> {
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status((self.table.request)(self.state, code, &mut operation))?;
            OperationFuture::new(operation)
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when the handle was adopted; the
        // handle's state is released exactly once, here.
        unsafe { (self.table.release)(self.state) };
    }
}
