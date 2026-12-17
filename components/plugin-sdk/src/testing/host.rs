// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test doubles of the Host services a component may declare, and the binding
//! of exactly those a factory declares.
//!
//! Each double serves the service's own ABI table, so a component reads it
//! through the same `HostSourceProgress`, `HostAdmission`,
//! `ComponentStateService` and `CredentialService` it reads a Host's through.
//! [`TestHost`] holds one of each and binds a factory's declared services the
//! way a Host does: source progress from a [`SourceProgressView`] (by default
//! the source's own [`TestSourceProgress`]), admission that records what it
//! admits, component state kept in memory (shared with admission, as the Host
//! keeps an admitted source's state with its journal), on-demand and
//! activation credentials from fixed [`Credentials`], and a source built
//! through its bootstrap coordinator when it declares coordination.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::c_void,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use drasi_contracts::{
    component::state::{StateMutation, StateValue},
    sync::MutexExt,
    AdmissionReceipt, ChangeEnvelope, ComponentId, GraphProducerIdentity, ProducerSession,
    ProducerStatus, SourceProgressProvider, SourceProgressSnapshot, SourceProgressUpdates,
    SourceProgressView, StreamId,
};
use tokio::sync::watch;

use crate::{
    abi,
    providers::identity::{CredentialRequest, CredentialService, Credentials, IdentityProvider},
    services::admission::{AdmissionError, AdmissionErrorKind, AdmitRequest, ReceiptRequest},
    services::component_state::{StateFailure, StateFailureKind},
    services::progress::{self, ProgressIdentity},
    transport::{self, Failure},
    wire::{self, CreateRequest, Scope},
    ComponentStateService, HostAdmission, HostSourceProgress, ServiceBindings,
};

/// The instance every kit constructs its components in.
pub const INSTANCE: &str = "conformance-instance";
/// The graph every kit constructs its components in.
pub const GRAPH: &str = "conformance-graph";

/// The construction scope a Host gives a component of [`GRAPH`].
pub fn scope() -> Scope {
    Scope {
        instance_id: INSTANCE.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}

type Reply = Pin<Box<dyn Future<Output = Result<Vec<u8>, Failure>> + Send>>;

/// A double that answers coded requests, as the component state and
/// admission tables take them.
trait Responder: Send + Sync + 'static {
    fn respond(self: Arc<Self>, code: u32, input: Vec<u8>) -> Reply;
}

/// The `request` callback of a coded table whose context is an `Arc<T>`.
///
/// # Safety
///
/// `context` is the `Arc<T>` this side handed out with the table, and `out`
/// a writable operation slot; the ABI guarantees both for the call.
unsafe extern "C" fn coded_request<T: Responder>(
    context: *mut c_void,
    code: u32,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null test service handle or output"));
        }
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec();
        // SAFETY: the context is the `Arc` this side handed out with the table, alive until
        // its release; the clone owns a counted reference of its own.
        let responder = unsafe { transport::clone_arc::<T>(context) };
        let operation = transport::export_operation(responder.respond(code, input), None);
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

/// A source's port view kept by a test: what the graph would publish from
/// the source's subscribers' saved positions. Publish a new snapshot with
/// [`Self::publish`]; every subscription observes it.
pub struct TestSourceProgress {
    graph: String,
    owner: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl TestSourceProgress {
    /// The port view of `source` in `graph`: recovered, ready, admitting and
    /// bootstrapped, kept persistently, with no saved position and a
    /// subscriber holding the source's history.
    pub fn port_view(graph: &str, source: &ComponentId) -> Arc<Self> {
        Self::with_snapshot(
            graph,
            source,
            SourceProgressSnapshot {
                ready: true,
                admitting: true,
                recovered: true,
                bootstrap_complete: true,
                persistent: true,
                ..Default::default()
            },
        )
    }

    /// A port view of `source` in `graph` that starts at `snapshot`.
    pub fn with_snapshot(
        graph: &str,
        source: &ComponentId,
        snapshot: SourceProgressSnapshot,
    ) -> Arc<Self> {
        Arc::new(Self {
            graph: graph.into(),
            owner: source.clone(),
            state: watch::channel(Arc::new(snapshot)).0,
        })
    }

    /// The view a source reads.
    pub fn view(self: &Arc<Self>) -> SourceProgressView {
        SourceProgressView::new(self.clone())
    }

    /// Publishes a new snapshot.
    pub fn publish(&self, snapshot: SourceProgressSnapshot) {
        self.state.send_replace(Arc::new(snapshot));
    }

    /// The current snapshot.
    pub fn current(&self) -> Arc<SourceProgressSnapshot> {
        self.state.borrow().clone()
    }
}

impl SourceProgressProvider for TestSourceProgress {
    fn graph_id(&self) -> &str {
        &self.graph
    }
    fn component_id(&self) -> &ComponentId {
        &self.owner
    }
    fn snapshot(&self) -> anyhow::Result<Arc<SourceProgressSnapshot>> {
        Ok(self.current())
    }
    fn subscribe(&self) -> anyhow::Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.state.subscribe()))
    }
}

/// The source progress service a Host binds, serving `view` through the
/// progress table: a test-only [`HostSourceProgress`] over any view.
///
/// # Errors
///
/// Returns an error when the view's graph or owner is invalid.
pub fn host_source_progress(view: SourceProgressView) -> anyhow::Result<HostSourceProgress> {
    let producer = Arc::new(ProgressProducer(view));
    let table = abi::recovery::SourceProgress {
        header: abi::Header::new::<abi::recovery::SourceProgress>(),
        context: Arc::as_ptr(&producer) as *mut c_void,
        retain: Some(transport::retain_arc::<ProgressProducer>),
        release: Some(transport::release_arc::<ProgressProducer>),
        describe: Some(progress_describe),
        snapshot: Some(progress_snapshot),
        subscribe: Some(progress_subscribe),
    };
    // SAFETY: the table serves `producer`, which outlives this call, and its callbacks obey
    // the recovery contract; binding retains its own reference.
    unsafe { HostSourceProgress::from_borrowed(&table) }
}

struct ProgressProducer(SourceProgressView);

unsafe extern "C" fn progress_describe(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let view = &unsafe { transport::context_ref::<ProgressProducer>(context, "progress")? }.0;
        progress::encode(&ProgressIdentity {
            graph_id: view.graph_id().into(),
            component_id: view.component_id().clone(),
        })
        .map_err(Failure::from)
    })
}

unsafe extern "C" fn progress_snapshot(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let view = &unsafe { transport::context_ref::<ProgressProducer>(context, "progress")? }.0;
        progress::encode_snapshot(view.snapshot().map_err(Failure::from)?.as_ref())
            .map_err(Failure::from)
    })
}

/// One subscription: the view's own updates, observed by one waiter at a
/// time, as the SDK's single-owner subscription uses them.
struct ProgressUpdates {
    updates: tokio::sync::Mutex<Box<dyn SourceProgressUpdates>>,
    waiting: AtomicBool,
}

unsafe extern "C" fn progress_subscribe(
    context: *mut c_void,
    out: *mut abi::recovery::ProgressSubscription,
) -> abi::Status {
    transport::status_boundary(|| {
        if out.is_null() {
            return Err(Failure::protocol("null progress subscription output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let view = &unsafe { transport::context_ref::<ProgressProducer>(context, "progress")? }.0;
        let updates = Arc::new(ProgressUpdates {
            updates: tokio::sync::Mutex::new(view.subscribe().map_err(Failure::from)?),
            waiting: AtomicBool::new(false),
        });
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                abi::recovery::ProgressSubscription {
                    header: abi::Header::new::<abi::recovery::ProgressSubscription>(),
                    context: Arc::into_raw(updates) as *mut c_void,
                    release: Some(transport::release_arc::<ProgressUpdates>),
                    snapshot: Some(subscription_snapshot),
                    wait: Some(subscription_wait),
                },
            )
        }
    })
}

unsafe extern "C" fn subscription_snapshot(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let updates = unsafe { transport::context_ref::<ProgressUpdates>(context, "updates")? };
        let mut updates = updates
            .updates
            .try_lock()
            .map_err(|_| Failure::new(abi::status::BUSY, "a progress wait is active"))?;
        progress::encode_snapshot(updates.snapshot().map_err(Failure::from)?.as_ref())
            .map_err(Failure::from)
    })
}

struct WaitGuard(Arc<ProgressUpdates>);
impl Drop for WaitGuard {
    fn drop(&mut self) {
        self.0.waiting.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn subscription_wait(
    context: *mut c_void,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if out.is_null() {
            return Err(Failure::protocol("null progress wait output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let updates = unsafe { transport::context_ref::<ProgressUpdates>(context, "updates")? };
        updates
            .waiting
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Failure::new(abi::status::BUSY, "progress wait already active"))?;
        // SAFETY: the context is the `Arc` this side handed out with the table, alive until
        // its release; the clone owns a counted reference of its own.
        let guard = WaitGuard(unsafe { transport::clone_arc::<ProgressUpdates>(context) });
        let operation = transport::export_operation(
            async move {
                let mut updates = guard.0.updates.lock().await;
                updates.changed().await.map_err(|_| Failure::closed())?;
                Ok(Vec::new())
            },
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

/// Component state kept in memory: each commit applies all of its
/// mutations or none, within the bounds the SDK checks.
#[derive(Default)]
pub struct TestComponentState {
    values: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl TestComponentState {
    /// The committed values, by key.
    pub fn values(&self) -> BTreeMap<String, Vec<u8>> {
        self.values.lock_recover().clone()
    }

    fn apply(&self, mutations: Vec<StateMutation>) -> Result<(), StateFailure> {
        drasi_contracts::component::state::validate_mutations(&mutations).map_err(|refusal| {
            StateFailure {
                kind: StateFailureKind::Refused,
                message: refusal.to_string(),
                refusal: Some(refusal),
            }
        })?;
        let mut values = self.lock()?;
        for mutation in mutations {
            match mutation {
                StateMutation::Put { key, value } => {
                    values.insert(key, value);
                }
                StateMutation::Remove { key } => {
                    values.remove(&key);
                }
            }
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, Vec<u8>>>, StateFailure> {
        self.values
            .lock_checked("test component state")
            .map_err(|poisoned| StateFailure {
                kind: StateFailureKind::Failed,
                refusal: None,
                message: poisoned.to_string(),
            })
    }

    fn bind(self: &Arc<Self>) -> Result<ComponentStateService, Failure> {
        let table = abi::component_state::ComponentState {
            header: abi::Header::new::<abi::component_state::ComponentState>(),
            context: Arc::as_ptr(self) as *mut c_void,
            retain: Some(transport::retain_arc::<Self>),
            release: Some(transport::release_arc::<Self>),
            request: Some(coded_request::<Self>),
        };
        // SAFETY: the table serves `self`, which outlives this call, and its callbacks obey the
        // component state contract; binding retains its own reference.
        unsafe { ComponentStateService::from_borrowed(&table) }
    }
}

impl Responder for TestComponentState {
    fn respond(self: Arc<Self>, code: u32, input: Vec<u8>) -> Reply {
        Box::pin(async move {
            match code {
                abi::component_state::GET => {
                    let key: String = wire::decode(&input)?;
                    let result = self
                        .lock()
                        .map(|values| values.get(&key).cloned().map(StateValue));
                    Ok(wire::encode(&result)?)
                }
                abi::component_state::KEYS => {
                    let () = wire::decode(&input)?;
                    let result = self
                        .lock()
                        .map(|values| values.keys().cloned().collect::<Vec<_>>());
                    Ok(wire::encode(&result)?)
                }
                abi::component_state::COMMIT => {
                    let mutations: Vec<StateMutation> = wire::decode(&input)?;
                    Ok(wire::encode(&self.apply(mutations))?)
                }
                _ => Err(Failure::new(
                    abi::status::UNSUPPORTED,
                    "unknown component state request",
                )),
            }
        })
    }
}

#[derive(Default)]
struct Producer {
    epoch: u64,
    head: u64,
    receipts: BTreeMap<u64, (Vec<u8>, u64)>,
}

#[derive(Default)]
struct Journal {
    epoch: u64,
    position: u64,
    producers: HashMap<ComponentId, Producer>,
    admitted: Vec<ChangeEnvelope>,
}

/// Source admission that records every input it admits, with producer
/// sessions, consecutive sequences and receipts as the Host's journal keeps
/// them, and state mutations committed with their input.
pub struct TestAdmission {
    identity: GraphProducerIdentity,
    codec: Arc<drasi_contracts::BinaryEnvelopeCodec>,
    state: Arc<TestComponentState>,
    journal: Mutex<Journal>,
    admitted: watch::Sender<usize>,
    failures: Mutex<Vec<String>>,
}

impl TestAdmission {
    fn new(
        source: &ComponentId,
        stream: StreamId,
        state: Arc<TestComponentState>,
    ) -> anyhow::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            identity: GraphProducerIdentity::new(
                INSTANCE.into(),
                GRAPH.into(),
                source.clone(),
                stream,
                drasi_contracts::incarnation_clock().max(1),
                true,
            )?,
            codec: Arc::new(wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])?),
            state,
            journal: Mutex::default(),
            admitted: watch::channel(0).0,
            failures: Mutex::default(),
        }))
    }

    /// The inputs admitted so far, in order.
    pub fn admitted(&self) -> Vec<ChangeEnvelope> {
        self.journal.lock_recover().admitted.clone()
    }

    /// The failures the source reported.
    pub fn failures(&self) -> Vec<String> {
        self.failures.lock_recover().clone()
    }

    /// Waits until at least `count` inputs were admitted.
    pub(crate) async fn wait_for(&self, count: usize) -> anyhow::Result<()> {
        let mut admitted = self.admitted.subscribe();
        admitted.wait_for(|admitted| *admitted >= count).await?;
        Ok(())
    }

    fn bind(self: &Arc<Self>) -> Result<HostAdmission, Failure> {
        let table = abi::services::SourceAdmission {
            header: abi::Header::new::<abi::services::SourceAdmission>(),
            context: Arc::as_ptr(self) as *mut c_void,
            retain: Some(transport::retain_arc::<Self>),
            release: Some(transport::release_arc::<Self>),
            request: Some(coded_request::<Self>),
            report_failure: Some(admission_report_failure),
            describe: Some(admission_describe),
        };
        // SAFETY: the table serves `self`, which outlives this call, and its callbacks obey the
        // admission contract; binding retains its own reference.
        unsafe { HostAdmission::from_borrowed(&table, self.codec.clone()) }
    }

    fn session(&self, producer: &ComponentId, epoch: u64) -> ProducerSession {
        ProducerSession {
            incarnation: self.identity.incarnation(),
            producer: producer.clone(),
            epoch,
        }
    }

    fn refuse(kind: AdmissionErrorKind, message: impl Into<String>) -> AdmissionError {
        AdmissionError {
            kind,
            message: message.into(),
        }
    }

    fn producer<'a>(
        &self,
        journal: &'a mut Journal,
        session: &ProducerSession,
    ) -> Result<&'a mut Producer, AdmissionError> {
        journal
            .producers
            .get_mut(&session.producer)
            .filter(|producer| {
                producer.epoch == session.epoch
                    && session.incarnation == self.identity.incarnation()
            })
            .ok_or_else(|| {
                Self::refuse(
                    AdmissionErrorKind::SessionExpired,
                    "unknown producer session",
                )
            })
    }

    fn handle(&self, code: u32, input: &[u8]) -> Result<Vec<u8>, Failure> {
        use abi::services::admission::*;
        let mut journal = self
            .journal
            .lock_checked("test admission")
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?;
        match code {
            REGISTER => {
                let producer: ComponentId = wire::decode(input)?;
                let epoch = match journal.producers.get(&producer) {
                    Some(existing) => existing.epoch,
                    None => {
                        journal.epoch += 1;
                        let epoch = journal.epoch;
                        journal.producers.insert(
                            producer.clone(),
                            Producer {
                                epoch,
                                ..Producer::default()
                            },
                        );
                        epoch
                    }
                };
                let session: Result<_, AdmissionError> = Ok(self.session(&producer, epoch));
                Ok(wire::encode(&session)?)
            }
            RETIRE => {
                let session: ProducerSession = wire::decode(input)?;
                let result = self.producer(&mut journal, &session).map(|_| ());
                if result.is_ok() {
                    journal.producers.remove(&session.producer);
                }
                Ok(wire::encode(&result)?)
            }
            STATUS => {
                let session: ProducerSession = wire::decode(input)?;
                let result = self
                    .producer(&mut journal, &session)
                    .map(|producer| ProducerStatus {
                        session: session.clone(),
                        next_sequence: producer.head.checked_add(1),
                        earliest_receipt: producer.receipts.keys().next().copied(),
                    });
                Ok(wire::encode(&result)?)
            }
            RECEIPT => {
                let request: ReceiptRequest = wire::decode(input)?;
                let result = self
                    .producer(&mut journal, &request.session)
                    .and_then(|producer| {
                        if let Some((_, position)) = producer.receipts.get(&request.sequence) {
                            return Ok(Some(AdmissionReceipt {
                                session: request.session.clone(),
                                sequence: request.sequence,
                                position: *position,
                            }));
                        }
                        if producer.head.checked_add(1) == Some(request.sequence) {
                            return Ok(None);
                        }
                        Err(Self::refuse(
                            AdmissionErrorKind::Sequence,
                            "the sequence is neither retained nor next",
                        ))
                    });
                Ok(wire::encode(&result)?)
            }
            ADMIT => {
                let request: AdmitRequest<'_> = wire::decode(input)?;
                let result = self.admit(&mut journal, request);
                Ok(wire::encode(&result)?)
            }
            _ => Err(Failure::new(
                abi::status::UNSUPPORTED,
                "unknown admission request",
            )),
        }
    }

    fn admit(
        &self,
        journal: &mut Journal,
        request: AdmitRequest<'_>,
    ) -> Result<AdmissionReceipt, AdmissionError> {
        let payload = request.envelope.to_vec();
        let producer = self.producer(journal, &request.session)?;
        if let Some((admitted, position)) = producer.receipts.get(&request.sequence) {
            return if *admitted == payload {
                Ok(AdmissionReceipt {
                    session: request.session.clone(),
                    sequence: request.sequence,
                    position: *position,
                })
            } else {
                Err(Self::refuse(
                    AdmissionErrorKind::PayloadConflict,
                    "the sequence was admitted with another payload",
                ))
            };
        }
        if producer.head.checked_add(1) != Some(request.sequence) {
            return Err(Self::refuse(
                AdmissionErrorKind::Sequence,
                format!(
                    "expected sequence {:?}, received {}",
                    producer.head.checked_add(1),
                    request.sequence
                ),
            ));
        }
        let envelope = self
            .codec
            .decode(&payload)
            .map_err(|error| Self::refuse(AdmissionErrorKind::Invalid, error.to_string()))?;
        self.state
            .apply(request.state)
            .map_err(|failure| Self::refuse(AdmissionErrorKind::Invalid, failure.to_string()))?;
        journal.position += 1;
        let position = journal.position;
        let producer = self.producer(journal, &request.session)?;
        producer.head = request.sequence;
        producer
            .receipts
            .insert(request.sequence, (payload, position));
        journal.admitted.push(envelope);
        self.admitted.send_replace(journal.admitted.len());
        Ok(AdmissionReceipt {
            session: request.session,
            sequence: request.sequence,
            position,
        })
    }
}

impl Responder for TestAdmission {
    fn respond(self: Arc<Self>, code: u32, input: Vec<u8>) -> Reply {
        Box::pin(async move { self.handle(code, &input) })
    }
}

unsafe extern "C" fn admission_describe(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let admission = unsafe { transport::context_ref::<TestAdmission>(context, "admission")? };
        wire::encode(&admission.identity).map_err(Failure::from)
    })
}

unsafe extern "C" fn admission_report_failure(
    context: *mut c_void,
    input: abi::BorrowedBytes,
) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let admission = unsafe { transport::context_ref::<TestAdmission>(context, "admission")? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let reason = std::str::from_utf8(unsafe { transport::borrowed_bytes(input, 4096)? })
            .map_err(|error| Failure::protocol(error.to_string()))?;
        admission
            .failures
            .lock_checked("test admission")
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?
            .push(reason.into());
        Ok(())
    })
}

/// On-demand credentials: fixed credentials for every request, or the
/// answer of an identity provider.
enum TestCredentials {
    Fixed(Credentials),
    Identity(Arc<dyn IdentityProvider>),
}

unsafe extern "C" fn credentials_request(
    context: *mut c_void,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let credentials =
            unsafe { transport::context_ref::<TestCredentials>(context, "credentials")? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, abi::identity::MAX_REQUEST_BYTES)? };
        let request: CredentialRequest =
            crate::providers::identity::decode_request(input).map_err(Failure::from)?;
        let operation = match credentials {
            TestCredentials::Fixed(credentials) => {
                let reply = crate::providers::identity::encode_credentials(credentials)
                    .map_err(Failure::from)?;
                transport::export_operation(async move { Ok(reply) }, None)
            }
            TestCredentials::Identity(provider) => {
                let provider = provider.clone();
                transport::export_operation(
                    async move {
                        let credentials = provider
                            .get_credentials(&request)
                            .await
                            .map_err(crate::providers::ProviderError::into_failure)?;
                        crate::providers::identity::encode_credentials(&credentials)
                            .map_err(Failure::from)
                    },
                    None,
                )
            }
        };
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

fn bind_credentials(credentials: TestCredentials) -> Result<CredentialService, Failure> {
    let double = Arc::new(credentials);
    let table = abi::identity::HostCredentials {
        header: abi::Header::new::<abi::identity::HostCredentials>(),
        context: Arc::as_ptr(&double) as *mut c_void,
        retain: Some(transport::retain_arc::<TestCredentials>),
        release: Some(transport::release_arc::<TestCredentials>),
        request: Some(credentials_request),
    };
    // SAFETY: the table serves `double`, which outlives this call, and its callbacks obey the
    // credential contract; binding retains its own reference.
    unsafe { CredentialService::from_borrowed(&table) }
}

fn credential_service(credentials: &Credentials) -> Result<CredentialService, Failure> {
    bind_credentials(TestCredentials::Fixed(credentials.clone()))
}

/// An on-demand credential service whose requests `provider` answers, as a
/// Host's bound identity answers them: a provider error reaches the
/// component as the `CredentialError` of its reason. Bind it as
/// `ServiceBindings::credentials` to test a component's renewal against an
/// identity provider (for example the test identity provider).
///
/// # Errors
///
/// Returns an error when the service cannot be bound.
pub fn identity_credential_service(
    provider: Arc<dyn IdentityProvider>,
) -> anyhow::Result<CredentialService> {
    Ok(bind_credentials(TestCredentials::Identity(provider))?)
}

/// A Host service a definition may leave unbound although the factory
/// declares it: admission without an admission journal, component state
/// without a `state` store, credentials without an identity resource, and
/// coordination without a paired provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionalService {
    /// `source_admission`.
    SourceAdmission,
    /// `component_state`.
    ComponentState,
    /// `credentials` (on demand).
    Credentials,
    /// `activation_credentials`.
    ActivationCredentials,
    /// `bootstrap_coordination`: the Host builds a source's coordinator only
    /// when a paired provider is connected to its `bootstrap` input.
    BootstrapCoordination,
}

/// The Host services the kits bind, one double of each. By default every
/// service the factory declares is bound; [`Self::without`] leaves an
/// optional one unbound, as a definition that does not ask for it does.
pub struct TestHost {
    unbound: Vec<OptionalService>,
    progress: Option<SourceProgressView>,
    credentials: Credentials,
    state: Arc<TestComponentState>,
    admission: Mutex<Option<Arc<TestAdmission>>>,
}

impl Default for TestHost {
    fn default() -> Self {
        Self {
            unbound: Vec::new(),
            progress: None,
            credentials: Credentials::UsernamePassword {
                username: "conformance".into(),
                password: "conformance-secret".into(),
            },
            state: Arc::default(),
            admission: Mutex::default(),
        }
    }
}

impl TestHost {
    /// Leaves `service` unbound although the factory declares it.
    pub fn without(mut self, service: OptionalService) -> Self {
        self.unbound.push(service);
        self
    }

    pub(crate) fn binds(&self, declared: bool, service: OptionalService) -> bool {
        declared && !self.unbound.contains(&service)
    }

    /// Binds `view` as the source progress of every source constructed,
    /// instead of the source's own [`TestSourceProgress`].
    pub fn with_progress(mut self, view: SourceProgressView) -> Self {
        self.progress = Some(view);
        self
    }

    /// Hands out `credentials` for activation and on-demand requests.
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = credentials;
        self
    }

    /// The credentials handed out.
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }

    /// The component state shared by every component constructed.
    pub fn component_state(&self) -> &Arc<TestComponentState> {
        &self.state
    }

    /// The admission of the source constructed last, when it declares one.
    pub fn admission(&self) -> Option<Arc<TestAdmission>> {
        self.admission.lock_recover().clone()
    }

    /// The progress view a source of `id` reads.
    pub fn progress_view(&self, id: &ComponentId) -> SourceProgressView {
        self.progress
            .clone()
            .unwrap_or_else(|| TestSourceProgress::port_view(GRAPH, id).view())
    }

    /// Fills `request` and constructs exactly the services `metadata`
    /// declares: what the Host binds to one construction.
    pub(crate) fn bind(
        &self,
        metadata: &crate::FactoryMetadata,
        request: &mut CreateRequest,
    ) -> anyhow::Result<Bound> {
        let services = &metadata.capabilities.services;
        request.scope = Some(scope());
        let activation = self.binds(
            services.activation_credentials,
            OptionalService::ActivationCredentials,
        );
        request.activation_credentials_bound = activation;
        let mut bindings = ServiceBindings::none();
        if services.source_progress {
            bindings.source_progress = Some(host_source_progress(self.progress_view(&request.id))?);
        }
        if self.binds(services.component_state, OptionalService::ComponentState) {
            bindings.state = Some(self.state.bind()?);
        }
        if self.binds(services.credentials, OptionalService::Credentials) {
            bindings.credentials = Some(credential_service(&self.credentials)?);
        }
        let admission = if self.binds(services.source_admission, OptionalService::SourceAdmission) {
            let stream = request
                .configuration
                .get("stream")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("conformance");
            let admission =
                TestAdmission::new(&request.id, StreamId::try_new(stream)?, self.state.clone())?;
            bindings.admission = Some(admission.bind()?);
            Some(admission)
        } else {
            None
        };
        *self
            .admission
            .lock_checked("test host")
            .map_err(|poisoned| anyhow::anyhow!("{poisoned}"))? = admission.clone();
        Ok(Bound {
            bindings,
            admission,
            credentials: activation.then(|| self.credentials.clone()),
        })
    }
}

/// What [`TestHost::bind`] gives one construction.
pub(crate) struct Bound {
    pub(crate) bindings: ServiceBindings,
    pub(crate) admission: Option<Arc<TestAdmission>>,
    pub(crate) credentials: Option<Credentials>,
}
