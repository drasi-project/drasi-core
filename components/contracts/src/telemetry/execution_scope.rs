// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{ExecutionContext, Result, TelemetryScope, TraceContext};
use pin_project_lite::pin_project;
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

/// A local backend attachment of a context.
///
/// It is dropped before the next future is polled.
pub trait TraceContextGuard {}

/// Integrates execution contexts with a tracing backend.
///
/// The Host selects it; it installs no exporter, recorder or global state.
pub trait TraceContextAdapter: std::fmt::Debug + Send + Sync {
    /// Attaches `context` to the backend until the returned guard is dropped.
    fn enter(&self, context: &ExecutionContext) -> Box<dyn TraceContextGuard>;
    /// Returns the backend's current context.
    fn current_context(&self) -> ExecutionContext;
    /// Returns the context of a `tracing` span.
    fn span_context(&self, span: &tracing::Span) -> ExecutionContext;
    /// Sets a span's parent context.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when the backend
    /// cannot set the parent.
    fn set_parent(&self, span: &tracing::Span, parent: &ExecutionContext) -> Result<()>;
    /// Adds a link from a span to another context.
    ///
    /// # Errors
    ///
    /// Returns a [`TelemetryError`](super::TelemetryError) when the backend
    /// cannot add the link.
    fn add_link(&self, span: &tracing::Span, context: &TraceContext) -> Result<()>;

    /// Prepares a span's parent, links and sampling before context extraction
    /// or the first span entry.
    ///
    /// # Errors
    ///
    /// The default returns [`TelemetryError::Unsupported`](super::TelemetryError::Unsupported)
    /// for sampling other than `Always`, or the error of setting the parent or
    /// a link.
    fn prepare_operation(
        &self,
        span: &tracing::Span,
        parent: &ExecutionContext,
        links: &[TraceContext],
        sampling: super::RootSampling,
    ) -> Result<()> {
        if sampling != super::RootSampling::Always {
            return Err(super::TelemetryError::Unsupported(
                "configured operation root sampling",
            ));
        }
        self.set_parent(span, parent)?;
        for link in links {
            self.add_link(span, link)?;
        }
        Ok(())
    }
}

/// The receiver's host-assigned identity, independent of the sending trace.
#[derive(Debug, Clone)]
pub struct ComponentExecutionScope {
    /// The receiving component's telemetry scope.
    pub identity: TelemetryScope,
    /// The receiving component's generation.
    pub generation: u64,
}

/// The telemetry state work runs in: its context and attribution.
///
/// Local polling state; only its `ExecutionContext` belongs on a worker queue.
#[derive(Debug, Clone)]
pub struct ExecutionScope {
    context: ExecutionContext,
    component: Option<Arc<ComponentExecutionScope>>,
    adapter: Option<Arc<dyn TraceContextAdapter>>,
    dispatch: tracing::Dispatch,
    transport_required: bool,
    timing_transport: Option<Arc<dyn super::HandledBranchTransport>>,
    timing_lifetime: Option<super::TelemetryLifetime>,
    plugin_telemetry: Option<super::PluginTelemetry>,
    disabled_plugin_metrics: bool,
}

thread_local! {
    static CURRENT: RefCell<Option<ExecutionScope>> = const { RefCell::new(None) };
}

impl ExecutionScope {
    /// Returns a scope carrying `context`, using the current `tracing` dispatcher.
    pub fn new(context: ExecutionContext) -> Self {
        Self {
            context,
            component: None,
            adapter: None,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            transport_required: false,
            timing_transport: None,
            timing_lifetime: None,
            plugin_telemetry: None,
            disabled_plugin_metrics: false,
        }
    }

    /// Returns the scope attributed to a component and generation.
    pub fn with_component(mut self, identity: TelemetryScope, generation: u64) -> Self {
        self.component = Some(Arc::new(ComponentExecutionScope {
            identity,
            generation,
        }));
        self
    }

    /// Returns the scope with a handled-branch timing transport.
    pub fn with_timing_transport(
        mut self,
        transport: Option<Arc<dyn super::HandledBranchTransport>>,
    ) -> Self {
        self.timing_transport = transport;
        self
    }

    /// Returns the current scope's handled-branch timing transport, if any.
    pub fn current_timing_transport() -> Option<Arc<dyn super::HandledBranchTransport>> {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .and_then(|scope| scope.timing_transport.clone())
        })
    }

    /// Returns the scope with a timing lifetime.
    pub fn with_timing_lifetime(mut self, lifetime: Option<super::TelemetryLifetime>) -> Self {
        self.timing_lifetime = lifetime;
        self
    }

    /// Returns the current scope's timing lifetime, if any.
    pub fn current_timing_lifetime() -> Option<super::TelemetryLifetime> {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .and_then(|scope| scope.timing_lifetime.clone())
        })
    }

    /// Returns the scope with a plugin telemetry binding.
    pub fn with_plugin_telemetry(mut self, binding: Option<super::PluginTelemetry>) -> Self {
        self.plugin_telemetry = binding;
        self
    }
    /// Returns whether the scope has a plugin telemetry binding.
    pub fn has_plugin_telemetry(&self) -> bool {
        self.plugin_telemetry.is_some()
    }
    /// Returns the scope with plugin metrics disabled or enabled.
    pub fn with_disabled_plugin_metrics(mut self, disabled: bool) -> Self {
        self.disabled_plugin_metrics = disabled;
        self
    }
    /// Returns whether the current scope disables plugin metrics.
    pub fn plugin_metrics_disabled() -> bool {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .is_some_and(|scope| scope.disabled_plugin_metrics)
        })
    }

    /// Returns the current scope's plugin telemetry binding, if any.
    pub fn current_plugin_telemetry() -> Option<super::PluginTelemetry> {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .and_then(|scope| scope.plugin_telemetry.clone())
        })
    }

    /// Returns the current scope's supplied context, without consulting an
    /// adapter or the current `tracing` subscriber.
    pub fn supplied_context() -> ExecutionContext {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .map(|scope| scope.context.clone())
                .unwrap_or_default()
        })
    }

    /// Returns the scope recording with `dispatch`, for host work done on
    /// behalf of a statically linked plugin, which shares the host's
    /// `tracing` and records with its own dispatcher while it runs.
    pub fn with_dispatch(mut self, dispatch: tracing::Dispatch) -> Self {
        self.dispatch = dispatch;
        self
    }

    /// Returns the scope with a trace context adapter.
    pub fn with_adapter(mut self, adapter: Option<Arc<dyn TraceContextAdapter>>) -> Self {
        self.adapter = adapter;
        self
    }

    /// Returns a copy of the scope carrying another context.
    pub fn with_context(&self, context: ExecutionContext) -> Self {
        Self {
            context,
            ..self.clone()
        }
    }

    /// Returns a copy of the scope carrying the context of W3C trace headers,
    /// preserving the receiver's identity.
    pub fn with_w3c_headers(&self, traceparent: Option<&[u8]>, tracestate: Option<&[u8]>) -> Self {
        self.with_context(
            self.in_scope(|| ExecutionContext::from_w3c_headers(traceparent, tracestate)),
        )
    }

    /// Returns the context the scope carries.
    pub fn context(&self) -> &ExecutionContext {
        &self.context
    }

    /// Returns whether the scope has a trace context adapter.
    pub fn has_adapter(&self) -> bool {
        self.adapter.is_some()
    }

    /// Returns the scope with context transport required or not.
    pub fn with_required_transport(mut self, required: bool) -> Self {
        self.transport_required = required;
        self
    }

    /// Returns whether context transport is required.
    pub fn transport_required(&self) -> bool {
        self.transport_required
    }

    /// Captures the current scope and its portable context, before spawning.
    pub fn capture() -> Self {
        let current = CURRENT.with(|current| current.borrow().clone());
        match current {
            Some(scope) => {
                let context = scope.capture_context();
                scope.with_context(context)
            }
            None => Self::new(ExecutionContext::default()),
        }
    }

    /// Returns the scope for handling an input: the current scope when there
    /// is one, otherwise a new scope carrying the input's context.
    ///
    /// An existing operation scope, including an explicitly empty one, remains
    /// authoritative; direct component calls have no graph scope.
    pub fn for_input(context: &ExecutionContext) -> Self {
        if CURRENT.with(|current| current.borrow().is_some()) {
            Self::capture()
        } else {
            Self::new(context.clone())
        }
    }

    /// Returns the current scope's component attribution, if any.
    pub fn current_component() -> Option<Arc<ComponentExecutionScope>> {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .and_then(|scope| scope.component.clone())
        })
    }

    /// Returns the scope's context, with the adapter's current trace when it has
    /// one.
    pub fn capture_context(&self) -> ExecutionContext {
        self.adapter
            .as_ref()
            .map(|adapter| adapter.current_context())
            .filter(|context| context.trace().is_some())
            .map(|context| self.context.clone().with_trace_from(&context))
            .unwrap_or_else(|| self.context.clone())
    }

    /// Runs `work` inside the scope.
    ///
    /// Also suitable for `spawn_owned_blocking_worker`; the guard never escapes.
    pub fn in_scope<T>(&self, work: impl FnOnce() -> T) -> T {
        let _entered = self.enter();
        work()
    }

    /// Returns `future` wrapped so that every poll runs inside this scope.
    pub fn scope<F: Future>(&self, future: F) -> ScopedExecution<F> {
        ScopedExecution {
            scope: self.clone(),
            future: Some(future),
        }
    }

    fn enter(&self) -> EnteredScope {
        let dispatch = tracing::dispatcher::set_default(&self.dispatch);
        let previous = CURRENT.with(|current| current.replace(Some(self.clone())));
        let mut entered = EnteredScope {
            previous,
            backend: None,
            _dispatch: dispatch,
        };
        entered.backend = self
            .adapter
            .as_ref()
            .map(|adapter| adapter.enter(&self.context));
        entered
    }
}

impl ExecutionContext {
    /// Returns the current scope's portable context.
    pub fn current() -> Self {
        ExecutionScope::capture().context
    }
}

struct EnteredScope {
    previous: Option<ExecutionScope>,
    backend: Option<Box<dyn TraceContextGuard>>,
    _dispatch: tracing::dispatcher::DefaultGuard,
}

impl Drop for EnteredScope {
    fn drop(&mut self) {
        let backend = self.backend.take();
        CURRENT.with(|current| {
            current.replace(self.previous.take());
        });
        drop(backend);
    }
}

pin_project! {
    /// A future that runs every poll, and its drop, inside an
    /// [`ExecutionScope`].
    pub struct ScopedExecution<F> {
        scope: ExecutionScope,
        #[pin]
        future: Option<F>,
    }

    impl<F> PinnedDrop for ScopedExecution<F> {
        fn drop(this: Pin<&mut Self>) {
            let mut this = this.project();
            let _entered = this.scope.enter();
            this.future.set(None);
        }
    }
}

impl<F: Future> Future for ScopedExecution<F> {
    type Output = F::Output;

    // INVARIANT: scoped future
    #[allow(clippy::expect_used)]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let _entered = this.scope.enter();
        this.future.as_pin_mut().expect("scoped future").poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn context(id: u8) -> ExecutionContext {
        ExecutionContext::new(TraceContext::new([id; 16], [id; 8], 1, None).unwrap())
    }

    #[tokio::test]
    async fn incoming_w3c_scopes_clear_stale_context_and_isolate_requests() {
        let receiver = ExecutionScope::new(context(9));
        let parent = b"00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
        let incoming = receiver.with_w3c_headers(Some(parent), Some(b"vendor=value"));
        let empty = receiver.with_w3c_headers(None, None);
        let invalid = receiver.with_w3c_headers(Some(b"invalid"), None);
        let observe = |expected: ExecutionContext| async move {
            assert_eq!(ExecutionContext::current(), expected);
            tokio::task::yield_now().await;
            assert_eq!(ExecutionContext::current(), expected);
        };
        receiver
            .scope(async {
                tokio::join!(
                    incoming.scope(observe(incoming.context().clone())),
                    empty.scope(observe(ExecutionContext::default())),
                    invalid.scope(observe(ExecutionContext::default())),
                );
                assert_eq!(ExecutionContext::current(), context(9));
            })
            .await;
        assert!(ExecutionContext::current().is_empty());
    }

    async fn interleave() {
        let one = context(1);
        let two = context(2);
        let first = ExecutionScope::new(one.clone());
        let second = ExecutionScope::new(two.clone());
        let work = |expected: ExecutionContext| async move {
            assert_eq!(ExecutionContext::current(), expected);
            tokio::task::yield_now().await;
            assert_eq!(ExecutionContext::current(), expected);
            let worker_scope = ExecutionScope::capture();
            let worker = tokio::spawn(worker_scope.scope(async {
                tokio::task::yield_now().await;
                ExecutionContext::current()
            }));
            assert_eq!(worker.await.unwrap(), expected);
            let blocking_scope = ExecutionScope::capture();
            assert_eq!(
                tokio::task::spawn_blocking(move || {
                    blocking_scope.in_scope(ExecutionContext::current)
                })
                .await
                .unwrap(),
                expected
            );
            ExecutionScope::new(ExecutionContext::default())
                .scope(async {
                    assert!(ExecutionContext::current().is_empty());
                    tokio::task::yield_now().await;
                    assert!(ExecutionContext::current().is_empty());
                })
                .await;
            assert_eq!(ExecutionContext::current(), expected);
        };
        tokio::join!(first.scope(work(one)), second.scope(work(two)));
        assert!(ExecutionContext::current().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scoped_context_current_thread() {
        interleave().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scoped_context_multi_thread() {
        interleave().await;
    }

    #[tokio::test]
    async fn cancelled_future_is_dropped_in_its_scope_and_restores_the_caller() {
        struct ObserveDrop(Arc<Mutex<Option<ExecutionContext>>>);
        impl Drop for ObserveDrop {
            fn drop(&mut self) {
                *self.0.lock().unwrap() = Some(ExecutionContext::current());
            }
        }
        let observed = Arc::new(Mutex::new(None));
        let scope = ExecutionScope::new(context(3));
        let dropped = ObserveDrop(observed.clone());
        let mut future = Box::pin(scope.scope(async move {
            let _dropped = dropped;
            std::future::pending::<()>().await;
        }));
        assert!(futures::poll!(future.as_mut()).is_pending());
        assert!(ExecutionContext::current().is_empty());
        drop(future);
        assert_eq!(*observed.lock().unwrap(), Some(context(3)));
        assert!(ExecutionContext::current().is_empty());
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scope.in_scope(|| panic!("test unwind"));
        }));
        assert!(panic.is_err());
        assert!(ExecutionContext::current().is_empty());
    }

    #[test]
    fn adapter_panics_restore_the_previous_scope() {
        #[derive(Debug)]
        struct PanickingAdapter(bool);
        struct PanickingGuard;
        impl TraceContextGuard for PanickingGuard {}
        impl Drop for PanickingGuard {
            fn drop(&mut self) {
                panic!("test adapter detach");
            }
        }
        impl TraceContextAdapter for PanickingAdapter {
            fn enter(&self, _: &ExecutionContext) -> Box<dyn TraceContextGuard> {
                assert!(!self.0, "test adapter attach");
                Box::new(PanickingGuard)
            }
            fn current_context(&self) -> ExecutionContext {
                ExecutionContext::default()
            }
            fn span_context(&self, _: &tracing::Span) -> ExecutionContext {
                ExecutionContext::default()
            }
            fn set_parent(&self, _: &tracing::Span, _: &ExecutionContext) -> Result<()> {
                unreachable!()
            }
            fn add_link(&self, _: &tracing::Span, _: &TraceContext) -> Result<()> {
                unreachable!()
            }
        }
        ExecutionScope::new(context(1)).in_scope(|| {
            for attaching in [true, false] {
                let scope = ExecutionScope::new(context(2))
                    .with_adapter(Some(Arc::new(PanickingAdapter(attaching))));
                assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    scope.in_scope(|| ());
                }))
                .is_err());
                assert_eq!(ExecutionContext::current(), context(1));
            }
        });
        assert!(ExecutionContext::current().is_empty());
    }
}
