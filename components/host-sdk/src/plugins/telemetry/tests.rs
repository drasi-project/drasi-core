// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_lib::graph::*;
use drasi_plugin_sdk as sdk;
use drasi_plugin_sdk::{__host::query_transport::QueryBeginReply, query_telemetry::QueryTelemetry};
use std::task::Poll;

unsafe extern "C" fn unused(
    _: *mut c_void,
    _: u32,
    _: abi::BorrowedBytes,
    _: *const abi::Transaction,
    _: *mut abi::OperationHandle,
) -> abi::Status {
    abi::Status::ok()
}

unsafe extern "C" fn supports_factory(_: *mut c_void, out: *mut u32) -> abi::Status {
    transport::status_boundary(|| unsafe { transport::write_out(out, 1) })
}

/// The telemetry table bound as both the shared and the query telemetry.
fn extensions() -> (
    abi::telemetry::PluginTelemetry,
    abi::telemetry::PluginTelemetry,
) {
    let table = abi::telemetry::PluginTelemetry {
        header: abi::Header::new::<abi::telemetry::PluginTelemetry>(),
        capabilities: ALL | HANDLED_TIMING | QUERY_OBSERVATIONS,
        begin: Some(unused),
        begin_delivery_reaction: Some(unused),
        with_scope: Some(drasi_plugin_sdk::__host::telemetry_bridge::with_scope),
        begin_timing: Some(unused_timing),
        supports_query_factory: Some(supports_factory),
        with_query_scope: Some(drasi_plugin_sdk::__host::telemetry_bridge::with_query_scope),
    };
    (table, table)
}

unsafe extern "C" fn unused_timing(
    _: *mut c_void,
    _: u32,
    _: abi::BorrowedBytes,
    _: *const abi::Transaction,
    _: *const HostTiming,
    _: *mut abi::OperationHandle,
) -> abi::Status {
    abi::Status::ok()
}

fn setup(required: bool) -> anyhow::Result<(Graph, ExecutionScope)> {
    let mut settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
    if required {
        settings = settings.require_plugin_query_observations();
    }
    setup_settings(settings)
}

fn setup_settings(settings: TelemetrySettings) -> anyhow::Result<(Graph, ExecutionScope)> {
    let graph = Graph::builder("query-transport")
        .with_telemetry(
            TelemetryOptions::new(settings)
                .with_instance_id("query-transport")
                .with_metric_context(MetricRegistrationContext::new(
                    Arc::new(metrics::NoopRecorder),
                    Default::default(),
                )?),
        )
        .build()?;
    let binding = graph.telemetry().plugin_binding(
        TelemetryScope::graph("query-transport", "query-transport")?
            .component(
                ComponentId::try_new("d5bd71eb-52ae-4abb-a435-f707c5376509")?,
                ComponentRole::ContinuousModel,
            )
            .with_continuous_query(),
        7,
        "query",
        None,
    )?;
    let scope = ExecutionScope::new(Default::default())
        .with_component(binding.config().scope.clone(), 7)
        .with_plugin_telemetry(Some(binding));
    Ok((graph, scope))
}

#[test]
fn sdk_query_enabled_uses_host_policy_not_downgraded_extension_trace_flags() -> anyhow::Result<()> {
    let (extension, query) = extensions();
    for (settings, enabled) in [
        (TelemetrySettings::new(TelemetryProfile::Off), false),
        (
            TelemetrySettings::new(TelemetryProfile::Basic)
                .with_tracing(false)
                .exclude_metrics("drasi.query."),
            false,
        ),
        (
            TelemetrySettings::new(TelemetryProfile::Debug)
                .with_metrics(false)
                .require_plugin_query_observations(),
            true,
        ),
    ] {
        let (_graph, scope) = setup_settings(settings)?;
        let binding = scope
            .in_scope(|| {
                PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query")
            })?
            .expect("context binding");
        assert!(!binding.config.tracing, "no span collector is installed");
        assert_eq!(binding.query_observations_active(), enabled);
        let query = binding.scope(|| Ok(QueryTelemetry::capture()))?;
        assert_eq!(query.enabled(), enabled);
    }
    Ok(())
}

fn begin(binding: &PluginTelemetryBinding) -> anyhow::Result<QueryToken> {
    let frame = encode_telemetry(
        &QueryObservationRequest {
            kind: QueryObservationKind::Transaction,
            phase: QueryObservationPhase::Steady,
            parent: None,
            change_count: Some(1),
        },
        MAX_TELEMETRY_RECORD_BYTES,
    )?;
    let reply = unsafe {
        transport::take_reply(begin_query(
            binding.table().context,
            abi::BorrowedBytes::new(&frame),
        ))?
    };
    let reply: Option<QueryBeginReply> = wire::decode(&reply)?;
    let reply = reply.expect("query observation enabled");
    Ok(QueryToken {
        owner: reply.owner,
        lease: reply.lease,
    })
}

#[test]
fn query_tokens_reject_foreign_replay_and_release_capacity() -> anyhow::Result<()> {
    let (_graph, scope) = setup(true)?;
    let (extension, query) = extensions();
    let binding = scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query"))?
        .expect("binding");
    let token = begin(&binding)?;
    let mut foreign = token;
    foreign.owner[0] ^= 1;
    let frame = encode_telemetry(
        &QueryObservationResult {
            outcome: QueryObservationOutcome::Success,
            result_count: Some(0),
        },
        MAX_TELEMETRY_RECORD_BYTES,
    )?;
    let finish = |token| unsafe {
        transport::take_status(finish_query(
            binding.table().context,
            token,
            abi::BorrowedBytes::new(&frame),
        ))
    };
    assert!(finish(foreign).is_err());
    assert_eq!(binding.state.queries.lock().unwrap().entries.len(), 1);
    finish(token)?;
    assert!(finish(token).is_err());
    assert!(binding.state.queries.lock().unwrap().entries.is_empty());
    let mut tokens = Vec::new();
    for _ in 0..binding.config.limits.open_spans {
        tokens.push(begin(&binding)?);
    }
    assert!(begin(&binding).is_err());
    finish(tokens.pop().unwrap())?;
    let replacement = begin(&binding)?;
    assert_ne!(replacement.lease, token.lease);
    drop(binding);
    Ok(())
}

#[tokio::test]
async fn sdk_guard_restores_host_scope_per_poll_and_cancels_once() -> anyhow::Result<()> {
    let (_graph, scope) = setup(true)?;
    let (extension, query) = extensions();
    let binding = scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query"))?
        .expect("binding");
    let query = binding.scope(|| Ok(QueryTelemetry::capture()))?;
    assert!(query.enabled());
    let mut guard = query
        .begin(
            QueryObservationKind::Transaction,
            QueryObservationPhase::Steady,
            None,
        )?
        .expect("transaction guard");
    let mut polls = 0;
    guard
        .scope(std::future::poll_fn(|cx| {
            assert!(
                QueryTransactionScope::current().is_some(),
                "host scope restored"
            );
            assert!(
                QueryTelemetry::capture().enabled(),
                "plugin binding restored"
            );
            polls += 1;
            if polls == 1 {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok::<_, anyhow::Error>(()))
            }
        }))
        .await?;
    assert_eq!(polls, 2);
    assert!(QueryTransactionScope::current().is_none());
    guard.finish(QueryObservationOutcome::Success, None)?;
    guard.finish(QueryObservationOutcome::Success, None)?;
    assert!(binding.state.queries.lock().unwrap().entries.is_empty());
    let unfinished = query
        .begin(
            QueryObservationKind::Evaluate,
            QueryObservationPhase::Steady,
            Some(1),
        )?
        .expect("evaluation guard");
    drop(unfinished);
    assert!(binding.state.queries.lock().unwrap().entries.is_empty());
    struct PendingDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl std::future::Future for PendingDrop {
        type Output = anyhow::Result<()>;
        fn poll(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> Poll<Self::Output> {
            Poll::Pending
        }
    }
    impl Drop for PendingDrop {
        fn drop(&mut self) {
            self.0.store(
                QueryTransactionScope::current().is_some(),
                Ordering::Release,
            );
        }
    }
    let cancelled = query
        .begin(
            QueryObservationKind::Transaction,
            QueryObservationPhase::Steady,
            None,
        )?
        .expect("cancellation guard");
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    drop(cancelled.scope(PendingDrop(entered.clone())));
    assert!(
        entered.load(Ordering::Acquire),
        "future Drop enters the host query scope"
    );
    drop(cancelled);
    assert!(binding.state.queries.lock().unwrap().entries.is_empty());
    Ok(())
}

#[test]
fn query_scope_allows_nested_map_callbacks_and_rejects_busy_handle() -> anyhow::Result<()> {
    let (_graph, scope) = setup(true)?;
    let (extension, query) = extensions();
    let binding = scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query"))?
        .expect("binding");
    let token = begin(&binding)?;
    struct Callback<'a> {
        binding: &'a PluginTelemetryBinding,
        token: QueryToken,
    }
    unsafe extern "C" fn invoke(state: *mut c_void) -> abi::Status {
        transport::status_boundary(|| {
            let state = unsafe { &*state.cast::<Callback<'_>>() };
            assert!(QueryTransactionScope::current().is_some());
            // This must not deadlock on the token-map lock held by the scope.
            let nested = begin(state.binding).map_err(Failure::from)?;
            assert_ne!(nested.lease, state.token.lease);
            assert!(
                unsafe {
                    transport::take_status(query_scope(
                        state.binding.table().context,
                        state.token,
                        invoke,
                        std::ptr::null_mut(),
                    ))
                }
                .is_err(),
                "busy tokens reject before invoking the callback"
            );
            let result = encode_telemetry(
                &QueryObservationResult {
                    outcome: QueryObservationOutcome::Success,
                    result_count: None,
                },
                MAX_TELEMETRY_RECORD_BYTES,
            )
            .map_err(|error| Failure::from(anyhow::Error::from(error)))?;
            assert!(
                unsafe {
                    transport::take_status(finish_query(
                        state.binding.table().context,
                        state.token,
                        abi::BorrowedBytes::new(&result),
                    ))
                }
                .is_err(),
                "busy finish consumes the token and defers cancellation"
            );
            Ok(())
        })
    }
    let mut callback = Callback {
        binding: &binding,
        token,
    };
    unsafe {
        transport::take_status(query_scope(
            binding.table().context,
            token,
            invoke,
            (&mut callback as *mut Callback<'_>).cast(),
        ))?
    };
    assert_eq!(binding.state.queries.lock().unwrap().entries.len(), 1);
    assert_eq!(binding.state.query_count.load(Ordering::Acquire), 1);
    let retained = binding.state.clone();
    drop(binding);
    assert!(retained.queries.lock().unwrap().entries.is_empty());
    Ok(())
}

#[test]
fn nested_sdk_scopes_reject_reentry_without_blocking() -> anyhow::Result<()> {
    let (done, completed) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        let result = (|| -> anyhow::Result<()> {
            let (_graph, scope) = setup(true)?;
            let (extension, query) = extensions();
            let binding = scope
                .in_scope(|| {
                    PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query")
                })?
                .expect("binding");
            let query = binding.scope(|| Ok(QueryTelemetry::capture()))?;
            let mut first = query
                .begin(
                    QueryObservationKind::Transaction,
                    QueryObservationPhase::Steady,
                    None,
                )?
                .expect("first scope");
            let mut second = query
                .begin(
                    QueryObservationKind::Transaction,
                    QueryObservationPhase::Steady,
                    None,
                )?
                .expect("second scope");
            first.in_scope(&mut || {
                second
                    .in_scope(&mut || {
                        let error = first
                            .in_scope(&mut || panic!("busy scope executed"))
                            .unwrap_err();
                        assert!(error.to_string().contains("busy"), "{error}");
                    })
                    .unwrap();
            })?;
            first.finish(QueryObservationOutcome::Success, None)?;
            second.finish(QueryObservationOutcome::Success, None)?;
            assert!(binding.state.queries.lock().unwrap().entries.is_empty());
            Ok(())
        })();
        let _ = done.send(result.map_err(|error| error.to_string()));
    });
    completed
        .recv_timeout(std::time::Duration::from_secs(5))?
        .map_err(anyhow::Error::msg)?;
    worker.join().expect("query scope worker did not panic");
    Ok(())
}

#[test]
fn sdk_scope_admits_other_threads_and_defers_finish_until_they_leave() -> anyhow::Result<()> {
    let (_graph, scope) = setup(true)?;
    let (extension, query) = extensions();
    let binding = scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query"))?
        .expect("binding");
    let query = binding.scope(|| Ok(QueryTelemetry::capture()))?;
    let mut guard = query
        .begin(
            QueryObservationKind::Transaction,
            QueryObservationPhase::Steady,
            None,
        )?
        .expect("transaction guard");
    let (entered, worker_entered) = std::sync::mpsc::sync_channel(1);
    let (release, released) = std::sync::mpsc::sync_channel::<()>(1);
    // Processing work is polled inside the query scope on a host runtime
    // thread while the initiating transform is polled on another thread.
    let mut work = guard.scope(std::future::poll_fn(move |_| {
        entered
            .send(QueryTransactionScope::current().is_some())
            .expect("test thread waits for the worker");
        released
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("test thread releases the worker");
        Poll::Ready(Ok::<_, anyhow::Error>(()))
    }));
    let worker = std::thread::spawn(move || {
        let polled = std::future::Future::poll(
            std::pin::Pin::new(&mut work),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        );
        matches!(polled, Poll::Ready(Ok(())))
    });
    let worker_scope = worker_entered.recv_timeout(std::time::Duration::from_secs(5))?;
    let mut shared = false;
    let entered_here = guard.in_scope(&mut || shared = QueryTransactionScope::current().is_some());
    let finished = guard.finish(QueryObservationOutcome::Success, None);
    let open_while_entered = binding.state.queries.lock().unwrap().entries.len();
    release.send(())?;
    let completed = worker.join().expect("query scope worker did not panic");
    assert!(worker_scope, "worker entered the host query scope");
    entered_here?;
    assert!(shared, "another thread shares the entered query scope");
    finished?;
    assert_eq!(
        open_while_entered, 1,
        "finish waits for the other thread to leave the scope"
    );
    assert!(completed, "worker completed inside the scope");
    assert!(
        binding.state.queries.lock().unwrap().entries.is_empty(),
        "the last entry to leave applies the deferred finish"
    );
    Ok(())
}

#[test]
fn query_scope_releases_retirement_gates_before_foreign_callbacks() -> anyhow::Result<()> {
    let (done, completed) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        let result = (|| -> anyhow::Result<()> {
            let (_graph, scope) = setup(true)?;
            let (extension, query) = extensions();
            let mut binding = Some(
                scope
                    .in_scope(|| {
                        PluginTelemetryBinding::capture_query(Some(extension), Some(query), "query")
                    })?
                    .expect("binding"),
            );
            let query = binding
                .as_ref()
                .unwrap()
                .scope(|| Ok(QueryTelemetry::capture()))?;
            let mut guard = query
                .begin(
                    QueryObservationKind::Transaction,
                    QueryObservationPhase::Steady,
                    None,
                )?
                .expect("scope");
            let retained = binding.as_ref().unwrap().state.clone();
            guard.in_scope(&mut || {
                drop(binding.take());
                assert!(
                    query
                        .event(QueryObservationEvent::Input {
                            phase: QueryObservationPhase::Steady,
                        })
                        .is_err(),
                    "retired binding accepted a late query update"
                );
            })?;
            assert!(guard
                .finish(QueryObservationOutcome::Success, None)
                .is_err());
            drop(guard);
            assert!(retained.queries.lock().unwrap().entries.is_empty());
            assert_eq!(retained.query_count.load(Ordering::Acquire), 0);
            Ok(())
        })();
        let _ = done.send(result.map_err(|error| error.to_string()));
    });
    completed
        .recv_timeout(std::time::Duration::from_secs(5))?
        .map_err(anyhow::Error::msg)?;
    worker
        .join()
        .expect("query retirement worker did not panic");
    Ok(())
}

#[test]
fn missing_query_extension_is_optional_unless_explicitly_required() -> anyhow::Result<()> {
    let (_graph, scope) = setup(false)?;
    let (extension, _) = extensions();
    let binding = scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), None, "query"))?
        .expect("retired binding");
    let query = binding.scope(|| Ok(QueryTelemetry::capture()))?;
    assert!(!query.enabled());
    assert!(query
        .begin(
            QueryObservationKind::Evaluate,
            QueryObservationPhase::Steady,
            Some(1)
        )?
        .is_none());
    query.event(QueryObservationEvent::Input {
        phase: QueryObservationPhase::Steady,
    })?;
    let (_required_graph, required_scope) = setup(true)?;
    assert!(required_scope
        .in_scope(|| PluginTelemetryBinding::capture_query(Some(extension), None, "query"))
        .is_err());
    Ok(())
}

/// A continuous model that declares query instrumentation (`.0`), a
/// Continuous Query or not (`.1`).
struct QueryFactory(bool, bool);

impl sdk::Factory for QueryFactory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        Ok(sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let schema = GraphChangeCodec::schema();
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "test.continuous-model/query-probe",
                "1",
            )
            .unwrap(),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: Default::default(),
            ports: vec![
                PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    schema.descriptor().clone(),
                    Default::default(),
                ),
                PortDescriptor::new(
                    PortId::try_new("out").unwrap(),
                    PortDirection::Output,
                    schema.descriptor().clone(),
                    Default::default(),
                ),
            ],
            completion: None,
            capabilities: sdk::Capabilities {
                continuous_query: self.1,
                ..Default::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn supports_query_instrumentation(&self) -> bool {
        self.0
    }

    fn create(
        &self,
        _: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        panic!("required-capability validation must precede construction")
    }
}

/// Any continuous model may declare query instrumentation, not only a
/// Continuous Query; only a Continuous Query is required to.
#[test]
fn query_binding_does_not_claim_factory_instrumentation() -> anyhow::Result<()> {
    for (instrumented, continuous_query) in [(false, true), (true, true), (true, false)] {
        let plugin = crate::plugins::PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "test.continuous-model/query-probe",
            "1",
            vec![Arc::new(QueryFactory(instrumented, continuous_query))],
            vec![GraphChangeCodec::schema()],
        )?)?;
        let factory = &plugin.factories()[0];
        assert_eq!(
            factory.telemetry_capabilities() & QUERY_OBSERVATIONS != 0,
            instrumented
        );
        if !instrumented {
            let (_graph, scope) = setup(true)?;
            let error = scope
                .in_scope(|| {
                    factory.create_component(
                        ComponentId::try_new("d5bd71eb-52ae-4abb-a435-f707c5376509")?,
                        serde_json::json!({}),
                    )
                })
                .err()
                .expect("required query telemetry rejects the uninstrumented factory");
            assert!(
                error.to_string().contains("required query observations"),
                "{error:#}"
            );
        }
    }
    Ok(())
}
