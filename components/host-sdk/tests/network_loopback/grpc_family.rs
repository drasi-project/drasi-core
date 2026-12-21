// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::http_family::family_component;
use super::*;
use futures::FutureExt;

const A_QUERY_ID: &str = "00000000-0000-0000-0000-000000000601";
const B_QUERY_ID: &str = "00000000-0000-0000-0000-000000000602";

#[tokio::test(flavor = "current_thread")]
async fn incoming_grpc_trace_context_survives_unary_streaming_and_transport() -> Result<()> {
    use drasi_plugin_sdk::telemetry::ExecutionContext;

    for linked in [true, false] {
        let port = free_port();
        let mut source = family_component(
            drasi_source_grpc::GRPC_KIND,
            NETWORK_SOURCE_ID,
            json!({
                "stream":"facilities-db/out", "host":"127.0.0.1", "port":port, "ingressCapacity":4,
            }),
            linked,
        )?;
        source.initialize(&crate::hooks::initialize()).await?;
        source.start(&crate::hooks::start()).await?;
        let mut client = source::source_service_client::SourceServiceClient::connect(format!(
            "http://127.0.0.1:{port}"
        ))
        .await?;
        for parent in [
            Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
            Some("00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-00"),
            Some("malformed"),
            None,
        ] {
            let mut request = tonic::Request::new(source::SubmitEventRequest {
                event: Some(proto_event(1)),
            });
            if let Some(parent) = parent {
                request
                    .metadata_mut()
                    .insert("traceparent", parent.parse()?);
                request
                    .metadata_mut()
                    .insert("tracestate", "vendor=value".parse()?);
            }
            assert!(client.submit_event(request).await?.into_inner().success);
            assert_eq!(
                next_output(&mut source).await?.execution_context,
                ExecutionContext::from_w3c_headers(
                    parent.map(str::as_bytes),
                    Some(b"vendor=value")
                ),
                "linked={linked}, parent={parent:?}",
            );
        }
        let parent = "00-11111111111111111111111111111111-2222222222222222-00";
        let mut request = tonic::Request::new(tokio_stream::iter([proto_event(2), proto_event(3)]));
        request
            .metadata_mut()
            .insert("traceparent", parent.parse()?);
        let mut responses = client.stream_events(request).await?.into_inner();
        for _ in 0..2 {
            assert!(
                responses
                    .message()
                    .await?
                    .context("stream response")?
                    .success
            );
            assert_eq!(
                next_output(&mut source).await?.execution_context,
                ExecutionContext::from_w3c_headers(Some(parent.as_bytes()), None),
            );
        }
        assert!(responses.message().await?.is_none());
        source.stop(&crate::hooks::stop()).await?;
        source.dispose(&crate::hooks::dispose()).await?;
    }
    Ok(())
}

#[derive(Default)]
struct GrpcState {
    requests: Mutex<
        Vec<(
            tonic::metadata::MetadataMap,
            reaction::ProcessChangesRequest,
        )>,
    >,
    failures: AtomicUsize,
    partial: AtomicUsize,
    gated: AtomicUsize,
    entered: Notify,
    release: Notify,
    cancel: CancellationToken,
}
struct Recorder(Arc<GrpcState>);
#[tonic::async_trait]
impl reaction::change_service_server::ChangeService for Recorder {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> std::result::Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let count = request
            .get_ref()
            .changes
            .as_ref()
            .map_or(0, |batch| batch.changes.len());
        self.0
            .requests
            .lock()
            .expect("gRPC capture lock")
            .push((request.metadata().clone(), request.into_inner()));
        self.0.entered.notify_one();
        if self.0.gated.load(Ordering::SeqCst) > 0 {
            tokio::select! {
                _ = self.0.release.notified() => {},
                _ = self.0.cancel.cancelled() => return Err(tonic::Status::cancelled("receiver stopped")),
            }
        }
        if self
            .0
            .failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
                value.checked_sub(1)
            })
            .is_ok()
        {
            return Err(tonic::Status::unavailable("temporary receiver failure"));
        }
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: if self.0.partial.load(Ordering::SeqCst) > 0 {
                count.saturating_sub(1) as u32
            } else {
                count as u32
            },
        }))
    }
}
struct Server {
    address: SocketAddr,
    state: Arc<GrpcState>,
    task: JoinHandle<Result<()>>,
}
impl Server {
    async fn stop(self) -> Result<()> {
        self.state.cancel.cancel();
        tokio::time::timeout(DEADLINE, self.task).await???;
        Ok(())
    }
}
async fn server() -> Result<Server> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let state = Arc::new(GrpcState::default());
    let service =
        reaction::change_service_server::ChangeServiceServer::new(Recorder(state.clone()));
    let cancel = state.cancel.clone();
    let task = tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(service)
            .serve_with_incoming_shutdown(
                tokio_stream::wrappers::TcpListenerStream::new(listener),
                cancel.cancelled_owned(),
            )
            .await?;
        Ok(())
    });
    Ok(Server {
        address,
        state,
        task,
    })
}

fn input(
    query: &str,
    component: &ComponentId,
    sequence: u64,
    routes: &[&str],
) -> Result<InputEnvelope> {
    let results: Vec<_> = routes
        .iter()
        .enumerate()
        .map(|(index, route)| QueryPartEvaluationContext::Adding {
            after: [
                (
                    "value".into(),
                    VariableValue::Integer((index as i64 + 1).into()),
                ),
                ("route".into(), VariableValue::String((*route).into())),
            ]
            .into(),
            row_signature: index as u64 + 10,
        })
        .collect();
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: stamped(
            QueryChangeCodec::encode_evaluation(
                None,
                component,
                SystemMetadata::new(stream(&format!("{query}/out")), sequence),
                &ResultNodeProjector::try_new(
                    &format!("test/plugin-grpc-family/{query}/out"),
                    None,
                )?,
                &results,
                QueryOutputMetadata {
                    query_id: component.clone(),
                    input_origin: None,
                    timestamp: chrono::Utc::now(),
                    metadata: HashMap::from([("tenant".into(), json!("test"))]),
                    profiling: None,
                },
            )?
            .context("query output")?,
            component.as_str(),
        )?,
    })
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_stream_totals_preserve_the_subscriber_contract_and_failed_prefix() -> Result<()> {
    for linked in [true, false] {
        let port = free_port();
        let mut source = family_component(
            drasi_source_grpc::GRPC_KIND,
            NETWORK_SOURCE_ID,
            json!({
                "stream":"facilities-db/out","host":"127.0.0.1","port":port,"ingressCapacity":4,
            }),
            linked,
        )?;
        source.initialize(&crate::hooks::initialize()).await?;
        source.start(&crate::hooks::start()).await?;
        let mut client = source::source_service_client::SourceServiceClient::connect(format!(
            "http://127.0.0.1:{port}"
        ))
        .await?;
        let mut invalid = proto_event(3);
        invalid.source_id = "00000000-0000-0000-0000-000000000607".into();
        let mut replies = client
            .stream_events(tokio_stream::iter([
                proto_event(1),
                proto_event(2),
                invalid,
            ]))
            .await?
            .into_inner();
        for count in 1..=2 {
            let response = replies.message().await?.context("progress response")?;
            assert!(response.success);
            assert_eq!(response.events_processed, count);
        }
        let failed = replies.message().await?.context("failed response")?;
        assert!(!failed.success);
        assert_eq!(failed.events_processed, 2);
        assert!(!failed.error.is_empty());
        assert!(replies.message().await?.is_none());
        for value in 1..=2 {
            assert_eq!(source_value(&next(&mut source).await?)?, value);
        }
        let mut replies = client
            .stream_events(tokio_stream::iter((3..=5).map(proto_event)))
            .await?
            .into_inner();
        for count in 1..=3 {
            let response = replies.message().await?.context("progress response")?;
            assert!(response.success);
            assert_eq!(
                response.events_processed, count,
                "totals reset for each stream"
            );
        }
        assert!(replies.message().await?.is_none());
        for value in 3..=5 {
            assert_eq!(source_value(&next(&mut source).await?)?, value);
        }
        source.stop(&crate::hooks::stop()).await?;
        source.dispose(&crate::hooks::dispose()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_batches_preserve_templates_metadata_boundaries_and_typed_rows() -> Result<()> {
    let receiver = server().await?;
    for linked in [true, false] {
        let mut reaction = family_component(
            drasi_reaction_grpc::GRPC_KIND,
            NETWORK_REACTION_ID,
            json!({
                "outputs":{"a":{"component":A_QUERY_ID,"port":"out"},"b":{"component":B_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}",receiver.address),
                "maxBatchSize":3,"batchFlushTimeoutMs":30,
                "outputTemplates":{"defaultTemplate":{"added":{
                    "template":"{\"alias\":\"{{output.alias}}\",\"port\":\"{{output.port}}\",\"sequence\":{{sequence}},\"key\":\"{{identity.id}}\"}",
                    "metadata":{"x-route":"{{after.route}}"}
                }}}
            }),
            linked,
        )?;
        reaction.initialize(&crate::hooks::initialize()).await?;
        reaction.start(&crate::hooks::start()).await?;
        let before = receiver.state.requests.lock().unwrap().len();
        reaction
            .handle_batch(vec![
                input(
                    "a",
                    &ComponentId::try_new(A_QUERY_ID)?,
                    1,
                    &["same", "same"],
                )?,
                input("b", &ComponentId::try_new(B_QUERY_ID)?, 1, &["same"])?,
            ])
            .await?;
        reaction
            .handle(input(
                "a",
                &ComponentId::try_new(A_QUERY_ID)?,
                2,
                &["left", "right"],
            )?)
            .await?;
        reaction.stop(&crate::hooks::stop()).await?;
        reaction.dispose(&crate::hooks::dispose()).await?;
        let requests = receiver.state.requests.lock().unwrap();
        let calls = &requests[before..];
        assert_eq!(
            calls.len(),
            4,
            "query or rendered metadata changes must split requests"
        );
        assert_eq!(
            calls
                .iter()
                .map(|(_, request)| request.changes.as_ref().unwrap().changes.len())
                .collect::<Vec<_>>(),
            [2, 1, 1, 1]
        );
        for (headers, request) in calls {
            let batch = request.changes.as_ref().unwrap();
            let output = batch.output.as_ref().context("output identity")?;
            assert_eq!(
                headers
                    .get("x-drasi-component")
                    .context("component header")?
                    .to_str()?,
                output.component
            );
            assert_eq!(
                headers
                    .get("x-drasi-port")
                    .context("port header")?
                    .to_str()?,
                output.port
            );
            assert_eq!(output.port, "out");
            assert_eq!(
                output.component,
                match output.alias.as_str() {
                    "a" => A_QUERY_ID,
                    "b" => B_QUERY_ID,
                    other => anyhow::bail!("unexpected output alias {other}"),
                }
            );
            assert_eq!(
                headers.get("x-route").context("route header")?.to_str()?,
                request.metadata["x-route"].as_str()
            );
            for item in &batch.changes {
                assert!(
                    item.after.as_ref().unwrap().fields.contains_key("value"),
                    "templating must not rewrite the typed row"
                );
                let payload = item.payload.as_ref().unwrap();
                assert!(payload.fields.contains_key("key"));
                assert_eq!(item.operation, reaction::ChangeOperation::Add as i32);
                assert!(item.identity.as_ref().unwrap().id.len() == 16);
            }
        }
    }
    receiver.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_retries_the_same_batch_and_requires_exact_acknowledgement() -> Result<()> {
    let receiver = server().await?;
    for linked in [true, false] {
        let mut reaction = family_component(
            drasi_reaction_grpc::GRPC_KIND,
            NETWORK_REACTION_ID,
            json!({
                "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}",receiver.address),
                "maxBatchSize":3,"batchFlushTimeoutMs":25,
            }),
            linked,
        )?;
        reaction.initialize(&crate::hooks::initialize()).await?;
        reaction.start(&crate::hooks::start()).await?;
        receiver.state.failures.store(1, Ordering::SeqCst);
        let start = receiver.state.requests.lock().unwrap().len();
        // One attempt per delivery: the graph retries the same batch.
        let batch =
            || Ok::<_, anyhow::Error>(vec![result_input(1)?, result_input(2)?, result_input(3)?]);
        assert!(reaction.handle_batch(batch()?).await.is_err());
        reaction.handle_batch(batch()?).await?;
        {
            let requests = receiver.state.requests.lock().unwrap();
            assert_eq!(requests.len() - start, 2);
            assert_eq!(
                requests[start].1,
                requests[start + 1].1,
                "retry identity/body must be unchanged"
            );
            assert_eq!(requests[start].1.changes.as_ref().unwrap().changes.len(), 3);
        }
        receiver.state.partial.store(1, Ordering::SeqCst);
        let failure = reaction
            .handle_batch(vec![result_input(4)?, result_input(5)?])
            .await
            .unwrap_err();
        assert!(format!("{failure:#}").contains("incomplete"));
        receiver.state.partial.store(0, Ordering::SeqCst);
        receiver.state.gated.store(1, Ordering::SeqCst);
        {
            let starting = receiver.state.requests.lock().unwrap().len();
            let call = reaction.handle_batch(vec![result_input(6)?, result_input(7)?]);
            tokio::pin!(call);
            loop {
                tokio::select! {
                    result = &mut call => panic!("batch completed before remote acknowledgement: {result:?}"),
                    _ = receiver.state.entered.notified() => {},
                }
                if receiver.state.requests.lock().unwrap().len() > starting {
                    break;
                }
            }
            assert!(call.as_mut().now_or_never().is_none());
            receiver.state.gated.store(0, Ordering::SeqCst);
            receiver.state.release.notify_one();
            call.await?;
        }
        reaction.stop(&crate::hooks::stop()).await?;
        reaction.dispose(&crate::hooks::dispose()).await?;
    }
    receiver.stop().await
}

fn delivery_class(error: &anyhow::Error) -> Option<DeliveryFailureClass> {
    drasi_contracts::delivery_failure_class(error)
}

/// A failed delivery crosses the plugin ABI with its classification: the
/// graph retries a transient failure in place with the exact same envelope,
/// and applies `onPermanentFailure` to a permanent one.
#[tokio::test(flavor = "current_thread")]
async fn grpc_delivery_failures_cross_the_abi_classified() -> Result<()> {
    let receiver = server().await?;
    for linked in [true, false] {
        let mut reaction = family_component(
            drasi_reaction_grpc::GRPC_KIND,
            NETWORK_REACTION_ID,
            json!({
                "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},
                "endpoint":format!("grpc://{}",receiver.address),
                "maxBatchSize":1,
                "batchFlushTimeoutMs":25,
            }),
            linked,
        )?;
        reaction.initialize(&crate::hooks::initialize()).await?;
        reaction.start(&crate::hooks::start()).await?;
        receiver.state.failures.store(1, Ordering::SeqCst);
        let start = receiver.state.requests.lock().unwrap().len();
        let error = reaction.handle(result_input(1)?).await.unwrap_err();
        assert!(
            matches!(
                delivery_class(&error),
                Some(DeliveryFailureClass::Transient { .. })
            ),
            "linked={linked}: {error:#}"
        );
        reaction.handle(result_input(1)?).await?;
        {
            let requests = receiver.state.requests.lock().unwrap();
            assert_eq!(requests.len() - start, 2);
            assert_eq!(
                requests[start].1,
                requests[start + 1].1,
                "the graph-owned retry must preserve the exact failed envelope"
            );
        }
        // An incomplete acknowledgement is final for the request.
        receiver.state.partial.store(1, Ordering::SeqCst);
        let error = reaction.handle(result_input(2)?).await.unwrap_err();
        receiver.state.partial.store(0, Ordering::SeqCst);
        assert_eq!(
            delivery_class(&error),
            Some(DeliveryFailureClass::Permanent),
            "linked={linked}: {error:#}"
        );
        reaction.stop(&crate::hooks::stop()).await?;
        reaction.dispose(&crate::hooks::dispose()).await?;
    }
    receiver.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_adaptive_and_request_byte_limits_split_without_losing_items() -> Result<()> {
    let receiver = server().await?;
    for linked in [true, false] {
        let mut reaction = family_component(
            drasi_reaction_grpc::GRPC_KIND,
            NETWORK_REACTION_ID,
            json!({
                "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}",receiver.address),
                "adaptive":{"minBatchSize":10,"maxBatchSize":10,"minWaitMs":40,"maxWaitMs":40,"windowMs":1000},
                "maxRequestBytes":1800,
            }),
            linked,
        )?;
        reaction.initialize(&crate::hooks::initialize()).await?;
        reaction.start(&crate::hooks::start()).await?;
        assert_eq!(reaction.batching()?.unwrap().max_operations, 10);
        let before = receiver.state.requests.lock().unwrap().len();
        reaction
            .handle(input(
                "q",
                &ComponentId::try_new(RESULT_QUERY_ID)?,
                1,
                &["route"; 10],
            )?)
            .await?;
        reaction.stop(&crate::hooks::stop()).await?;
        reaction.dispose(&crate::hooks::dispose()).await?;
        let requests = receiver.state.requests.lock().unwrap();
        let calls = &requests[before..];
        assert!(
            calls.len() > 1,
            "encoded-byte limit must split an otherwise compatible batch"
        );
        let elements: Vec<_> = calls
            .iter()
            .flat_map(|(_, request)| {
                request
                    .changes
                    .as_ref()
                    .unwrap()
                    .changes
                    .iter()
                    .map(|item| item.identity.as_ref().unwrap().id.clone())
            })
            .collect();
        assert_eq!(
            elements,
            (10..20)
                .map(|row| format!("{row:016x}"))
                .collect::<Vec<_>>()
        );
    }
    receiver.stop().await
}

#[tokio::test(flavor = "current_thread")]
async fn grpc_source_query_and_batched_reaction_execute_in_one_drasi_instance() -> Result<()> {
    for linked in [true, false] {
        let receiver = server().await?;
        let core = drasi_lib::DrasiLib::builder()
            .with_id("grpc-family")
            .with_allow_external_component_ids(true)
            .build()
            .await?;
        let port = free_port();
        let result = async {
            let source = family_component(
                drasi_source_grpc::GRPC_KIND,
                NETWORK_SOURCE_ID,
                json!({
                    "stream":"facilities-db/out","host":"127.0.0.1","port":port,
                }),
                linked,
            )?;
            let source_id = source.descriptor().id().clone();
            let query_id = ComponentId::try_new(RESULT_QUERY_ID)?;
            let output = Endpoint::new(
                source_id.clone(),
                PortId::try_new("out")?,
            );
            crate::management_support::provide(&core, ComponentBatch::builder()
                    .source(drasi_lib::graph::ComponentName::try_new("facilities-db").expect("fixture component name"), Box::new(source))
                    .bind_stream(output.clone(), stream("facilities-db/out"))
                    .build()?)
            .await?;
            let pipeline = core.pipeline()?.query_factory(crate::query_factory()).graph_source(output)?.query(
                drasi_lib::builder::QueryConfigBuilder::cypher(drasi_core_types::ComponentName::try_new("q").expect("fixture component name"))
                    .query("MATCH (r:Room) RETURN r.value AS value")
                    .with_input_by_id(source_id)
                    .enable_bootstrap(false)
                    .build()
                    .with_assigned_id(query_id.clone()),
            );
            crate::management_support::provide(&core, pipeline.build()?).await?;
            let query_port = PortId::try_new("out")?;
            let query_stream = core.graph_control()?.desired_snapshot().nodes.iter()
                .find(|node| node.descriptor.id() == &query_id)
                .and_then(|node| node.output_streams.get(&query_port))
                .cloned()
                .context("actual query output stream")?;
            let reaction = http_family::family_plugin(drasi_reaction_grpc::GRPC_KIND, linked)?.factories()[0].create_component_with_inputs(
                ComponentId::try_new(NETWORK_REACTION_ID)?,
                json!({
                    "outputs":{"q":{"component":RESULT_QUERY_ID,"port":"out"}},"endpoint":format!("grpc://{}",receiver.address),"maxBatchSize":3,
                    "batchFlushTimeoutMs":50,
                }),
                vec![InputBinding {
                    input_port: PortId::try_new("in")?,
                    output: OutputEndpoint::new(query_id.clone(), query_port),
                    stream: query_stream,
                }],
            )?;
            let reaction_id = reaction.descriptor().id().clone();
            crate::management_support::provide(&core, ComponentBatch::builder()
                    .reaction(drasi_lib::graph::ComponentName::try_new("reaction").expect("fixture component name"), Box::new(reaction))
                    .connect(
                        EdgeDefinition::new(
                            Endpoint::new(query_id, PortId::try_new("out")?),
                            Endpoint::new(reaction_id, PortId::try_new("in")?),
                        ),
                        Box::new(BoundedPipeConfig { capacity: 8 }),
                    )
                    .build()?)
            .await?;
            core.start().await?;
            tokio::time::timeout(DEADLINE, core.graph_control()?.component_handle_by_name(&drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"))?.wait_started())
                .await??;
            let mut client = source::source_service_client::SourceServiceClient::connect(format!(
                "http://127.0.0.1:{port}"
            ))
            .await?;
            for value in 1..=7 {
                let response = client
                    .submit_event(source::SubmitEventRequest {
                        event: Some(proto_event(value)),
                    })
                    .await?
                    .into_inner();
                assert!(response.success);
                assert!(response.error.is_empty());
            }
            tokio::time::timeout(DEADLINE, async {
                loop {
                    let notified = receiver.state.entered.notified();
                    let count: usize = receiver
                        .state
                        .requests
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|(_, request)| request.changes.as_ref().unwrap().changes.len())
                        .sum();
                    if count == 7 {
                        return Result::<()>::Ok(());
                    }
                    notified.await;
                }
            })
            .await??;
            assert_eq!(drasi_lib::test_support::results::query_rows_by_name(&core, "q", DEADLINE).await?.len(), 7);
            assert!(receiver
                .state
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|(_, request)| request.changes.as_ref().unwrap().changes.len() > 1));
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = core.shutdown().await.result;
        result?;
        cleanup?;
        receiver.stop().await?;
    }
    Ok(())
}
