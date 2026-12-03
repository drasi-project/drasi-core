// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

pub(crate) mod logging;
pub(crate) mod timing;

use anyhow::Context as _;
use drasi_contracts::sync::{MutexExt, RwLockExt};
use drasi_lib::observability::*;
use drasi_plugin_abi::telemetry::{METRICS, SPANS};
use drasi_plugin_abi::{self as abi, telemetry::*};
use drasi_plugin_sdk::{
    __host::transport::{self, Failure},
    wire,
};
#[cfg(test)]
mod query_tests;
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, RwLock,
    },
    thread::ThreadId,
};

static NEXT_QUERY_BINDING: AtomicU64 = AtomicU64::new(1);
static OPEN_QUERY_OBSERVATIONS: AtomicUsize = AtomicUsize::new(0);

struct QuerySlot(Arc<AtomicUsize>);
impl Drop for QuerySlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
        OPEN_QUERY_OBSERVATIONS.fetch_sub(1, Ordering::AcqRel);
    }
}

struct QueryEntry {
    // Plugin processing work enters an observation's scope on a host runtime
    // thread while its initiating query is polled on another. Scopes share it;
    // finish is exclusive.
    observation: RwLock<Option<Box<dyn QueryObservation>>>,
    /// A thread inside the scope cannot nest it again.
    threads: Mutex<Vec<ThreadId>>,
    diagnostics: TelemetryDiagnostics,
    _slot: QuerySlot,
}

/// The calling thread is inside the entry's scope until this is dropped.
struct EnteredThread<'a>(&'a QueryEntry);

impl<'a> EnteredThread<'a> {
    fn enter(entry: &'a QueryEntry) -> drasi_lib::observability::Result<Self> {
        let thread = std::thread::current().id();
        let mut threads = entry.threads.lock_checked("telemetry threads")?;
        if threads.contains(&thread) {
            return Err(TelemetryError::Invalid("query observation is busy".into()));
        }
        threads.push(thread);
        Ok(Self(entry))
    }
}

impl Drop for EnteredThread<'_> {
    fn drop(&mut self) {
        let thread = std::thread::current().id();
        let mut threads = self.0.threads.lock_recover();
        if let Some(index) = threads.iter().position(|entered| *entered == thread) {
            threads.swap_remove(index);
        }
    }
}

impl Drop for QueryEntry {
    fn drop(&mut self) {
        let observation = self
            .observation
            .get_mut()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(mut observation) = observation.take() {
            if let Err(error) = observation.finish(QueryObservationResult {
                outcome: QueryObservationOutcome::Cancelled,
                result_count: None,
            }) {
                self.diagnostics.record(TelemetryLoss::Invalid);
                log::error!("Cancelling abandoned query observation: {error}");
            }
        }
    }
}

#[derive(Default)]
struct Queries {
    next: u64,
    entries: BTreeMap<u64, Arc<QueryEntry>>,
}

struct BindingState {
    backend: drasi_lib::observability::PluginTelemetry,
    lifetime: TelemetryLifetime,
    query_owner: [u8; 16],
    queries: Mutex<Queries>,
    query_count: Arc<AtomicUsize>,
    processing_context: Mutex<Option<ExecutionContext>>,
    /// The host's tracing dispatcher when the binding was created. A
    /// statically linked plugin shares the host's `tracing` and records with
    /// its own capture dispatcher while it runs, so host callbacks restore
    /// this one before recording host spans.
    dispatch: tracing::Dispatch,
}

impl BindingState {
    fn traced<T>(&self, work: impl FnOnce() -> T) -> T {
        if drasi_plugin_sdk::__host::telemetry_bridge::plugin_spans_captured() {
            tracing::dispatcher::with_default(&self.dispatch, work)
        } else {
            work()
        }
    }
}

pub(super) struct PluginTelemetryBinding {
    state: Arc<BindingState>,
    extension: abi::telemetry::PluginTelemetry,
    config: PluginTelemetryConfig,
    capabilities: u32,
    query: Option<abi::telemetry::PluginTelemetry>,
}

impl Drop for PluginTelemetryBinding {
    fn drop(&mut self) {
        if let Err(error) = self.state.lifetime.revoke(|| {}) {
            log::error!("Revoking telemetry callbacks: {error}");
        }
        match self.state.queries.lock() {
            Ok(mut queries) => {
                let entries = std::mem::take(&mut queries.entries);
                drop(queries);
                drop(entries);
            }
            Err(error) => {
                self.state
                    .backend
                    .diagnostics()
                    .record(TelemetryLoss::Invalid);
                let mut queries = error.into_inner();
                let entries = std::mem::take(&mut queries.entries);
                drop(queries);
                drop(entries);
            }
        }
        if let Err(error) = self.state.backend.retire() {
            log::error!("Retiring telemetry instruments: {error}");
        }
    }
}

impl PluginTelemetryBinding {
    pub(super) fn capture(
        extension: Option<abi::telemetry::PluginTelemetry>,
        kind: &str,
    ) -> anyhow::Result<Option<Self>> {
        Self::capture_with_query(extension, None, kind, false)
    }

    pub(super) fn capture_query(
        extension: Option<abi::telemetry::PluginTelemetry>,
        query: Option<abi::telemetry::PluginTelemetry>,
        kind: &str,
    ) -> anyhow::Result<Option<Self>> {
        Self::capture_with_query(extension, query, kind, true)
    }

    fn capture_with_query(
        extension: Option<abi::telemetry::PluginTelemetry>,
        query: Option<abi::telemetry::PluginTelemetry>,
        kind: &str,
        inspect_query: bool,
    ) -> anyhow::Result<Option<Self>> {
        let Some(parent) = ExecutionScope::current_plugin_telemetry() else {
            return Ok(None);
        };
        let kind: String = kind
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                    ch.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let backend = parent.for_plugin(&kind)?;
        let is_query = inspect_query
            && backend.config().scope.semantic_kind()
                == Some(drasi_lib::graph::ComponentSemanticKind::Query);
        if is_query && (query.is_none() || extension.is_none()) {
            if backend.config().plugin_query_observations_required {
                return Err(TelemetryError::Unsupported("required query observations").into());
            }
            if backend.config().tracing || backend.config().metrics {
                backend.diagnostics().record(TelemetryLoss::Capture);
                log::warn!("Query observations unavailable for {kind}; the plugin telemetry table and a host query backend are required");
            }
        }
        let query = query.filter(|_| is_query && backend.supports_query_observations());
        let Some(extension) = extension else {
            if backend.config().plugin_metrics_required {
                return Err(TelemetryError::Unsupported("required metric callbacks").into());
            }
            if backend.config().tracing
                || backend.config().metrics
                || backend.config().log_directives != "off"
            {
                log::warn!("Plugin {kind} has no shared telemetry extension; internal spans/logs/metrics are unavailable");
            }
            return Ok(None);
        };
        if backend.config().plugin_metrics_required && extension.capabilities & METRICS == 0 {
            return Err(TelemetryError::Unsupported("required metric callbacks").into());
        }
        let mut config = backend.config().clone();
        config.plugin_query_observations_required &= query.is_some();
        let capabilities = extension.capabilities
            & (CONTEXT
                | LOGS
                | METRICS
                | if backend.has_span_collector() {
                    SPANS
                } else {
                    0
                });
        if config.tracing && capabilities & SPANS == 0 {
            log::warn!("Internal span collection unavailable for {kind}; supply a host span collector and a span-capable plugin");
            config.tracing = false;
        }
        if config.metrics && capabilities & METRICS == 0 {
            log::warn!("Metric collection unavailable for {kind}");
            config.metrics = false;
        }
        if config.log_directives != "off" && capabilities & LOGS == 0 {
            log::warn!("Log collection unavailable for {kind}");
            config.log_directives = "off".into();
        }
        config.validate()?;
        let owner = NEXT_QUERY_BINDING
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| TelemetryError::Capacity("query binding identities"))?;
        let mut query_owner = [0; 16];
        query_owner[..8].copy_from_slice(&owner.to_le_bytes());
        query_owner[8..].copy_from_slice(&config.generation.to_le_bytes());
        Ok(Some(Self {
            state: Arc::new(BindingState {
                backend,
                lifetime: Default::default(),
                query_owner,
                queries: Default::default(),
                query_count: Default::default(),
                processing_context: Default::default(),
                dispatch: tracing::dispatcher::get_default(Clone::clone),
            }),
            extension,
            config,
            capabilities,
            query,
        }))
    }

    pub(super) fn query_observations_active(&self) -> bool {
        self.query.is_some()
    }

    pub(super) fn reset_processing_context(&self) -> anyhow::Result<()> {
        *self
            .state
            .processing_context
            .lock_checked("telemetry processing context")? = None;
        Ok(())
    }

    pub(super) fn processing_context(&self) -> Option<ExecutionContext> {
        self.query.map(|_| {
            self.state
                .processing_context
                .lock()
                .ok()
                .and_then(|context| context.clone())
                .unwrap_or_default()
        })
    }

    fn query_table(&self) -> HostQueryTelemetry {
        HostQueryTelemetry {
            header: abi::Header::new::<HostQueryTelemetry>(),
            context: Arc::as_ptr(&self.state).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            begin: Some(begin_query),
            in_scope: Some(query_scope),
            finish: Some(finish_query),
            event: Some(query_event),
        }
    }

    fn table(&self) -> HostTelemetry {
        HostTelemetry {
            header: abi::Header::new::<HostTelemetry>(),
            capabilities: self.capabilities,
            context: Arc::as_ptr(&self.state).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            submit_span: Some(submit_span),
            submit_log: Some(submit_log),
            register_metric: Some(register_metric),
            update_metric: Some(update_metric),
            sample_root: Some(sample_root),
        }
    }

    pub(super) fn scope<T, F: FnOnce() -> anyhow::Result<T>>(&self, work: F) -> anyhow::Result<T> {
        struct Call<F, T> {
            work: Option<F>,
            result: Option<anyhow::Result<T>>,
        }
        unsafe extern "C" fn invoke<F: FnOnce() -> anyhow::Result<T>, T>(
            state: *mut c_void,
        ) -> abi::Status {
            transport::status_boundary(|| {
                // SAFETY: the pointer is the state this side handed out with its table; the ABI
                // keeps it alive until the release callback, and null is refused.
                let state = unsafe { &mut *state.cast::<Call<F, T>>() };
                let work = state.work.take().ok_or_else(|| {
                    Failure::protocol("telemetry construction callback invoked twice")
                })?;
                let result = work();
                let failed = result.is_err();
                state.result = Some(result);
                if failed {
                    return Err(Failure::failed("host retains scoped construction error"));
                }
                Ok(())
            })
        }
        let mut call = Call {
            work: Some(work),
            result: None,
        };
        let frame = encode_telemetry(
            &PluginTelemetryScope {
                config: self.config.clone(),
                context: ExecutionContext::current().trace().cloned(),
            },
            MAX_TELEMETRY_RECORD_BYTES,
        )?;
        let table = self.table();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let outcome = unsafe {
            let state = (&mut call as *mut Call<F, T>).cast();
            if let Some(query) = self.query {
                transport::take_status(query
                    .with_query_scope
                    .context("plugin callback table lacks an entry it was validated to have")?(
                    &table,
                    &self.query_table(),
                    abi::BorrowedBytes::new(&frame),
                    invoke::<F, T>,
                    state,
                ))
            } else {
                transport::take_status(self
                    .extension
                    .with_scope
                    .context("plugin callback table lacks an entry it was validated to have")?(
                    &table,
                    abi::BorrowedBytes::new(&frame),
                    invoke::<F, T>,
                    state,
                ))
            }
        };
        match call.result {
            Some(Err(error)) => Err(error),
            Some(Ok(value)) => {
                outcome?;
                Ok(value)
            }
            None => {
                outcome?;
                anyhow::bail!("telemetry scope did not invoke construction")
            }
        }
    }
}

pub(super) fn scope<T>(
    binding: Option<&PluginTelemetryBinding>,
    work: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    match binding {
        Some(binding) => binding.scope(work),
        None => work(),
    }
}

fn query_failure(state: &BindingState, error: TelemetryError) -> Failure {
    state.backend.diagnostics().record(match &error {
        TelemetryError::Capacity(_) => TelemetryLoss::Full,
        TelemetryError::Retired => TelemetryLoss::Closed,
        _ => TelemetryLoss::Invalid,
    });
    Failure::from(anyhow::Error::from(error))
}

fn query_record<T: TelemetryRecord + serde::de::DeserializeOwned>(
    state: &BindingState,
    bytes: abi::BorrowedBytes,
) -> drasi_lib::observability::Result<T> {
    let bytes =
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        unsafe { transport::borrowed_bytes(bytes, state.backend.config().limits.record_bytes) }
            .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
    decode_telemetry(bytes, state.backend.config().limits.record_bytes)
}

fn query_entry(
    state: &BindingState,
    token: QueryToken,
) -> drasi_lib::observability::Result<Arc<QueryEntry>> {
    if token.owner != state.query_owner || token.lease == 0 {
        return Err(TelemetryError::Invalid(
            "foreign query observation token".into(),
        ));
    }
    state
        .queries
        .lock_checked("telemetry queries")?
        .entries
        .get(&token.lease)
        .cloned()
        .ok_or_else(|| TelemetryError::Invalid("stale query observation token".into()))
}

unsafe extern "C" fn begin_query(context: *mut c_void, bytes: abi::BorrowedBytes) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let result = state.traced(|| {
            state.lifetime.with_active(|| {
                let request: QueryObservationRequest = query_record(state, bytes)?;
                state
                    .query_count
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                        (value < state.backend.config().limits.open_spans).then_some(value + 1)
                    })
                    .map_err(|_| TelemetryError::Capacity("query observations"))?;
                OPEN_QUERY_OBSERVATIONS
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                        (value < MAX_PLUGIN_OPEN_SPANS).then_some(value + 1)
                    })
                    .map_err(|_| {
                        state.query_count.fetch_sub(1, Ordering::AcqRel);
                        TelemetryError::Capacity("query observations")
                    })?;
                let slot = QuerySlot(state.query_count.clone());
                let Some(observation) = state.backend.begin_query_observation(&request)? else {
                    return wire::encode(
                        &Option::<drasi_plugin_sdk::__host::query_transport::QueryBeginReply>::None,
                    )
                    .map_err(|error| TelemetryError::Invalid(error.to_string()));
                };
                let entry = Arc::new(QueryEntry {
                    observation: RwLock::new(Some(observation)),
                    threads: Mutex::new(Vec::new()),
                    diagnostics: state.backend.diagnostics().clone(),
                    _slot: slot,
                });
                let context = entry
                    .observation
                    .read_checked("telemetry observation")?
                    .as_ref()
                    .ok_or(TelemetryError::Retired)?
                    .context();
                // The plugin only parents spans from this trace-only V1 encoding; the host
                // keeps the full context, including handled-branch timing, for outputs.
                let encoded_context = context.clone().without_handled_branch().encode()?;
                let mut queries = state.queries.lock_checked("telemetry queries")?;
                queries.next = queries
                    .next
                    .checked_add(1)
                    .ok_or(TelemetryError::Capacity("query observation identities"))?;
                let token = QueryToken {
                    owner: state.query_owner,
                    lease: queries.next,
                };
                let reply = wire::encode(&Some(
                    drasi_plugin_sdk::__host::query_transport::QueryBeginReply {
                        owner: token.owner,
                        lease: token.lease,
                        context: encoded_context,
                    },
                ))
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
                let mut processing = state
                    .processing_context
                    .lock_checked("telemetry processing context")?;
                if matches!(
                    request.kind,
                    QueryObservationKind::Bootstrap
                        | QueryObservationKind::FutureQueue
                        | QueryObservationKind::OutputReplay
                ) || (request.kind == QueryObservationKind::Evaluate && processing.is_none())
                {
                    *processing = Some(context);
                }
                queries.entries.insert(token.lease, entry);
                Ok(reply)
            })
        });
        result.map_err(|error| query_failure(state, error))
    })
}

unsafe extern "C" fn query_scope(
    context: *mut c_void,
    token: QueryToken,
    call: ScopedCall,
    callback_state: *mut c_void,
) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let entry = state
            .lifetime
            .with_active(|| query_entry(state, token))
            .map_err(|error| query_failure(state, error))?;
        // The plugin's callback keeps the dispatcher it was called with.
        let caller = tracing::dispatcher::get_default(Clone::clone);
        // A foreign callback can re-enter this binding; never keep the
        // revocation read gate across it when a retiring writer may be queued.
        state
            .traced(|| {
                if !state.lifetime.is_active()? {
                    return Err(TelemetryError::Retired);
                }
                let _entered = EnteredThread::enter(&entry)?;
                let observation = entry
                    .observation
                    .try_read()
                    .map_err(|_| TelemetryError::Invalid("query observation is busy".into()))?;
                let observation = observation.as_ref().ok_or(TelemetryError::Retired)?;
                let mut called = false;
                let mut result = Ok(());
                observation.in_scope(&mut || {
                    if called {
                        result = Err(TelemetryError::Invalid(
                            "query observation callback invoked twice".into(),
                        ));
                        return;
                    }
                    called = true;
                    // SAFETY: the callback table was validated when it was bound and its
                    // context stays retained until release; the call follows the callback's ABI
                    // contract.
                    result = tracing::dispatcher::with_default(&caller, || unsafe {
                        transport::take_status(call(callback_state))
                    })
                    .map_err(|error| TelemetryError::Invalid(error.to_string()));
                })?;
                if !called {
                    return Err(TelemetryError::Invalid(
                        "query observation callback not invoked".into(),
                    ));
                }
                result
            })
            .map_err(|error| query_failure(state, error))
    })
}

unsafe extern "C" fn finish_query(
    context: *mut c_void,
    token: QueryToken,
    bytes: abi::BorrowedBytes,
) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        state
            .traced(|| {
                state.lifetime.with_active(|| {
                    let result: QueryObservationResult = query_record(state, bytes)?;
                    let entry = query_entry(state, token)?;
                    let mut queries = state.queries.lock_checked("telemetry queries")?;
                    if !queries
                        .entries
                        .get(&token.lease)
                        .is_some_and(|value| Arc::ptr_eq(value, &entry))
                    {
                        return Err(TelemetryError::Invalid(
                            "stale query observation token".into(),
                        ));
                    }
                    queries.entries.remove(&token.lease);
                    drop(queries);
                    let mut observation = entry.observation.try_write().map_err(|_| {
                        TelemetryError::Invalid(
                            "query observation is busy; cancellation is pending".into(),
                        )
                    })?;
                    let mut observation = observation.take().ok_or(TelemetryError::Retired)?;
                    observation.finish(result)
                })
            })
            .map_err(|error| query_failure(state, error))
    })
}

unsafe extern "C" fn query_event(context: *mut c_void, bytes: abi::BorrowedBytes) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        state
            .traced(|| {
                state.lifetime.with_active(|| {
                    state
                        .backend
                        .query_observation_event(query_record(state, bytes)?)
                })
            })
            .map_err(|error| query_failure(state, error))
    })
}

unsafe fn state<'a>(context: *mut c_void) -> std::result::Result<&'a BindingState, Failure> {
    if context.is_null() {
        return Err(Failure::protocol("null telemetry binding"));
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    Ok(unsafe { &*context.cast::<BindingState>() })
}
unsafe extern "C" fn retain(context: *mut c_void) {
    transport::drop_boundary(|| {
        if context.is_null() {
            log::error!("Retaining null telemetry binding");
        } else {
            // SAFETY: the context is an `Arc` this side leaked when it handed out the table;
            // the ABI pairs every retain with one release.
            unsafe { Arc::increment_strong_count(context.cast::<BindingState>()) };
        }
    });
}
unsafe extern "C" fn release(context: *mut c_void) {
    transport::drop_boundary(|| {
        if context.is_null() {
            log::error!("Releasing null telemetry binding");
        } else {
            // SAFETY: the context is an `Arc` this side leaked when it handed out the table;
            // the ABI pairs every retain with one release.
            unsafe { Arc::decrement_strong_count(context.cast::<BindingState>()) };
        }
    });
}

fn submission(context: *mut c_void, bytes: abi::BorrowedBytes, span: bool) -> u32 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let value = state.traced(|| {
            state.lifetime.with_active(|| {
                // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this
                // call; `borrowed_bytes` enforces the size bound.
                let bytes = unsafe {
                    transport::borrowed_bytes(bytes, state.backend.config().limits.record_bytes)
                }
                .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
                if span {
                    Ok(state.backend.submit_encoded_span(bytes))
                } else {
                    let record = decode_telemetry::<TelemetryLogRecord>(
                        bytes,
                        state.backend.config().limits.record_bytes,
                    )?;
                    Ok(state.backend.submit_log(&record))
                }
            })
        });
        if value.is_err() {
            state.backend.diagnostics().record(TelemetryLoss::Invalid);
        }
        Ok::<_, Failure>(value.unwrap_or(TelemetrySubmission::Invalid))
    }));
    match result {
        Ok(Ok(outcome)) => outcome as u32,
        Ok(Err(error)) => {
            log::error!("Invalid telemetry callback: {error}");
            TelemetrySubmission::Invalid as u32
        }
        Err(_) => {
            // SAFETY: the pointer is the state this side handed out with its table; the ABI
            // keeps it alive until the release callback, and null is refused.
            if let Ok(state) = unsafe { state(context) } {
                state.backend.diagnostics().record(TelemetryLoss::Invalid);
            }
            log::error!("Telemetry submission callback panicked");
            TelemetrySubmission::Invalid as u32
        }
    }
}
unsafe extern "C" fn submit_span(context: *mut c_void, bytes: abi::BorrowedBytes) -> u32 {
    submission(context, bytes, true)
}
unsafe extern "C" fn submit_log(context: *mut c_void, bytes: abi::BorrowedBytes) -> u32 {
    submission(context, bytes, false)
}

unsafe extern "C" fn register_metric(
    context: *mut c_void,
    bytes: abi::BorrowedBytes,
) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let result = state.lifetime.with_active(|| {
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            let bytes = unsafe {
                transport::borrowed_bytes(bytes, state.backend.config().limits.record_bytes)
            }
            .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
            let request = decode_telemetry::<PluginMetricRegistration>(
                bytes,
                state.backend.config().limits.record_bytes,
            )?;
            state.backend.register_metric_handle(&request)
        });
        if result.is_err() {
            state.backend.diagnostics().record(TelemetryLoss::Metric);
        }
        wire::encode(&result.map_err(anyhow::Error::from)?).map_err(Failure::from)
    })
}
unsafe extern "C" fn update_metric(context: *mut c_void, bytes: abi::BorrowedBytes) -> abi::Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let result = state.lifetime.with_active(|| {
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            let bytes = unsafe {
                transport::borrowed_bytes(bytes, state.backend.config().limits.record_bytes)
            }
            .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
            let update = decode_telemetry::<PluginMetricUpdate>(
                bytes,
                state.backend.config().limits.record_bytes,
            )?;
            state.backend.update_metric(update)
        });
        if result.is_err() {
            state.backend.diagnostics().record(TelemetryLoss::Metric);
        }
        result.map_err(|error| Failure::from(anyhow::Error::from(error)))
    })
}
unsafe extern "C" fn sample_root(context: *mut c_void, bytes: abi::BorrowedBytes) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state(context)? };
        let result = state.lifetime.with_active(|| {
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            let bytes = unsafe {
                transport::borrowed_bytes(bytes, state.backend.config().limits.record_bytes)
            }
            .map_err(|error| TelemetryError::Invalid(error.to_string()))?;
            let request = decode_telemetry::<RootSpanRequest>(
                bytes,
                state.backend.config().limits.record_bytes,
            )?;
            let decision = state.backend.sample_root(&request)?;
            encode_telemetry(&decision, state.backend.config().limits.record_bytes)
        });
        if result.is_err() {
            state.backend.diagnostics().record(TelemetryLoss::Invalid);
        }
        result.map_err(|error| Failure::from(anyhow::Error::from(error)))
    })
}
