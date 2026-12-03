// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use drasi_contracts::{
    decode_bounded_messagepack, encode_bounded_messagepack, ComponentId, SourceProgressKey,
    SourceProgressProvider, SourceProgressSnapshot, SourceProgressUpdates, SourceProgressView,
    StreamId,
};
use drasi_core_types::interface::{SourceCheckpoint, StorageDurability};
use serde::{Deserialize, Serialize};

use crate::{
    abi::{self, recovery::*},
    transport::{checked_table, take_reply, take_status, Failure, OperationFuture},
};

/// The recovery facts of a constructed source, reported to the Host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceRecovery {
    /// The durability of the source's replay retention, if it retains any.
    pub retention: Option<StorageDurability>,
}

/// The owner of a source progress table, as the Host describes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressIdentity {
    /// The graph's identifier.
    pub graph_id: String,
    /// The source's identifier.
    pub component_id: ComponentId,
}

impl ProgressIdentity {
    /// Checks the identity.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid graph identifier.
    pub fn validate(&self) -> anyhow::Result<()> {
        drasi_contracts::validate_identifier("graph", &self.graph_id)?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Key {
    Source(ComponentId),
    Stream(StreamId),
    Path {
        producer: ComponentId,
        streams: Vec<StreamId>,
    },
}

impl From<&SourceProgressKey> for Key {
    fn from(key: &SourceProgressKey) -> Self {
        match key {
            SourceProgressKey::Source(source) => Self::Source(source.clone()),
            SourceProgressKey::Stream(stream) => Self::Stream(stream.clone()),
            SourceProgressKey::Path { producer, streams } => Self::Path {
                producer: producer.clone(),
                streams: streams.clone(),
            },
        }
    }
}

impl Key {
    pub(crate) fn into_key(self) -> anyhow::Result<SourceProgressKey> {
        Ok(match self {
            Self::Source(source) => SourceProgressKey::Source(source),
            Self::Stream(stream) => SourceProgressKey::Stream(stream),
            Self::Path { producer, streams } => {
                anyhow::ensure!(
                    streams.len() > 1,
                    "a path key names the streams of a relayed path"
                );
                SourceProgressKey::Path { producer, streams }
            }
        })
    }
}

/// Returns the bytes a key's names take in a progress frame.
fn key_bytes(key: &SourceProgressKey) -> usize {
    match key {
        SourceProgressKey::Source(source) => source.as_str().len(),
        SourceProgressKey::Stream(stream) => stream.as_str().len(),
        SourceProgressKey::Path { producer, streams } => streams
            .iter()
            .fold(producer.as_str().len(), |bytes, stream| {
                bytes.saturating_add(stream.as_str().len())
            }),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    key: Key,
    sequence: u64,
    position: Option<serde_bytes::ByteBuf>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    ready: bool,
    admitting: bool,
    recovered: bool,
    bootstrap_complete: bool,
    persistent: bool,
    reset_generation: u64,
    #[serde(default)]
    reread_generation: u64,
    #[serde(default)]
    history_unheld: bool,
    checkpoints: Vec<Checkpoint>,
    transport_sequences: Vec<(StreamId, u64)>,
    failure: Option<String>,
}

/// Encodes a progress frame as bounded MessagePack.
///
/// # Errors
///
/// Returns an error when the value cannot be encoded or is too large.
pub fn encode<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    Ok(encode_bounded_messagepack(value, MAX_PROGRESS_BYTES)?)
}

/// Decodes a progress frame written by [`encode`].
///
/// # Errors
///
/// Returns an error for malformed or oversized bytes.
pub fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> anyhow::Result<T> {
    Ok(decode_bounded_messagepack(bytes, MAX_PROGRESS_BYTES)?)
}

/// Encodes a source progress snapshot.
///
/// # Errors
///
/// Returns an error when the snapshot has too many entries or is too large.
pub fn encode_snapshot(snapshot: &SourceProgressSnapshot) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        snapshot.checkpoints.len() + snapshot.transport_sequences.len() <= MAX_PROGRESS_ENTRIES,
        "source progress entry limit exceeded"
    );
    // Bound copies before allocating the wire frame. The encoder separately
    // enforces the exact serialized-byte limit, including field overhead.
    let mut bytes = snapshot.failure.as_ref().map_or(0, |failure| failure.len());
    for (key, checkpoint) in &snapshot.checkpoints {
        bytes = bytes
            .checked_add(key_bytes(key))
            .and_then(|bytes| {
                bytes.checked_add(checkpoint.source_position.as_ref().map_or(0, |p| p.len()))
            })
            .ok_or_else(|| anyhow::anyhow!("source progress byte count overflow"))?;
        anyhow::ensure!(
            bytes <= MAX_PROGRESS_BYTES,
            "source progress byte limit exceeded"
        );
    }
    for stream in snapshot.transport_sequences.keys() {
        bytes = bytes
            .checked_add(stream.as_str().len())
            .ok_or_else(|| anyhow::anyhow!("source progress byte count overflow"))?;
    }
    anyhow::ensure!(
        bytes <= MAX_PROGRESS_BYTES,
        "source progress byte limit exceeded"
    );
    encode(&Snapshot {
        ready: snapshot.ready,
        admitting: snapshot.admitting,
        recovered: snapshot.recovered,
        bootstrap_complete: snapshot.bootstrap_complete,
        persistent: snapshot.persistent,
        reset_generation: snapshot.reset_generation,
        reread_generation: snapshot.reread_generation,
        history_unheld: snapshot.history_unheld,
        checkpoints: snapshot
            .checkpoints
            .iter()
            .map(|(key, checkpoint)| Checkpoint {
                key: Key::from(key),
                sequence: checkpoint.sequence,
                position: checkpoint
                    .source_position
                    .as_ref()
                    .map(|position| serde_bytes::ByteBuf::from(position.to_vec())),
            })
            .collect(),
        transport_sequences: snapshot
            .transport_sequences
            .iter()
            .map(|(stream, sequence)| (stream.clone(), *sequence))
            .collect(),
        failure: snapshot.failure.as_ref().map(|failure| failure.to_string()),
    })
}

/// Decodes a source progress snapshot written by [`encode_snapshot`].
///
/// # Errors
///
/// Returns an error for malformed or oversized bytes, too many entries or an
/// invalid key.
pub fn decode_snapshot(bytes: &[u8]) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
    let snapshot: Snapshot = decode(bytes)?;
    anyhow::ensure!(
        snapshot.checkpoints.len() + snapshot.transport_sequences.len() <= MAX_PROGRESS_ENTRIES,
        "source progress entry limit exceeded"
    );
    let mut checkpoints = BTreeMap::new();
    for checkpoint in snapshot.checkpoints {
        let key = checkpoint.key.into_key()?;
        anyhow::ensure!(
            checkpoints
                .insert(
                    key,
                    SourceCheckpoint::new(
                        checkpoint.sequence,
                        checkpoint
                            .position
                            .map(|position| position.into_vec().into()),
                    ),
                )
                .is_none(),
            "duplicate source progress checkpoint"
        );
    }
    let mut transport_sequences = BTreeMap::new();
    for (stream, sequence) in snapshot.transport_sequences {
        anyhow::ensure!(
            transport_sequences.insert(stream, sequence).is_none(),
            "duplicate source progress transport sequence"
        );
    }
    Ok(Arc::new(SourceProgressSnapshot {
        ready: snapshot.ready,
        admitting: snapshot.admitting,
        recovered: snapshot.recovered,
        bootstrap_complete: snapshot.bootstrap_complete,
        persistent: snapshot.persistent,
        reset_generation: snapshot.reset_generation,
        reread_generation: snapshot.reread_generation,
        history_unheld: snapshot.history_unheld,
        checkpoints,
        transport_sequences,
        failure: snapshot.failure.map(Into::into),
    }))
}

checked_table! {
    struct CheckedProgress(SourceProgress) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        describe: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Reply,
        snapshot: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Reply,
        subscribe: unsafe extern "C" fn(*mut std::ffi::c_void, *mut abi::recovery::ProgressSubscription) -> abi::Status,
    }
}

struct Provider {
    raw: CheckedProgress,
    identity: ProgressIdentity,
}
// SAFETY: Only producer callbacks dereference opaque host state; the contract permits
// independent reads/subscriptions and cross-thread release.
unsafe impl Send for Provider {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Provider {}
impl Drop for Provider {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.raw.release)(self.raw.context) };
    }
}

/// The Host's source progress service: the saved positions a source resumes
/// from and the progress it records.
///
/// Clones share one bound capability.
#[derive(Clone)]
pub struct HostSourceProgress(Arc<Provider>);

impl HostSourceProgress {
    /// Binds the Host's source progress table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The producer must obey recovery-v1 and remain callable until release.
    pub unsafe fn from_borrowed(raw: *const SourceProgress) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedProgress::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| anyhow::anyhow!("incomplete source progress capability"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let description = unsafe { take_reply((raw.describe)(raw.context))? };
        let identity: ProgressIdentity = decode(&description)?;
        identity.validate()?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(Arc::new(Provider { raw, identity })))
    }

    /// Returns a reader of the source's progress.
    pub fn reader(&self) -> SourceProgressView {
        SourceProgressView::new(self.0.clone())
    }
}

impl SourceProgressProvider for Provider {
    fn graph_id(&self) -> &str {
        &self.identity.graph_id
    }
    fn component_id(&self) -> &ComponentId {
        &self.identity.component_id
    }
    fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe { take_reply((self.raw.snapshot)(self.raw.context))? };
        decode_snapshot(&bytes)
    }
    fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        let mut raw = ProgressSubscription::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status((self.raw.subscribe)(self.raw.context, &mut raw))?;
        }
        raw.header.validate::<ProgressSubscription>()?;
        anyhow::ensure!(
            !raw.context.is_null() && raw.release.is_some(),
            "invalid progress subscription ownership"
        );
        match CheckedSubscription::check(raw) {
            Some(raw) => Ok(Box::new(Subscription(raw))),
            None => {
                if let Some(release) = raw.release {
                    // SAFETY: the subscription was handed to this side with its
                    // release callback; it is released exactly once, here.
                    unsafe { release(raw.context) };
                }
                anyhow::bail!("incomplete progress subscription")
            }
        }
    }
}

checked_table! {
    struct CheckedSubscription(ProgressSubscription) {
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        snapshot: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Reply,
        wait: unsafe extern "C" fn(*mut std::ffi::c_void, *mut abi::OperationHandle) -> abi::Status,
    }
}

struct Subscription(CheckedSubscription);
// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for Subscription {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Subscription {}
impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

#[async_trait]
impl SourceProgressUpdates for Subscription {
    fn snapshot(&mut self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe { take_reply((self.0.snapshot)(self.0.context))? };
        decode_snapshot(&bytes)
    }

    async fn changed(&mut self) -> anyhow::Result<()> {
        let operation = {
            let mut operation = abi::OperationHandle::null();
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                take_status((self.0.wait)(self.0.context, &mut operation))?;
                OperationFuture::new(operation)?
            }
        };
        let bytes = operation.await?;
        if !bytes.is_empty() {
            return Err(Failure::protocol("progress wait returned unexpected data").into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> SourceProgressSnapshot {
        SourceProgressSnapshot {
            ready: true,
            admitting: true,
            recovered: true,
            bootstrap_complete: true,
            persistent: true,
            reset_generation: u64::MAX,
            reread_generation: 3,
            history_unheld: true,
            checkpoints: BTreeMap::from([
                (
                    SourceProgressKey::Source(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d",
                        )
                        .expect("fixture UUID"),
                    ),
                    SourceCheckpoint::new(0, Some(vec![0, 255, 128].into())),
                ),
                (
                    SourceProgressKey::Stream(StreamId::try_new("source").unwrap()),
                    SourceCheckpoint::new(u64::MAX, None),
                ),
            ]),
            transport_sequences: BTreeMap::from([(
                StreamId::try_new("source/out").unwrap(),
                u64::MAX,
            )]),
            failure: Some("fenced".into()),
        }
    }

    #[test]
    fn progress_wire_preserves_flags_keys_positions_and_unsigned_sequences() -> anyhow::Result<()> {
        let original = state();
        let bytes = encode_snapshot(&original)?;
        let decoded = decode_snapshot(&bytes)?;
        assert!(decoded.ready && decoded.admitting && decoded.recovered);
        assert!(decoded.bootstrap_complete && decoded.persistent);
        assert_eq!(decoded.reset_generation, u64::MAX);
        assert_eq!(decoded.reread_generation, 3);
        assert!(decoded.history_unheld);
        assert_eq!(decoded.failure.as_deref(), Some("fenced"));
        assert_eq!(decoded.checkpoints, original.checkpoints);
        assert_eq!(decoded.transport_sequences, original.transport_sequences);
        assert_eq!(encode_snapshot(&decoded)?, bytes);
        Ok(())
    }

    #[test]
    fn progress_wire_rejects_duplicate_and_invalid_state() -> anyhow::Result<()> {
        let bytes = encode_snapshot(&state())?;
        let mut snapshot: Snapshot = decode(&bytes)?;
        snapshot.checkpoints.push(Checkpoint {
            key: Key::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
            ),
            sequence: 1,
            position: None,
        });
        assert!(decode_snapshot(&encode(&snapshot)?).is_err());
        snapshot.checkpoints.pop();
        snapshot
            .transport_sequences
            .push(snapshot.transport_sequences[0].clone());
        assert!(decode_snapshot(&encode(&snapshot)?).is_err());
        assert!(decode_snapshot(&[0xc1]).is_err());
        let mut trailing = bytes;
        trailing.push(0);
        assert!(decode_snapshot(&trailing).is_err());
        let mut identity = ProgressIdentity {
            graph_id: "graph".into(),
            component_id: ComponentId::try_new("bf812052-a31d-4c76-83a4-4d6f7133bbee")?,
        };
        identity.validate()?;
        identity.graph_id.clear();
        assert!(identity.validate().is_err());
        // Identifier newtypes validate on deserialization, including stream keys.
        assert!(decode::<StreamId>(&encode(&"invalid stream")?).is_err());
        assert!(decode::<ComponentId>(&encode(&"")?).is_err());
        Ok(())
    }

    #[test]
    fn progress_wire_enforces_entry_and_byte_limits_in_both_directions() -> anyhow::Result<()> {
        let mut snapshot = SourceProgressSnapshot {
            transport_sequences: (0..MAX_PROGRESS_ENTRIES)
                .map(|index| {
                    (
                        StreamId::try_new(format!("s{index}")).unwrap(),
                        index as u64,
                    )
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            decode_snapshot(&encode_snapshot(&snapshot)?)?
                .transport_sequences
                .len(),
            MAX_PROGRESS_ENTRIES
        );
        snapshot
            .transport_sequences
            .insert(StreamId::try_new("extra")?, 0);
        assert!(encode_snapshot(&snapshot).is_err());
        let wire = Snapshot {
            ready: false,
            admitting: false,
            recovered: false,
            bootstrap_complete: false,
            persistent: false,
            reset_generation: 0,
            reread_generation: 0,
            history_unheld: false,
            checkpoints: vec![],
            transport_sequences: snapshot.transport_sequences.into_iter().collect(),
            failure: None,
        };
        assert!(decode_snapshot(&encode(&wire)?).is_err());
        snapshot = state();
        snapshot.failure = Some("x".repeat(MAX_PROGRESS_BYTES).into());
        assert!(encode_snapshot(&snapshot).is_err());
        snapshot.failure = None;
        snapshot.checkpoints.insert(
            SourceProgressKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000037f")
                    .expect("fixture UUID"),
            ),
            SourceCheckpoint::new(0, Some(vec![0; MAX_PROGRESS_BYTES].into())),
        );
        assert!(encode_snapshot(&snapshot).is_err());
        assert!(decode_snapshot(&vec![0; MAX_PROGRESS_BYTES + 1]).is_err());
        Ok(())
    }

    struct Producer {
        releases: std::sync::atomic::AtomicUsize,
        subscription_releases: std::sync::atomic::AtomicUsize,
        mode: u8,
    }

    unsafe extern "C" fn retain(context: *mut std::ffi::c_void) {
        unsafe { Arc::increment_strong_count(context.cast::<Producer>()) };
    }
    unsafe extern "C" fn release(context: *mut std::ffi::c_void) {
        let owner = unsafe { Arc::from_raw(context.cast::<Producer>()) };
        owner
            .releases
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    unsafe extern "C" fn release_subscription(context: *mut std::ffi::c_void) {
        assert!(!context.is_null());
        let owner = unsafe { Arc::from_raw(context.cast::<Producer>()) };
        owner
            .subscription_releases
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    unsafe extern "C" fn describe(_: *mut std::ffi::c_void) -> abi::Reply {
        crate::transport::reply_boundary(|| {
            encode(&ProgressIdentity {
                graph_id: "graph".into(),
                component_id: ComponentId::try_new("bf812052-a31d-4c76-83a4-4d6f7133bbee").unwrap(),
            })
            .map_err(Failure::from)
        })
    }
    unsafe extern "C" fn snapshot(_: *mut std::ffi::c_void) -> abi::Reply {
        crate::transport::reply_boundary(|| encode_snapshot(&state()).map_err(Failure::from))
    }
    unsafe extern "C" fn wait(
        _: *mut std::ffi::c_void,
        out: *mut abi::OperationHandle,
    ) -> abi::Status {
        crate::transport::status_boundary(|| unsafe {
            crate::transport::write_out(
                out,
                crate::transport::export_operation(async { Ok(vec![1]) }, None),
            )
        })
    }
    unsafe extern "C" fn subscribe(
        context: *mut std::ffi::c_void,
        out: *mut ProgressSubscription,
    ) -> abi::Status {
        crate::transport::status_boundary(|| {
            let owner = unsafe { &*context.cast::<Producer>() };
            let raw = ProgressSubscription {
                header: abi::Header::new::<ProgressSubscription>(),
                context: if owner.mode == 0 {
                    std::ptr::null_mut()
                } else {
                    context
                },
                release: Some(release_subscription),
                snapshot: Some(snapshot),
                wait: (owner.mode != 1).then_some(wait),
            };
            if !raw.context.is_null() {
                unsafe { retain(context) };
            }
            unsafe { crate::transport::write_out(out, raw) }
        })
    }

    #[tokio::test(flavor = "current_thread")]
    async fn progress_tables_validate_ownership_and_release_malformed_subscriptions_once(
    ) -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for mode in 0..3 {
            let owner = Arc::new(Producer {
                releases: AtomicUsize::new(0),
                subscription_releases: AtomicUsize::new(0),
                mode,
            });
            let table = SourceProgress {
                header: abi::Header::new::<SourceProgress>(),
                context: Arc::as_ptr(&owner) as *mut _,
                retain: Some(retain),
                release: Some(release),
                describe: Some(describe),
                snapshot: Some(snapshot),
                subscribe: Some(subscribe),
            };
            let mut invalid = table;
            invalid.retain = None;
            assert!(unsafe { HostSourceProgress::from_borrowed(&invalid) }.is_err());
            assert_eq!(Arc::strong_count(&owner), 1);
            let progress = unsafe { HostSourceProgress::from_borrowed(&table)? };
            assert_eq!(Arc::strong_count(&owner), 2);
            assert!(progress.reader().snapshot()?.ready);
            let subscription = progress.reader().subscribe();
            if mode == 2 {
                let mut subscription = subscription?;
                assert!(subscription
                    .changed()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("unexpected data"));
                drop(subscription);
            } else {
                assert!(subscription.is_err());
            }
            assert_eq!(
                owner.subscription_releases.load(Ordering::Relaxed),
                usize::from(mode != 0)
            );
            assert_eq!(Arc::strong_count(&owner), 2);
            drop(progress);
            assert_eq!(owner.releases.load(Ordering::Relaxed), 1);
            assert_eq!(Arc::strong_count(&owner), 1);
        }
        Ok(())
    }
}
