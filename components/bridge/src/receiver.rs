// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

use drasi_contracts::{
    emission_id, AdmissionReceipt, ChangeEnvelope, ComponentId, ContextEntry, ContextValue,
    GraphProducerIdentity, GraphProducerProgress, OutputEnvelope, PortId, ProducerSession,
    ProducerStatus, SystemMetadata,
};
use drasi_plugin_sdk::{
    continuous_model::{apply_operations, difference, Rows},
    AdmissionErrorKind, HostAdmission,
};
use futures::{stream::FuturesUnordered, StreamExt};
use sha2::{Digest, Sha256};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, watch, Mutex},
};
use tokio_util::sync::CancellationToken;

use crate::{
    config::LinkContract,
    protocol::{
        read_message, write_message, AcceptanceBoundary, ControlRequest, ControlResponse,
        DataHello, DataRequest, DataResponse, Lane, LinkStatus, Receipt, StateFrame, Welcome,
        CONTROL_BYTES, PROTOCOL_VERSION,
    },
    starting_state::{add_contents, Contents, StartingState},
    transport::{deadline, BoxIo, Listener},
    BridgeError, ErrorCode, IngressCut, IngressDrainStatus, PortableEnvelopeCodec, Profile, Result,
};

const PRODUCER_NAMESPACE: &str = "54b3e259-f67c-55e3-987d-8aa1b1fd5921";

/// Reserves room in the volatile queue for one output.
fn reserve(queue: &mpsc::Sender<OutputEnvelope>) -> Result<mpsc::Permit<'_, OutputEnvelope>> {
    queue.try_reserve().map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => {
            BridgeError::new(ErrorCode::Busy, "volatile ingress queue is full")
        }
        mpsc::error::TrySendError::Closed(_) => {
            BridgeError::new(ErrorCode::Closed, "volatile ingress queue is closed")
        }
    })
}

/// Control connections served at once: the sender's and one observer's.
const CONTROL_CONNECTION_SLOTS: usize = 2;

/// Pacing of accepts after a failed accept: from 10 ms, doubling to 1 s while
/// accepts keep failing.
fn accept_pacing() -> drasi_contracts::runtime::reconnect::Pacing {
    drasi_contracts::runtime::reconnect::Pacing::new(
        std::time::Duration::from_millis(10),
        std::time::Duration::from_secs(1),
    )
}

/// How long a receiver holds a drain wait, as a share of the link timeout:
/// half, so its answer reaches the observer within the observer's request
/// deadline.
const DRAIN_WAIT_DIVISOR: u32 = 2;

pub struct Observations {
    pub generation: AtomicU64,
    pub connected_generation: AtomicU64,
    pub in_flight: AtomicBool,
    pub unknown_sequence: AtomicU64,
    pub accepted: AtomicU64,
    pub stopping: AtomicBool,
}

impl Default for Observations {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            connected_generation: AtomicU64::new(0),
            in_flight: AtomicBool::new(false),
            unknown_sequence: AtomicU64::new(0),
            accepted: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
        }
    }
}

impl Observations {
    pub fn snapshot(&self) -> LinkStatus {
        let generation = self.generation.load(Ordering::Acquire);
        LinkStatus {
            generation,
            connected: generation != 0
                && self.connected_generation.load(Ordering::Acquire) == generation,
            in_flight: self.in_flight.load(Ordering::Acquire),
            acceptance_unknown: self.unknown_sequence.load(Ordering::Acquire) != 0,
            accepted: self.accepted.load(Ordering::Acquire),
            stopping: self.stopping.load(Ordering::Acquire),
        }
    }
}

struct ConnectionObservation {
    observations: Arc<Observations>,
    generation: u64,
}

impl Drop for ConnectionObservation {
    fn drop(&mut self) {
        let _ = self.observations.connected_generation.compare_exchange(
            self.generation,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

#[derive(Default)]
struct VolatileState {
    /// The client sequence of the session's last admitted frame.
    head: u64,
    last: Option<([u8; 32], AdmissionReceipt)>,
    /// How many sessions came before the current one.
    sessions: u64,
    /// The session's starting state.
    header: Header,
}

/// What a session has said of the producer's current contents, which come
/// before its first change.
#[derive(Default)]
enum Header {
    /// Nothing yet.
    #[default]
    Pending,
    /// The contents so far of a transfer not yet complete.
    Receiving(Rows),
    /// The contents are complete, absent, or the session began with a change.
    Settled,
}

/// The position after `emitted`: the source's sequence continues across
/// sessions.
fn next_position(emitted: u64) -> Result<u64> {
    emitted
        .checked_add(1)
        .ok_or_else(|| BridgeError::invalid("volatile receiver positions exhausted"))
}

/// Where admitted frames go: the Host's admission journal (durable), or this
/// receiver's own bounded queue, read by the source (volatile).
enum Ingress {
    Durable(HostAdmission),
    Volatile(VolatileIngress),
}

struct VolatileIngress {
    queue: mpsc::Sender<OutputEnvelope>,
    identity: GraphProducerIdentity,
    state: Mutex<VolatileState>,
    starting: Arc<StartingState>,
}

pub struct Receiver {
    pub contract: LinkContract,
    pub codec: PortableEnvelopeCodec,
    /// Decodes the producer's contents: additions, never a transaction.
    contents_codec: PortableEnvelopeCodec,
    /// Cancels every worker at once: an Abort, or the end of a Drain.
    pub cancel: CancellationToken,
    /// Requests a Drain: the listeners stop accepting, and each data
    /// connection finishes the frame in flight, answers it and closes.
    draining: CancellationToken,
    pub observations: Arc<Observations>,
    ingress: Ingress,
    /// The producer this link registers, derived from the contract.
    producer: ComponentId,
    /// The contract's fingerprint, computed once.
    fingerprint: [u8; 32],
    session: Mutex<Option<ProducerSession>>,
    hello_gate: Mutex<()>,
    generation: watch::Sender<u64>,
    receiver_epoch: uuid::Uuid,
    sealed: AtomicBool,
    paused: AtomicBool,
    admission_gate: Mutex<()>,
    cut: Mutex<Option<IngressCut>>,
    /// The client sequence the source last took from the volatile queue.
    source_dequeued: watch::Sender<u64>,
}

impl Receiver {
    /// A volatile receiver keeps the producer's current contents in
    /// `starting` (a new activation of it) and serves them from there.
    pub fn new(
        contract: LinkContract,
        graph_id: &str,
        incarnation: u64,
        admission: Option<HostAdmission>,
        queue: Option<mpsc::Sender<OutputEnvelope>>,
        observations: Arc<Observations>,
        starting: Arc<StartingState>,
    ) -> anyhow::Result<Arc<Self>> {
        let codec = PortableEnvelopeCodec::new(
            contract.delivery,
            contract.namespace.clone(),
            contract.limits.clone(),
        )?;
        let contents_codec = PortableEnvelopeCodec::new(
            crate::PortableDelivery::Events,
            contract.namespace.clone(),
            contract.limits.clone(),
        )?;
        let ingress = match (contract.profile, admission, queue) {
            (Profile::Durable, Some(admission), None) => Ingress::Durable(admission),
            (Profile::Volatile, None, Some(queue)) => {
                let identity = GraphProducerIdentity::volatile(
                    contract.receiver_instance.clone(),
                    graph_id.into(),
                    contract.receiver_endpoint.clone(),
                    contract.receiver_stream.clone(),
                    incarnation,
                )?;
                starting.begin(identity.clone());
                Ingress::Volatile(VolatileIngress {
                    queue,
                    identity,
                    state: Mutex::new(VolatileState::default()),
                    starting,
                })
            }
            _ => anyhow::bail!(
                "a durable bridge receiver admits through the Host and has no queue; \
                 a volatile one has its own queue and no admission"
            ),
        };
        let fingerprint = contract.fingerprint()?;
        let namespace = ComponentId::try_new(PRODUCER_NAMESPACE)?;
        let producer =
            ComponentId::derive_owned(&namespace, &format!("{:x}", Sha256::digest(fingerprint)))?;
        Ok(Arc::new(Self {
            contract,
            codec,
            contents_codec,
            cancel: CancellationToken::new(),
            draining: CancellationToken::new(),
            observations,
            ingress,
            producer,
            fingerprint,
            session: Mutex::new(None),
            hello_gate: Mutex::new(()),
            generation: watch::channel(0).0,
            receiver_epoch: uuid::Uuid::new_v4(),
            sealed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            admission_gate: Mutex::new(()),
            cut: Mutex::new(None),
            source_dequeued: watch::channel(0).0,
        }))
    }

    /// Refuses new data with a retryable `Busy` and returns once no admission
    /// is in flight. Receipt and control requests stay live.
    pub async fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        drop(self.admission_gate.lock().await);
    }

    /// Requests a Drain: no new connection or frame is taken, the admission in
    /// flight completes and its receipt is written, and the workers then end
    /// by themselves. [`Self::cancel`] still ends them at once.
    pub fn drain(&self) {
        self.draining.cancel();
    }

    /// Reopens data admission closed by [`Self::pause`].
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(crate) async fn seal(&self) -> Result<IngressCut> {
        self.sealed.store(true, Ordering::Release);
        let _data = self.admission_gate.lock().await;
        let _hello = self.hello_gate.lock().await;
        if self.cancel.is_cancelled() {
            return Err(BridgeError::new(
                ErrorCode::Closed,
                "receiver stopped before resolving its cut",
            ));
        }
        let mut cut = self.cut.lock().await;
        if let Some(cut) = cut.as_ref() {
            return Ok(cut.clone());
        }
        let (session, sequence, position, required_subscribers) = match &self.ingress {
            Ingress::Durable(service) => {
                let session = service
                    .register_producer(&self.producer)
                    .await
                    .map_err(BridgeError::from)?;
                let status = service
                    .producer_status(&session)
                    .await
                    .map_err(BridgeError::from)?;
                let sequence = status.next_sequence.map_or(u64::MAX, |next| next - 1);
                let position = if sequence == 0 {
                    0
                } else {
                    service
                        .admission_receipt(&session, sequence)
                        .await
                        .map_err(BridgeError::from)?
                        .ok_or_else(|| {
                            BridgeError::unknown("accepted cut has no retained admission receipt")
                        })?
                        .position
                };
                // The journal's subscribers and other producers are known only
                // to the graph that owns it; that owner checks them.
                let required = Vec::new();
                *self.session.lock().await = Some(session.clone());
                (Some(session), sequence, position, required)
            }
            Ingress::Volatile(volatile) => {
                let state = volatile.state.lock().await;
                (
                    self.session.lock().await.clone(),
                    state.head,
                    volatile.starting.emitted(),
                    Vec::new(),
                )
            }
        };
        self.observations
            .unknown_sequence
            .store(0, Ordering::Release);
        let resolved = IngressCut {
            receiver_epoch: self.receiver_epoch,
            contract: self.fingerprint,
            boundary: AcceptanceBoundary::for_contract(&self.contract),
            session,
            client_sequence: sequence,
            position,
            required_subscribers,
        };
        *cut = Some(resolved.clone());
        Ok(resolved)
    }

    pub(crate) async fn drain_status(&self, expected: &IngressCut) -> Result<IngressDrainStatus> {
        if self.cancel.is_cancelled() || expected.receiver_epoch != self.receiver_epoch {
            return Err(BridgeError::new(
                ErrorCode::StaleGeneration,
                "receiver lifetime changed after seal",
            ));
        }
        if !self.sealed.load(Ordering::Acquire) || self.cut.lock().await.as_ref() != Some(expected)
        {
            return Err(BridgeError::new(
                ErrorCode::Conflict,
                "cut was not resolved by this sealed receiver",
            ));
        }
        let Ingress::Volatile(volatile) = &self.ingress else {
            return Err(BridgeError::new(
                ErrorCode::Incompatible,
                "a durable receiver's drain is its admission journal's subscriber progress, \
                 observed by the graph that owns the journal",
            ));
        };
        let dequeued = *self.source_dequeued.borrow();
        let queued = volatile.queue.max_capacity() - volatile.queue.capacity();
        let drained = queued == 0 && dequeued == expected.position;
        Ok(IngressDrainStatus {
            cut: expected.clone(),
            drained,
            queued,
            source_dequeued_sequence: dequeued,
        })
    }

    /// Records that the source took the frame at `sequence`, its position,
    /// from the volatile queue, waking drain waits.
    pub fn dequeued(&self, sequence: u64) {
        self.source_dequeued.send_replace(sequence);
    }

    /// Returns the drain status once the cut has drained, or when `wait`
    /// passes without it draining.
    async fn wait_drained(
        &self,
        expected: &IngressCut,
        wait: std::time::Duration,
    ) -> Result<IngressDrainStatus> {
        let mut dequeued = self.source_dequeued.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let status = self.drain_status(expected).await?;
            if status.drained {
                return Ok(status);
            }
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => {
                    return Err(BridgeError::new(
                        ErrorCode::StaleGeneration,
                        "receiver lifetime changed after seal",
                    ))
                }
                _ = tokio::time::sleep_until(deadline) => return Ok(status),
                changed = dequeued.changed() => {
                    if changed.is_err() {
                        return Ok(status);
                    }
                }
            }
        }
    }

    pub(crate) async fn sealed_cut(&self) -> Result<Option<IngressCut>> {
        if self.cancel.is_cancelled() {
            return Err(BridgeError::new(ErrorCode::Closed, "receiver stopped"));
        }
        Ok(self.cut.lock().await.clone())
    }

    fn check_generation(&self, generation: u64) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(BridgeError::new(
                ErrorCode::Closed,
                "bridge receiver is stopping",
            ));
        }
        if generation == 0 || generation != *self.generation.borrow() {
            return Err(BridgeError::new(
                ErrorCode::StaleGeneration,
                "connection generation has been replaced",
            ));
        }
        Ok(())
    }

    async fn check_session(&self, session: &ProducerSession) -> Result<()> {
        if self.session.lock().await.as_ref() != Some(session) {
            return Err(BridgeError::new(
                ErrorCode::StateLost,
                "receiver session is unknown or expired",
            ));
        }
        Ok(())
    }

    async fn hello(
        &self,
        contract: LinkContract,
        expected: Option<ProducerSession>,
    ) -> Result<Welcome> {
        self.contract.check(&contract)?;
        let _gate = self.hello_gate.lock().await;
        if self.cancel.is_cancelled() {
            return Err(BridgeError::new(
                ErrorCode::Closed,
                "bridge receiver is stopping",
            ));
        }
        let producer = self.producer.clone();
        let session = match (&self.ingress, expected.as_ref()) {
            (_, Some(session)) if session.producer != producer => {
                return Err(BridgeError::new(
                    ErrorCode::Incompatible,
                    "saved session belongs to another link contract",
                ));
            }
            (Ingress::Durable(_), Some(session)) => session.clone(),
            (Ingress::Durable(service), None) => service
                .register_producer(&producer)
                .await
                .map_err(|error| {
                    if error.kind == AdmissionErrorKind::CapacityExhausted {
                        BridgeError::new(
                            ErrorCode::Incompatible,
                            "receiver journal is already bound to another bridge contract",
                        )
                    } else {
                        error.into()
                    }
                })?,
            (Ingress::Volatile(volatile), _) => {
                let mut state = volatile.state.lock().await;
                // A volatile sender keeps nothing of its link: one that
                // arrives without a session started again, and opens a new
                // session that continues the source's positions and begins
                // with the producer's current contents again.
                if expected.is_none()
                    && (state.head > 0 || !matches!(state.header, Header::Pending))
                {
                    state.head = 0;
                    state.last = None;
                    state.header = Header::Pending;
                    state.sessions = state
                        .sessions
                        .checked_add(1)
                        .ok_or_else(|| BridgeError::invalid("volatile sessions exhausted"))?;
                }
                ProducerSession {
                    incarnation: volatile.identity.incarnation(),
                    producer,
                    epoch: state.sessions.saturating_add(1),
                }
            }
        };
        if expected
            .as_ref()
            .is_some_and(|expected| expected != &session)
        {
            return Err(BridgeError::new(
                ErrorCode::StateLost,
                "receiver incarnation changed",
            ));
        }
        let status = match &self.ingress {
            Ingress::Durable(service) => service
                .producer_status(&session)
                .await
                .map_err(BridgeError::from)?,
            Ingress::Volatile(volatile) => {
                let state = volatile.state.lock().await;
                ProducerStatus {
                    session: session.clone(),
                    next_sequence: state.head.checked_add(1),
                    earliest_receipt: state.last.as_ref().map(|(_, receipt)| receipt.sequence),
                }
            }
        };
        if expected.is_none() && status.next_sequence != Some(1) {
            return Err(BridgeError::new(
                ErrorCode::StateLost,
                "sender mapping is missing but receiver history exists",
            ));
        }
        let generation = self
            .generation
            .borrow()
            .checked_add(1)
            .ok_or_else(|| BridgeError::invalid("connection generations exhausted"))?;
        *self.session.lock().await = Some(session.clone());
        self.generation.send_replace(generation);
        self.observations
            .generation
            .store(generation, Ordering::Release);
        Ok(Welcome {
            version: PROTOCOL_VERSION,
            generation,
            session,
            next_sequence: status.next_sequence,
            earliest_receipt: status.earliest_receipt,
            boundary: AcceptanceBoundary::for_contract(&self.contract),
            contract: self.fingerprint,
        })
    }

    fn receipt(&self, admission: AdmissionReceipt) -> Receipt {
        Receipt {
            admission,
            boundary: AcceptanceBoundary::for_contract(&self.contract),
            contract: self.fingerprint,
        }
    }

    async fn lookup(
        &self,
        generation: u64,
        session: &ProducerSession,
        sequence: u64,
    ) -> Result<Option<Receipt>> {
        self.check_generation(generation)?;
        self.check_session(session).await?;
        let receipt = match &self.ingress {
            Ingress::Durable(service) => service
                .admission_receipt(session, sequence)
                .await
                .map_err(BridgeError::from)?,
            Ingress::Volatile(volatile) => {
                let state = volatile.state.lock().await;
                match &state.last {
                    Some((_, receipt)) if receipt.sequence == sequence => Some(receipt.clone()),
                    _ if sequence > 0 && state.head.checked_add(1) == Some(sequence) => None,
                    _ => {
                        return Err(BridgeError::new(
                            if sequence <= state.head && sequence > 0 {
                                ErrorCode::Expired
                            } else {
                                ErrorCode::Gap
                            },
                            "receipt is expired or client sequence has a gap",
                        ))
                    }
                }
            }
        };
        self.check_generation(generation)?;
        let _ = self.observations.unknown_sequence.compare_exchange(
            sequence,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        Ok(receipt.map(|receipt| self.receipt(receipt)))
    }

    async fn producer_status(
        &self,
        generation: u64,
        session: &ProducerSession,
    ) -> Result<ProducerStatus> {
        self.check_generation(generation)?;
        self.check_session(session).await?;
        let status = match &self.ingress {
            Ingress::Durable(service) => service
                .producer_status(session)
                .await
                .map_err(BridgeError::from)?,
            Ingress::Volatile(volatile) => {
                let state = volatile.state.lock().await;
                ProducerStatus {
                    session: session.clone(),
                    next_sequence: state.head.checked_add(1),
                    earliest_receipt: state.last.as_ref().map(|(_, receipt)| receipt.sequence),
                }
            }
        };
        self.check_generation(generation)?;
        Ok(status)
    }

    fn annotate(
        &self,
        mut envelope: ChangeEnvelope,
        request: &DataRequest,
    ) -> Result<ChangeEnvelope> {
        if envelope.system().stream() != &self.contract.sender_stream {
            return Err(BridgeError::invalid(
                "incoming envelope does not own the declared sender stream",
            ));
        }
        // The original full context and logical producer marker remain intact.
        // The receiving source assigns a distinct local stream emission.
        let origin = serde_json::to_vec(&(
            1u32,
            &self.contract.link_id,
            self.fingerprint,
            &request.session,
            request.sequence,
        ))
        .map_err(BridgeError::invalid_cause)?;
        envelope
            .append_annotation(
                ContextEntry::try_new(
                    self.contract.receiver_endpoint.clone(),
                    "drasi.bridge.origin.v1",
                    ContextValue::Bytes(Arc::from(origin)),
                )
                .map_err(BridgeError::invalid_cause)?,
            )
            .map_err(BridgeError::invalid_cause)?;
        Ok(envelope)
    }

    async fn admit(&self, request: &DataRequest) -> Result<Receipt> {
        let _data = self.admission_gate.lock().await;
        if self.sealed.load(Ordering::Acquire) {
            // Receipt lookup stays live; sealed ingress cannot admit fresh work.
            return Err(BridgeError::new(
                ErrorCode::Sealed,
                "ingress is sealed; resolve existing receipts over control",
            ));
        }
        if self.paused.load(Ordering::Acquire) {
            return Err(BridgeError::new(
                ErrorCode::Busy,
                "ingress is paused; retry after the receiving graph resumes",
            ));
        }
        self.check_generation(request.generation)?;
        self.check_session(&request.session).await?;
        if request.sequence == 0 || request.envelope.len() > self.contract.limits.max_envelope_bytes
        {
            return Err(BridgeError::invalid(
                "invalid client sequence or oversized envelope",
            ));
        }
        let input = self.codec.decode(&request.envelope)?;
        let input = self.annotate(input, request)?;
        let receipt = match &self.ingress {
            Ingress::Durable(service) => service
                .admit(&request.session, request.sequence, &input)
                .await
                .map_err(BridgeError::from)?,
            Ingress::Volatile(volatile) => {
                let digest: [u8; 32] = Sha256::digest(&request.envelope).into();
                let mut state = volatile.state.lock().await;
                if let Some((saved, receipt)) = &state.last {
                    if receipt.sequence == request.sequence {
                        if saved != &digest {
                            return Err(BridgeError::new(
                                ErrorCode::Conflict,
                                "volatile retry changed content",
                            ));
                        }
                        return Ok(self.receipt(receipt.clone()));
                    }
                }
                if state.head.checked_add(1) != Some(request.sequence) {
                    return Err(BridgeError::new(
                        if request.sequence <= state.head {
                            ErrorCode::Expired
                        } else {
                            ErrorCode::Gap
                        },
                        "volatile client sequence is expired or has a gap",
                    ));
                }
                if matches!(state.header, Header::Receiving(_)) {
                    return Err(BridgeError::invalid(
                        "a change came before the producer's contents were complete",
                    ));
                }
                let permit = reserve(&volatile.queue)?;
                let begins = matches!(state.header, Header::Pending);
                let stream = self.contract.receiver_stream.clone();
                let (receipt, output) = volatile.starting.update(|view| {
                    let view = view.as_mut().ok_or_else(|| {
                        BridgeError::new(ErrorCode::Closed, "bridge receiver is stopping")
                    })?;
                    let position = next_position(view.emitted)?;
                    let mut system = SystemMetadata::new(stream.clone(), position)
                        .with_ordering(input.system().ordering());
                    if let Some(timestamp) = input.system().timestamp() {
                        system = system.with_timestamp(timestamp);
                    }
                    if let Some(position) = input.system().source_position() {
                        system = system.with_source_position(position.clone());
                    }
                    if let Some(control) = input.system().control() {
                        system = system.with_control(control.clone());
                    }
                    let mut output = input.derive(
                        emission_id(&stream, position).map_err(BridgeError::invalid_cause)?,
                        input.changes().clone(),
                        system,
                    );
                    GraphProducerProgress::annotate(&mut output, &volatile.identity, position)
                        .map_err(BridgeError::invalid_cause)?;
                    // A session that begins with a change carries no
                    // contents; otherwise the change keeps them current.
                    let contents = match &view.contents {
                        _ if begins => Some(Contents::Absent),
                        Contents::Rows(rows) => {
                            let mut rows = rows.clone();
                            apply_operations(&mut rows, input.changes().operations())
                                .map_err(BridgeError::invalid_cause)?;
                            Some(Contents::Rows(rows))
                        }
                        _ => None,
                    };
                    if let Some(contents) = contents {
                        view.contents = contents;
                    }
                    view.emitted = position;
                    Ok::<_, BridgeError>((
                        AdmissionReceipt {
                            session: request.session.clone(),
                            sequence: request.sequence,
                            position,
                        },
                        output,
                    ))
                })?;
                permit.send(OutputEnvelope {
                    execution_context: drasi_plugin_sdk::telemetry::ExecutionContext::current(),
                    port: PortId::output(),
                    envelope: output,
                });
                state.head = request.sequence;
                state.last = Some((digest, receipt.clone()));
                state.header = Header::Settled;
                receipt
            }
        };
        self.observations
            .accepted
            .store(receipt.position, Ordering::Release);
        // A stale connection may have committed; it must resolve the same session
        // and sequence, not acknowledge on a replacement generation's behalf.
        self.check_generation(request.generation)?;
        Ok(self.receipt(receipt))
    }

    /// Takes one frame of the producer's current contents, which a session
    /// sends before its first change. Complete contents replace those the
    /// source holds; when the source already held contents (the sender
    /// started again), it emits the difference, so its subscribers follow.
    async fn admit_state(&self, request: &DataRequest, frame: StateFrame) -> Result<()> {
        let _data = self.admission_gate.lock().await;
        if self.sealed.load(Ordering::Acquire) {
            return Err(BridgeError::new(
                ErrorCode::Sealed,
                "ingress is sealed; resolve existing receipts over control",
            ));
        }
        if self.paused.load(Ordering::Acquire) {
            return Err(BridgeError::new(
                ErrorCode::Busy,
                "ingress is paused; retry after the receiving graph resumes",
            ));
        }
        self.check_generation(request.generation)?;
        self.check_session(&request.session).await?;
        let Ingress::Volatile(volatile) = &self.ingress else {
            return Err(BridgeError::new(
                ErrorCode::Incompatible,
                "a durable link carries no starting state",
            ));
        };
        let mut state = volatile.state.lock().await;
        // A retry of a frame of contents already complete.
        if matches!(state.header, Header::Settled) {
            return Ok(());
        }
        let contents = match frame {
            StateFrame::Absent => None,
            StateFrame::Contents { first, last } => {
                let mut rows = match &state.header {
                    _ if first => Rows::new(),
                    Header::Receiving(rows) => rows.clone(),
                    _ => {
                        return Err(BridgeError::invalid(
                            "the producer's contents did not begin",
                        ))
                    }
                };
                if !request.envelope.is_empty() {
                    let part = self.contents_codec.decode(&request.envelope)?;
                    add_contents(&mut rows, part.changes().operations())?;
                }
                // Kept until the contents settle, so a retry of the last
                // frame completes them.
                state.header = Header::Receiving(rows.clone());
                if !last {
                    return Ok(());
                }
                Some(rows)
            }
        };
        let stream = self.contract.receiver_stream.clone();
        let changed = volatile.starting.update(|view| {
            let view = view.as_ref().ok_or_else(|| {
                BridgeError::new(ErrorCode::Closed, "bridge receiver is stopping")
            })?;
            match (&view.contents, &contents) {
                (Contents::Rows(held), Some(rows)) => {
                    let position = next_position(view.emitted)?;
                    difference(held, rows, stream.clone(), position)
                        .map_err(BridgeError::invalid_cause)?
                        .map(|changes| {
                            let mut output = changes.derive(
                                emission_id(&stream, position)
                                    .map_err(BridgeError::invalid_cause)?,
                                changes.changes().clone(),
                                SystemMetadata::new(stream.clone(), position),
                            );
                            GraphProducerProgress::annotate(
                                &mut output,
                                &volatile.identity,
                                position,
                            )
                            .map_err(BridgeError::invalid_cause)?;
                            Ok::<_, BridgeError>((position, output))
                        })
                        .transpose()
                }
                _ => Ok(None),
            }
        })?;
        let permit = changed
            .as_ref()
            .map(|_| reserve(&volatile.queue))
            .transpose()?;
        volatile.starting.update(|view| {
            let view = view.as_mut().ok_or_else(|| {
                BridgeError::new(ErrorCode::Closed, "bridge receiver is stopping")
            })?;
            view.contents = match contents {
                Some(rows) => Contents::Rows(rows),
                None => Contents::Absent,
            };
            if let (Some((position, output)), Some(permit)) = (changed, permit) {
                view.emitted = position;
                permit.send(OutputEnvelope {
                    execution_context: drasi_plugin_sdk::telemetry::ExecutionContext::current(),
                    port: PortId::output(),
                    envelope: output,
                });
            }
            Ok::<_, BridgeError>(())
        })?;
        state.header = Header::Settled;
        Ok(())
    }

    async fn control_connection(self: Arc<Self>, mut io: BoxIo, local: bool) -> Result<()> {
        let timeout = self.contract.limits.timeout();
        let request =
            deadline(timeout, read_message(&mut io, Lane::Control, CONTROL_BYTES)).await?;
        if let ControlRequest::Observe { contract } = request {
            return self.observe_connection(io, contract).await;
        }
        if local {
            let error = BridgeError::new(
                ErrorCode::Incompatible,
                "the receiver's own identity may only observe the link",
            );
            deadline(
                timeout,
                write_message(
                    &mut io,
                    Lane::Control,
                    &ControlResponse::Failure(error.clone()),
                    CONTROL_BYTES,
                ),
            )
            .await?;
            return Err(error);
        }
        let ControlRequest::Hello {
            contract,
            expected_session,
        } = request
        else {
            return Err(BridgeError::invalid(
                "control connection must negotiate before requests",
            ));
        };
        let welcome = deadline(timeout, self.hello(contract, expected_session)).await;
        let _connection = welcome.as_ref().ok().map(|welcome| {
            self.observations
                .connected_generation
                .store(welcome.generation, Ordering::Release);
            ConnectionObservation {
                observations: self.observations.clone(),
                generation: welcome.generation,
            }
        });
        let generation = welcome
            .as_ref()
            .map(|welcome| welcome.generation)
            .map_err(Clone::clone);
        let response = match welcome {
            Ok(welcome) => ControlResponse::Welcome(welcome),
            Err(error) => ControlResponse::Failure(error),
        };
        deadline(
            timeout,
            write_message(&mut io, Lane::Control, &response, CONTROL_BYTES),
        )
        .await?;
        let generation = generation?;
        let mut changes = self.generation.subscribe();
        loop {
            self.check_generation(generation)?;
            let request = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = changes.changed() => {
                    self.check_generation(generation)?;
                    continue;
                }
                request = read_message(&mut io, Lane::Control, CONTROL_BYTES) => request?,
            };
            let requested_generation = match &request {
                ControlRequest::Hello { .. } => generation,
                ControlRequest::Status { generation }
                | ControlRequest::ProducerStatus { generation, .. }
                | ControlRequest::Receipt { generation, .. } => *generation,
                _ => {
                    return Err(BridgeError::invalid(
                        "observer control requires a separate observing connection",
                    ))
                }
            };
            if requested_generation != generation {
                return Err(BridgeError::new(
                    ErrorCode::StaleGeneration,
                    "control request does not belong to this connection generation",
                ));
            }
            let response = match request {
                ControlRequest::Status { generation } => self
                    .check_generation(generation)
                    .map(|()| ControlResponse::Status(self.observations.snapshot())),
                ControlRequest::ProducerStatus {
                    generation,
                    session,
                } => deadline(timeout, self.producer_status(generation, &session))
                    .await
                    .map(ControlResponse::ProducerStatus),
                ControlRequest::Receipt {
                    generation,
                    session,
                    sequence,
                } => deadline(timeout, self.lookup(generation, &session, sequence))
                    .await
                    .map(ControlResponse::Receipt),
                ControlRequest::Hello { .. } => Err(BridgeError::invalid(
                    "duplicate handshake on control connection",
                )),
                _ => Err(BridgeError::invalid("unsupported sender control request")),
            }
            .unwrap_or_else(ControlResponse::Failure);
            deadline(
                timeout,
                write_message(&mut io, Lane::Control, &response, CONTROL_BYTES),
            )
            .await?;
        }
    }

    async fn observe_connection(&self, mut io: BoxIo, contract: LinkContract) -> Result<()> {
        let timeout = self.contract.limits.timeout();
        let response = match self.contract.check(&contract) {
            Ok(()) => ControlResponse::Observed {
                receiver_epoch: self.receiver_epoch,
            },
            Err(error) => ControlResponse::Failure(error),
        };
        deadline(
            timeout,
            write_message(&mut io, Lane::Control, &response, CONTROL_BYTES),
        )
        .await?;
        if matches!(response, ControlResponse::Failure(_)) {
            return Ok(());
        }
        loop {
            let request = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                request = deadline(timeout, read_message(&mut io, Lane::Control, CONTROL_BYTES)) => request?,
            };
            let response = match request {
                ControlRequest::Seal { receiver_epoch }
                    if receiver_epoch == self.receiver_epoch =>
                {
                    deadline(timeout, self.seal())
                        .await
                        .map(ControlResponse::Sealed)
                }
                ControlRequest::DrainStatus { cut } => deadline(timeout, self.drain_status(&cut))
                    .await
                    .map(ControlResponse::DrainStatus),
                ControlRequest::WaitDrained { cut } => {
                    let mut probe = [0u8; 1];
                    tokio::select! {
                        status = self.wait_drained(&cut, timeout / DRAIN_WAIT_DIVISOR) => {
                            status.map(ControlResponse::DrainStatus)
                        }
                        // The observer never writes while it awaits an answer:
                        // anything read here means it left.
                        _ = io.read(&mut probe) => return Ok(()),
                    }
                }
                ControlRequest::SealedCut => deadline(timeout, self.sealed_cut())
                    .await
                    .map(ControlResponse::SealedCut),
                _ => Err(BridgeError::new(
                    ErrorCode::StaleGeneration,
                    "observer request has another receiver lifetime or authority",
                )),
            }
            .unwrap_or_else(ControlResponse::Failure);
            deadline(
                timeout,
                write_message(&mut io, Lane::Control, &response, CONTROL_BYTES),
            )
            .await?;
        }
    }

    async fn data_connection(&self, mut io: BoxIo) -> Result<()> {
        let timeout = self.contract.limits.timeout();
        let hello: DataHello = deadline(
            timeout,
            read_message(&mut io, Lane::DataHello, CONTROL_BYTES),
        )
        .await?;
        let valid = async {
            self.check_generation(hello.generation)?;
            self.check_session(&hello.session).await?;
            if hello.version != PROTOCOL_VERSION || hello.contract != self.fingerprint {
                return Err(BridgeError::new(
                    ErrorCode::Incompatible,
                    "data connection contract differs",
                ));
            }
            Ok(())
        }
        .await;
        let response = match valid {
            Ok(()) => DataResponse::Ready {
                generation: hello.generation,
            },
            Err(error) => {
                deadline(
                    timeout,
                    write_message(
                        &mut io,
                        Lane::Receipt,
                        &DataResponse::Failure(error.clone()),
                        CONTROL_BYTES,
                    ),
                )
                .await?;
                return Err(error);
            }
        };
        deadline(
            timeout,
            write_message(&mut io, Lane::Receipt, &response, CONTROL_BYTES),
        )
        .await?;
        let mut changes = self.generation.subscribe();
        loop {
            let request: DataRequest = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.draining.cancelled() => return Ok(()),
                _ = changes.changed() => {
                    self.check_generation(hello.generation)?;
                    continue;
                }
                request = read_message(&mut io, Lane::Data, self.contract.limits.max_envelope_bytes + CONTROL_BYTES) => request?,
            };
            if request.generation != hello.generation || request.session != hello.session {
                return Err(BridgeError::new(
                    ErrorCode::StaleGeneration,
                    "data frame is not bound to its negotiated connection",
                ));
            }
            if let Some(frame) = request.state {
                let response = match deadline(timeout, self.admit_state(&request, frame)).await {
                    Ok(()) => DataResponse::State,
                    Err(error) => DataResponse::Failure(error),
                };
                self.check_generation(hello.generation)?;
                deadline(
                    timeout,
                    write_message(&mut io, Lane::Receipt, &response, CONTROL_BYTES),
                )
                .await?;
                continue;
            }
            self.observations.in_flight.store(true, Ordering::Release);
            let result = deadline(timeout, self.admit(&request)).await;
            if result.as_ref().is_err_and(|error| {
                matches!(
                    error.code,
                    ErrorCode::AcceptanceUnknown | ErrorCode::Storage
                )
            }) {
                self.observations
                    .unknown_sequence
                    .store(request.sequence, Ordering::Release);
            }
            self.observations.in_flight.store(false, Ordering::Release);
            self.check_generation(hello.generation)?;
            let response = result
                .map(DataResponse::Receipt)
                .unwrap_or_else(DataResponse::Failure);
            deadline(
                timeout,
                write_message(&mut io, Lane::Receipt, &response, CONTROL_BYTES),
            )
            .await?;
        }
    }

    pub async fn listen_control(self: Arc<Self>, mut listener: Listener) -> Result<()> {
        let mut connections = FuturesUnordered::new();
        let mut pacing = accept_pacing();
        loop {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.draining.cancelled() => return Ok(()),
                Some(_) = connections.next(), if !connections.is_empty() => {}
                connection = listener.accept(), if connections.len() < CONTROL_CONNECTION_SLOTS => {
                    match connection {
                        Ok((connection, local)) => {
                            pacing.succeeded();
                            connections.push(self.clone().control_connection(connection, local));
                        }
                        Err(_) => tokio::time::sleep(pacing.failed()).await,
                    }
                }
            }
        }
    }

    pub async fn listen_data(self: Arc<Self>, mut listener: Listener) -> Result<()> {
        let mut pacing = accept_pacing();
        loop {
            let connection = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.draining.cancelled() => return Ok(()),
                connection = listener.accept() => connection,
            };
            // The receiver's own observing identity never sends data.
            let Ok((connection, false)) = connection else {
                tokio::time::sleep(pacing.failed()).await;
                continue;
            };
            pacing.succeeded();
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.data_connection(connection) => {}
            }
        }
    }
}
