// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use drasi_contracts::{
    AdmissionReceipt, AdmissionRejection, BinaryEnvelopeCodec, ChangeEnvelope, ComponentId,
    GraphProducerIdentity, PipeError, ProducerSession, ProducerStatus,
};
use serde::{Deserialize, Serialize};

use crate::{
    abi::{self, services::SourceAdmission},
    transport::{checked_table, take_reply, take_status, Failure, OperationFuture},
    wire,
};

/// Why an admission request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdmissionErrorKind {
    /// Client admission is not enabled.
    NotEnabled,
    /// The Host is busy; retry later.
    Busy,
    /// The admission capability is closed.
    Closed,
    /// The admission journal is full.
    CapacityExhausted,
    /// The producer session is unknown, retired or foreign.
    SessionExpired,
    /// The producer sequence is not the expected next number.
    Sequence,
    /// The sequence is outside the retained receipt window.
    ReceiptExpired,
    /// The sequence was already admitted with a different payload.
    PayloadConflict,
    /// The producer still has unhandled subscriber obligations.
    PendingObligations,
    /// An admission identifier exceeds 256 bytes.
    IdentifierTooLong,
    /// Whether the input was admitted is unknown; check its receipt.
    AcceptanceUnknown,
    /// Whether a session change took effect is unknown.
    MetadataUnknown,
    /// The request was invalid.
    Invalid,
}

/// A failed admission request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionError {
    /// Why it failed.
    pub kind: AdmissionErrorKind,
    /// A description of the failure.
    pub message: String,
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}: {}", self.kind, self.message)
    }
}
impl std::error::Error for AdmissionError {}

impl From<PipeError> for AdmissionError {
    fn from(error: PipeError) -> Self {
        use AdmissionErrorKind as Kind;
        let kind = match &error {
            PipeError::Closed => Kind::Closed,
            PipeError::CapacityExhausted => Kind::CapacityExhausted,
            PipeError::AcceptanceUnknown { .. } => Kind::AcceptanceUnknown,
            PipeError::AcknowledgementUnknown { .. } => Kind::MetadataUnknown,
            PipeError::Backend(error) => match error.downcast_ref::<AdmissionRejection>() {
                Some(AdmissionRejection::NotEnabled) => Kind::NotEnabled,
                Some(AdmissionRejection::Busy) => Kind::Busy,
                Some(AdmissionRejection::SessionExpired) => Kind::SessionExpired,
                Some(AdmissionRejection::Sequence { .. }) => Kind::Sequence,
                Some(AdmissionRejection::ReceiptExpired(_)) => Kind::ReceiptExpired,
                Some(AdmissionRejection::PayloadConflict(_)) => Kind::PayloadConflict,
                Some(AdmissionRejection::PendingObligations) => Kind::PendingObligations,
                Some(AdmissionRejection::IdentifierTooLong) => Kind::IdentifierTooLong,
                None => Kind::Invalid,
            },
            _ => Kind::Invalid,
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }
}

/// The payload of a receipt request.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRequest {
    /// The producer session.
    pub session: ProducerSession,
    /// The producer sequence whose receipt is requested.
    pub sequence: u64,
}

/// The payload of an admission request.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmitRequest<'a> {
    /// The producer session.
    pub session: ProducerSession,
    /// The producer sequence of the input.
    pub sequence: u64,
    /// The binary-encoded input envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub envelope: std::borrow::Cow<'a, [u8]>,
    /// Waits for graph activation, mailbox and journal capacity instead of
    /// answering `Busy` or `CapacityExhausted` (see [`HostAdmission::admit_wait`]).
    pub wait: bool,
    /// Component state mutations committed with the input
    /// (see [`HostAdmission::admit_with_state`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<drasi_contracts::component::state::StateMutation>,
}

/// Admission operations one bound capability may have outstanding at once.
/// The host refuses further requests with `BUSY`; [`HostAdmission`] queues
/// its own callers below this bound, so a plugin never observes that refusal.
pub const MAX_OUTSTANDING_REQUESTS: usize = 16;

checked_table! {
    struct Admission(SourceAdmission) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        request: unsafe extern "C" fn(*mut std::ffi::c_void, u32, abi::BorrowedBytes, *mut abi::OperationHandle) -> abi::Status,
        report_failure: unsafe extern "C" fn(*mut std::ffi::c_void, abi::BorrowedBytes) -> abi::Status,
        describe: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Reply,
    }
}

struct RetainedAdmission(Admission);
// SAFETY: The callbacks, not this side, dereference host state. The contract permits
// concurrent retain/release and independent bounded requests.
unsafe impl Send for RetainedAdmission {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedAdmission {}
impl Drop for RetainedAdmission {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// The Host's source admission service: how a source hands inputs to the
/// graph, with producer sessions, sequences and receipts.
///
/// Clones share one bound capability and its bound on outstanding requests.
#[derive(Clone)]
pub struct HostAdmission {
    raw: Arc<RetainedAdmission>,
    codec: Arc<BinaryEnvelopeCodec>,
    identity: Arc<GraphProducerIdentity>,
    /// Outstanding host operations, shared by every clone of the capability.
    slots: Arc<tokio::sync::Semaphore>,
    contextual: bool,
}

impl HostAdmission {
    /// Binds the Host's admission table, retaining it. `codec` encodes the
    /// admitted envelopes.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The producer must obey the version-1 admission callback contract and
    /// remain callable until the retained capability is released.
    pub unsafe fn from_borrowed(
        raw: *const SourceAdmission,
        codec: Arc<BinaryEnvelopeCodec>,
    ) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = Admission::check(*unsafe { checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete admission capability"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let description = unsafe { take_reply((raw.describe)(raw.context))? };
        if description.len() > abi::MAX_METADATA_BYTES {
            return Err(Failure::protocol("admission description is too large"));
        }
        let identity: GraphProducerIdentity = wire::decode(&description)?;
        if !identity.persistent() || identity.incarnation().is_nil() {
            return Err(Failure::protocol(
                "admission requires a persistent producer identity",
            ));
        }
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self {
            raw: Arc::new(RetainedAdmission(raw)),
            codec,
            identity: Arc::new(identity),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_OUTSTANDING_REQUESTS)),
            contextual: false,
        })
    }

    /// Returns the producer identity of the source's admitted output.
    pub fn identity(&self) -> &GraphProducerIdentity {
        &self.identity
    }

    pub(crate) fn with_context_transport(mut self, contextual: bool) -> Self {
        self.contextual = contextual;
        self
    }

    /// Reports the source's first fatal listener or worker failure to the Host.
    ///
    /// # Errors
    ///
    /// Returns a [`Failure`] for an empty reason or one longer than 4096 bytes,
    /// or when the Host refuses the report.
    pub fn report_failure(&self, reason: &str) -> Result<(), Failure> {
        if reason.is_empty() || reason.len() > 4096 {
            return Err(Failure::protocol(
                "source failure must contain 1..=4096 UTF-8 bytes",
            ));
        }
        let table = &self.raw.0;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status((table.report_failure)(
                table.context,
                abi::BorrowedBytes::new(reason.as_bytes()),
            ))
        }
    }

    fn begin(
        &self,
        code: u32,
        input: &[u8],
        uncertainty: AdmissionErrorKind,
    ) -> Result<OperationFuture, AdmissionError> {
        let before = |error: Failure| AdmissionError {
            kind: match error.code {
                abi::status::BUSY => AdmissionErrorKind::Busy,
                abi::status::CLOSED => AdmissionErrorKind::Closed,
                _ => AdmissionErrorKind::Invalid,
            },
            message: error.to_string(),
        };
        let table = &self.raw.0;
        let mut operation = abi::OperationHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status((table.request)(
                table.context,
                code,
                abi::BorrowedBytes::new(input),
                &mut operation,
            ))
            .map_err(before)?;
        }
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe { OperationFuture::new(operation) }.map_err(|error| AdmissionError {
            kind: uncertainty,
            message: error.to_string(),
        })
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        code: u32,
        input: &[u8],
        uncertainty: AdmissionErrorKind,
    ) -> Result<T, AdmissionError> {
        // Waiting here is side-effect free: nothing has reached the host yet.
        let _slot = self.slots.acquire().await.map_err(|_| AdmissionError {
            kind: AdmissionErrorKind::Closed,
            message: "admission capability closed".into(),
        })?;
        let operation = self.begin(code, input, uncertainty)?;
        let after = |error: String| AdmissionError {
            kind: uncertainty,
            message: error,
        };
        let output = operation.await.map_err(|error| after(error.to_string()))?;
        wire::decode::<Result<T, AdmissionError>>(&output)
            .map_err(|error| after(error.to_string()))?
    }

    /// Registers a producer session for a client.
    ///
    /// # Errors
    ///
    /// Returns an [`AdmissionError`]; with `MetadataUnknown`, whether the session
    /// was registered is unknown.
    pub async fn register_producer(
        &self,
        producer: &ComponentId,
    ) -> Result<ProducerSession, AdmissionError> {
        self.call(
            abi::services::admission::REGISTER,
            &encode(producer)?,
            AdmissionErrorKind::MetadataUnknown,
        )
        .await
    }
    /// Retires a producer session.
    ///
    /// # Errors
    ///
    /// Returns an [`AdmissionError`]; with `MetadataUnknown`, whether the session
    /// was retired is unknown.
    pub async fn retire_producer(&self, session: &ProducerSession) -> Result<(), AdmissionError> {
        self.call(
            abi::services::admission::RETIRE,
            &encode(session)?,
            AdmissionErrorKind::MetadataUnknown,
        )
        .await
    }
    /// Returns a producer session's status: its next expected sequence and the
    /// earliest retained receipt.
    ///
    /// # Errors
    ///
    /// Returns an [`AdmissionError`] for an expired session or a closed
    /// capability.
    pub async fn producer_status(
        &self,
        session: &ProducerSession,
    ) -> Result<ProducerStatus, AdmissionError> {
        self.call(
            abi::services::admission::STATUS,
            &encode(session)?,
            AdmissionErrorKind::Closed,
        )
        .await
    }
    /// Returns the receipt of an earlier admission of a producer sequence.
    ///
    /// # Errors
    ///
    /// Returns an [`AdmissionError`] for an expired session or receipt, or a
    /// closed capability.
    pub async fn admission_receipt(
        &self,
        session: &ProducerSession,
        sequence: u64,
    ) -> Result<Option<AdmissionReceipt>, AdmissionError> {
        self.call(
            abi::services::admission::RECEIPT,
            &encode(&ReceiptRequest {
                session: session.clone(),
                sequence,
            })?,
            AdmissionErrorKind::Closed,
        )
        .await
    }
    /// Admits one envelope, failing fast with `Busy` when the graph mailbox
    /// is momentarily full and `CapacityExhausted` when the journal is full.
    pub async fn admit(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &ChangeEnvelope,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_message(
            session,
            sequence,
            &drasi_contracts::EnvelopeMessage::new(
                input.clone(),
                crate::telemetry::ExecutionContext::current(),
            ),
        )
        .await
    }

    /// Admits one envelope with back-pressure: the host waits for the current
    /// graph activation, mailbox space and journal capacity instead of
    /// answering `Busy` or `CapacityExhausted`. It never crosses an activation
    /// or retries an uncertain write; session, sequence and receipt semantics
    /// match [`Self::admit`].
    ///
    /// The caller owns the deadline. Dropping the future before submission has
    /// no admission side effect; dropping it later can lose the response, which
    /// is resolved like any `AcceptanceUnknown` outcome.
    pub async fn admit_wait(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &ChangeEnvelope,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_message_wait(
            session,
            sequence,
            &drasi_contracts::EnvelopeMessage::new(
                input.clone(),
                crate::telemetry::ExecutionContext::current(),
            ),
        )
        .await
    }

    /// Admits one envelope together with its execution context; see
    /// [`Self::admit`].
    pub async fn admit_message(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &drasi_contracts::EnvelopeMessage,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_request(session, sequence, input, false, Vec::new())
            .await
    }

    /// Admits one envelope and commits the component's state mutations in
    /// the same transaction, failing fast like [`Self::admit`]. The state
    /// service must be bound (`HostServices::component_state`). A retained
    /// retry returns the original receipt without applying `state` again.
    pub async fn admit_with_state(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &ChangeEnvelope,
        state: Vec<drasi_contracts::component::state::StateMutation>,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_request(
            session,
            sequence,
            &drasi_contracts::EnvelopeMessage::new(
                input.clone(),
                crate::telemetry::ExecutionContext::current(),
            ),
            false,
            state,
        )
        .await
    }

    /// [`Self::admit_with_state`] with the back-pressure of [`Self::admit_wait`].
    pub async fn admit_wait_with_state(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &ChangeEnvelope,
        state: Vec<drasi_contracts::component::state::StateMutation>,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_request(
            session,
            sequence,
            &drasi_contracts::EnvelopeMessage::new(
                input.clone(),
                crate::telemetry::ExecutionContext::current(),
            ),
            true,
            state,
        )
        .await
    }

    /// Admits one envelope together with its execution context with
    /// back-pressure; see [`Self::admit_wait`].
    pub async fn admit_message_wait(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &drasi_contracts::EnvelopeMessage,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        self.admit_request(session, sequence, input, true, Vec::new())
            .await
    }

    async fn admit_request(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &drasi_contracts::EnvelopeMessage,
        wait: bool,
        state: Vec<drasi_contracts::component::state::StateMutation>,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        drasi_contracts::component::state::validate_mutations(&state).map_err(invalid)?;
        let envelope = self.codec.encode(&input.envelope).map_err(invalid)?;
        let payload = encode(&AdmitRequest {
            session: session.clone(),
            sequence,
            envelope: envelope.into(),
            wait,
            state,
        })?;
        let operation = crate::telemetry::ExecutionContext::current();
        let contextual = !input.execution_context.is_empty() || !operation.is_empty();
        if contextual && !self.contextual {
            return Err(invalid(
                "admission execution context transport was not negotiated",
            ));
        }
        let payload = if contextual {
            crate::transport::telemetry::encode_request(
                &operation,
                std::slice::from_ref(&input.execution_context),
                &payload,
            )
            .map_err(invalid)?
        } else {
            payload
        };
        self.call(
            if contextual {
                abi::telemetry::ADMIT
            } else {
                abi::services::admission::ADMIT
            },
            &payload,
            AdmissionErrorKind::AcceptanceUnknown,
        )
        .await
    }
}

fn invalid(error: impl std::fmt::Display) -> AdmissionError {
    AdmissionError {
        kind: AdmissionErrorKind::Invalid,
        message: error.to_string(),
    }
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, AdmissionError> {
    wire::encode(value).map_err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport;
    use drasi_contracts::GraphChangeCodec;
    use std::{
        ffi::c_void,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct State {
        retains: AtomicUsize,
        releases: AtomicUsize,
        mode: AtomicUsize,
    }
    unsafe extern "C" fn retain(context: *mut c_void) {
        let state = unsafe { &*context.cast::<State>() };
        state.retains.fetch_add(1, Ordering::SeqCst);
        unsafe { Arc::increment_strong_count(context.cast::<State>()) };
    }
    unsafe extern "C" fn release(context: *mut c_void) {
        let state = unsafe { &*context.cast::<State>() };
        state.releases.fetch_add(1, Ordering::SeqCst);
        unsafe { Arc::decrement_strong_count(context.cast::<State>()) };
    }
    unsafe extern "C" fn failure(_: *mut c_void, _: abi::BorrowedBytes) -> abi::Status {
        abi::Status::ok()
    }
    unsafe extern "C" fn describe(_: *mut c_void) -> abi::Reply {
        transport::reply_boundary(|| {
            let identity: GraphProducerIdentity = serde_json::from_value(serde_json::json!({
                "construction_scope":"scope","graph_id":"graph","component_id":"aab547f7-dbc6-4e8f-9556-95b4a195c15c","stream":"in",
                "incarnation":"00000000-0000-0000-0000-000000000001","persistent":true
            })).unwrap();
            wire::encode(&identity).map_err(Failure::from)
        })
    }
    unsafe extern "C" fn request(
        context: *mut c_void,
        _: u32,
        _: abi::BorrowedBytes,
        out: *mut abi::OperationHandle,
    ) -> abi::Status {
        transport::status_boundary(|| {
            let mode = unsafe { &*context.cast::<State>() }
                .mode
                .load(Ordering::SeqCst);
            if mode == 0 {
                return Err(Failure::new(abi::status::BUSY, "not submitted"));
            }
            let operation = transport::export_operation(
                async move {
                    match mode {
                        1 => Err(Failure::failed("response lost")),
                        2 => Ok(vec![0xc1]),
                        _ => wire::encode(&Result::<(), AdmissionError>::Err(AdmissionError {
                            kind: AdmissionErrorKind::PendingObligations,
                            message: "pending".into(),
                        }))
                        .map_err(Failure::from),
                    }
                },
                None,
            );
            unsafe { transport::write_out(out, operation) }
        })
    }

    #[tokio::test(flavor = "current_thread")]
    async fn callback_ownership_and_definite_versus_uncertain_failures() {
        let state = Arc::new(State {
            retains: AtomicUsize::new(0),
            releases: AtomicUsize::new(0),
            mode: AtomicUsize::new(0),
        });
        let mut table = SourceAdmission {
            header: abi::Header::new::<SourceAdmission>(),
            context: Arc::as_ptr(&state) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            request: Some(request),
            report_failure: None,
            describe: Some(describe),
        };
        let codec = Arc::new(wire::codec(&[GraphChangeCodec::schema()]).unwrap());
        assert!(unsafe { HostAdmission::from_borrowed(&table, codec.clone()) }.is_err());
        assert_eq!(state.retains.load(Ordering::SeqCst), 0);
        table.report_failure = Some(failure);
        let service = unsafe { HostAdmission::from_borrowed(&table, codec) }.unwrap();
        let copy = service.clone();
        assert_eq!(state.retains.load(Ordering::SeqCst), 1);
        let producer = ComponentId::try_new("01012a9b-4379-42f3-81e6-9add5d35126d").unwrap();
        let session = ProducerSession {
            incarnation: "00000000-0000-0000-0000-000000000001".parse().unwrap(),
            producer: producer.clone(),
            epoch: 1,
        };
        assert_eq!(
            service.register_producer(&producer).await.unwrap_err().kind,
            AdmissionErrorKind::Busy
        );
        for mode in [1, 2] {
            state.mode.store(mode, Ordering::SeqCst);
            assert_eq!(
                service.register_producer(&producer).await.unwrap_err().kind,
                AdmissionErrorKind::MetadataUnknown
            );
            assert_eq!(
                service.retire_producer(&session).await.unwrap_err().kind,
                AdmissionErrorKind::MetadataUnknown
            );
            assert_eq!(
                service.producer_status(&session).await.unwrap_err().kind,
                AdmissionErrorKind::Closed
            );
            assert_eq!(
                service
                    .admission_receipt(&session, 1)
                    .await
                    .unwrap_err()
                    .kind,
                AdmissionErrorKind::Closed
            );
            let input = GraphChangeCodec::encode_changes(
                &[],
                drasi_contracts::StreamId::try_new("in").unwrap(),
                1,
                None,
            )
            .unwrap();
            assert_eq!(
                service.admit(&session, 1, &input).await.unwrap_err().kind,
                AdmissionErrorKind::AcceptanceUnknown
            );
        }
        state.mode.store(3, Ordering::SeqCst);
        assert_eq!(
            service.retire_producer(&session).await.unwrap_err().kind,
            AdmissionErrorKind::PendingObligations
        );
        assert!(service.report_failure("").is_err());
        assert!(service.report_failure(&"a".repeat(4097)).is_err());
        service.report_failure("listener failed").unwrap();
        drop(service);
        assert_eq!(state.releases.load(Ordering::SeqCst), 0);
        drop(copy);
        assert_eq!(state.releases.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&state), 1);
    }
}
