// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::component::ProviderState;
use super::*;

#[derive(Default)]
struct HeldScan {
    reading: tokio::sync::Notify,
    stopping: tokio::sync::Notify,
    release_cleanup: tokio::sync::Notify,
}

#[async_trait]
impl SubscriberBootstrapProvider for HeldScan {
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        self.reading.notify_one();
        std::future::pending().await
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.stopping.notify_one();
        self.release_cleanup.notified().await;
        Ok(())
    }
}

async fn interrupt_provider(replace: bool) -> anyhow::Result<()> {
    let producer = crate::test_fixtures::component_id(1);
    let subscriber = crate::test_fixtures::component_id(2);
    let scan = Arc::new(HeldScan::default());
    let node = BootstrapProviderComponent::shared(producer.clone(), scan.clone())?;
    let ports = lock(&node.server.ports).clone();
    let input = BootstrapInputEdge {
        producer: OutputEndpoint::new(producer, PortId::try_new("snapshot")?),
        input_port: PortId::try_new("bootstrap")?,
        local: true,
    };
    let mut pipe = BoundedPipe::new(2)?;
    ports.bind_session_pipe(
        &ports,
        0,
        BootstrapOutputEdge {
            output_port: input.producer.port.clone(),
            subscriber: subscriber.clone(),
            input_port: input.input_port.clone(),
        },
        input.clone(),
        (pipe.sender(), pipe.take_receiver()?),
        None,
        false,
    );
    let mut reader = BootstrapSessionReader::new(ports.clone(), input.clone());
    let request = BootstrapRequest {
        session: reader.session(),
        subscriber,
        input_port: input.input_port,
        output_port: input.producer.port,
        persistent: false,
        state: None,
        origin: None,
        resume: false,
        replay_after: None,
        labels: None,
        catch_up_after: None,
    };
    node.server.state.send_replace(ProviderState::Running);
    let mut callback = Box::pin(node.server.serve(&request));
    tokio::select! {
        _ = scan.reading.notified() => (),
        result = &mut callback => panic!("scan did not stay active: {result:?}"),
    }
    // Reconciliation can drop the control callback before retiring the edge.
    drop(callback);
    if replace {
        ports.remove_edge(0);
        // No stop request to the node yet: losing this binding alone must
        // cancel its external scan.
        scan.stopping.notified().await;
    }
    let mut stop = Box::pin(node.server.cancel(ProviderState::Idle));
    if !replace {
        tokio::select! {
            _ = scan.stopping.notified() => (),
            result = &mut stop => panic!("reported stopped before provider cleanup: {result:?}"),
        }
    }
    assert!(futures::poll!(&mut stop).is_pending());
    drop(stop);
    scan.release_cleanup.notify_one();
    node.server.cancel(ProviderState::Idle).await?;
    if !replace {
        let error = reader.next().await.unwrap_err();
        assert!(
            error.to_string().contains("bootstrap provider stopped"),
            "{error}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn stopping_a_provider_joins_its_paused_scan_after_caller_cancellation() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(3), interrupt_provider(false)).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retiring_a_binding_releases_the_scan_even_after_its_callback_is_dropped(
) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(3), interrupt_provider(true)).await?
}

#[tokio::test]
async fn abandoned_session_cannot_consume_a_replacement_bindings_reply() -> anyhow::Result<()> {
    let ports = BootstrapPorts::default();
    let edge = BootstrapInputEdge {
        producer: OutputEndpoint::new(
            crate::test_fixtures::component_id(1),
            PortId::try_new("out")?,
        ),
        input_port: PortId::try_new("bootstrap")?,
        local: false,
    };
    let bind = |pipe: &mut BoundedPipe| -> anyhow::Result<()> {
        ports.bind_session_pipe(
            &ports,
            0,
            BootstrapOutputEdge {
                output_port: edge.producer.port.clone(),
                subscriber: crate::test_fixtures::component_id(2),
                input_port: edge.input_port.clone(),
            },
            edge.clone(),
            (pipe.sender(), pipe.take_receiver()?),
            None,
            false,
        );
        Ok(())
    };
    let mut old = BoundedPipe::new(2)?;
    bind(&mut old)?;
    let mut abandoned = BootstrapSessionReader::new(ports.clone(), edge.clone());
    ports.remove_edge(0);
    let mut new = BoundedPipe::new(2)?;
    bind(&mut new)?;
    let mut active = BootstrapSessionReader::new(ports, edge);
    for (sequence, event) in [
        BootstrapSessionEvent::Begin,
        BootstrapSessionEvent::Complete {
            watermarks: Vec::new(),
            state: None,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let frame = BootstrapMarker::new(active.session(), event).envelope(
            StreamId::try_new("test/session")?,
            sequence as u64 + 1,
            GraphChangeCodec::schema().descriptor().clone(),
        )?;
        new.sender()
            .send(frame)
            .await
            .map_err(|failure| failure.error)?;
    }
    let result = tokio::time::timeout(Duration::from_secs(2), abandoned.next()).await?;
    assert!(result.unwrap_err().to_string().contains("replaced"));
    assert!(matches!(
        active.next().await?,
        BootstrapSessionItem::Complete { .. }
    ));
    Ok(())
}

struct ExpiredHistory(OutputCursor);

#[async_trait]
impl SnapshotProvider for ExpiredHistory {
    async fn snapshot(&self) -> std::result::Result<OutputSnapshot, OutputReadError> {
        panic!("a completed subscriber must not rescan")
    }
}

#[async_trait]
impl ReplayProvider for ExpiredHistory {
    async fn committed_head(&self) -> std::result::Result<OutputCursor, OutputReadError> {
        Ok(self.0.clone())
    }

    async fn replay_after(
        &self,
        after: &OutputCursor,
    ) -> std::result::Result<OutputReplay, OutputReadError> {
        after.ensure_same_epoch(&self.0)?;
        Err(OutputReadError::Gap {
            requested: after.sequence(),
            oldest: Some(9),
            latest: self.0.sequence(),
        })
    }
}

#[tokio::test]
async fn output_replay_reports_typed_gap_and_epoch_change_across_the_edge() -> anyhow::Result<()> {
    let producer = crate::test_fixtures::component_id(1);
    let subscriber = crate::test_fixtures::component_id(2);
    let cursor = |epoch, sequence| -> anyhow::Result<_> {
        Ok(OutputCursor::try_new(
            GraphProducerIdentity::new(
                "scope".into(),
                "graph".into(),
                producer.clone(),
                StreamId::try_new("upstream/out")?,
                u64::try_from(epoch).unwrap(),
                true,
            )?,
            sequence,
        )?)
    };
    let current = cursor(1, 10)?;
    let history = Arc::new(ExpiredHistory(current.clone()));
    let server = BootstrapSnapshotServer::new(history.clone(), Some(history));
    let ports = BootstrapPorts::default();
    let input = BootstrapInputEdge {
        producer: OutputEndpoint::new(producer.clone(), PortId::try_new("snapshot")?),
        input_port: PortId::try_new("bootstrap")?,
        local: false,
    };
    let mut pipe = BoundedPipe::new(2)?;
    ports.bind_session_pipe(
        &ports,
        0,
        BootstrapOutputEdge {
            output_port: input.producer.port.clone(),
            subscriber: subscriber.clone(),
            input_port: input.input_port.clone(),
        },
        input.clone(),
        (pipe.sender(), pipe.take_receiver()?),
        None,
        false,
    );
    server.bind(ports.clone());
    for epoch in [1, 2] {
        let after = cursor(epoch, 5)?;
        let mut reader = BootstrapSessionReader::new(ports.clone(), input.clone());
        let request = BootstrapRequest {
            session: reader.session(),
            subscriber: subscriber.clone(),
            input_port: input.input_port.clone(),
            output_port: input.producer.port.clone(),
            persistent: true,
            state: None,
            origin: None,
            resume: false,
            replay_after: Some(Box::new(after.clone())),
            labels: None,
            catch_up_after: None,
        };
        let (sent, received) = tokio::join!(server.serve(&request), reader.next());
        assert!(sent.is_err());
        let error = received.unwrap_err();
        match (epoch, error.downcast_ref::<OutputReadError>()) {
            (
                1,
                Some(OutputReadError::Gap {
                    requested: 5,
                    oldest: Some(9),
                    latest: 10,
                }),
            ) => {}
            (
                2,
                Some(OutputReadError::EpochChanged {
                    requested,
                    current: actual,
                }),
            ) => {
                assert_eq!(requested.as_ref(), after.producer());
                assert_eq!(actual.as_ref(), current.producer());
            }
            _ => panic!("lost typed replay error: {error:#}"),
        }
    }
    Ok(())
}

struct VolatileView;

#[async_trait]
impl BootstrapState for VolatileView {
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::VOLATILE
    }
    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        Ok(None)
    }
    async fn write(&self, _: Bytes) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_restarted_volatile_view_with_its_own_progress_resumes() -> anyhow::Result<()> {
    let subscriber = crate::test_fixtures::component_id(2);
    let plane = crate::graph::control::ControlPlane::new(4)?;
    let (control, _mailbox) =
        plane.attach(subscriber.clone(), crate::graph::ComponentGeneration(1))?;
    let progress = Arc::new(QuerySourceProgress::new("graph", subscriber)?);
    progress.publish(crate::graph::SourceProgressSnapshot {
        bootstrap_complete: true,
        ..Default::default()
    });
    let ports = BootstrapPorts::default();
    let kept = PipeBootstrapProvider::new(
        "graph",
        ports.clone(),
        control.clone(),
        Some(progress.clone()),
    )?;
    assert_eq!(
        kept.prepare_with_state(&VolatileView).await?,
        BootstrapPreparation::RefreshVolatile,
        "connections switched off through the stop skipped changes"
    );
    progress.publish(crate::graph::SourceProgressSnapshot {
        bootstrap_complete: true,
        ..Default::default()
    });
    ports.set_inputs_kept(true);
    let kept = PipeBootstrapProvider::new("graph", ports, control.clone(), Some(progress))?;
    assert_eq!(
        kept.prepare_with_state(&VolatileView).await?,
        BootstrapPreparation::Ready,
        "the view, its progress and its connections' contents live on"
    );
    let fresh = PipeBootstrapProvider::new("graph", BootstrapPorts::default(), control, None)?;
    fresh.mark_completed();
    assert_eq!(
        fresh.prepare_with_state(&VolatileView).await?,
        BootstrapPreparation::RefreshVolatile,
        "a view without progress of its own is read afresh"
    );
    Ok(())
}

#[test]
fn a_rebuilt_subscriber_does_not_hold_back_its_producers_reset() -> anyhow::Result<()> {
    let ports = BootstrapPorts::default();
    let bind = |subscriber: u128, awaiting: bool| -> anyhow::Result<()> {
        let input = BootstrapInputEdge {
            producer: OutputEndpoint::new(
                crate::test_fixtures::component_id(1),
                PortId::try_new("out")?,
            ),
            input_port: PortId::try_new("bootstrap")?,
            local: false,
        };
        let mut pipe = BoundedPipe::new(2)?;
        ports.bind_session_pipe(
            &ports,
            usize::try_from(subscriber)?,
            BootstrapOutputEdge {
                output_port: input.producer.port.clone(),
                subscriber: crate::test_fixtures::component_id(subscriber),
                input_port: input.input_port.clone(),
            },
            input,
            (pipe.sender(), pipe.take_receiver()?),
            None,
            awaiting,
        );
        Ok(())
    };
    bind(2, true)?;
    ports.check_output_reset()?;
    bind(3, false)?;
    assert!(
        ports.check_output_reset().is_err(),
        "a subscriber that holds a starting state of the output refuses its reset"
    );
    Ok(())
}

/// A provider whose system refuses connections and whose cleanup stalls.
#[derive(Default)]
struct RefusedWithStalledStop;

#[async_trait]
impl SubscriberBootstrapProvider for RefusedWithStalledStop {
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        Err(std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused").into())
    }
    async fn stop(&self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_failed_read_reaches_its_subscriber_typed_before_a_stalled_stop() -> anyhow::Result<()> {
    let producer = crate::test_fixtures::component_id(1);
    let subscriber = crate::test_fixtures::component_id(2);
    let node =
        BootstrapProviderComponent::shared(producer.clone(), Arc::new(RefusedWithStalledStop))?;
    let ports = lock(&node.server.ports).clone();
    let input = BootstrapInputEdge {
        producer: OutputEndpoint::new(producer, PortId::try_new("snapshot")?),
        input_port: PortId::try_new("bootstrap")?,
        local: true,
    };
    let mut pipe = BoundedPipe::new(4)?;
    ports.bind_session_pipe(
        &ports,
        0,
        BootstrapOutputEdge {
            output_port: input.producer.port.clone(),
            subscriber: subscriber.clone(),
            input_port: input.input_port.clone(),
        },
        input.clone(),
        (pipe.sender(), pipe.take_receiver()?),
        None,
        false,
    );
    let mut reader = BootstrapSessionReader::new(ports.clone(), input.clone());
    let request = BootstrapRequest {
        session: reader.session(),
        subscriber,
        input_port: input.input_port,
        output_port: input.producer.port,
        persistent: false,
        state: None,
        origin: None,
        resume: false,
        replay_after: None,
        labels: None,
        catch_up_after: None,
    };
    node.server.state.send_replace(ProviderState::Running);
    let serve = node.server.serve(&request);
    tokio::pin!(serve);
    let error = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            read = reader.next() => read.err().context("the read fails"),
            served = &mut serve => anyhow::bail!("served past a stalled stop: {served:?}"),
        }
    })
    .await
    .context("the failure arrives before the provider stops")??;
    assert_eq!(
        drasi_contracts::failure_kind(&error),
        Some(drasi_contracts::FailureKind::Transient),
        "a refused connection stays retryable: {error:#}"
    );
    assert!(
        format!("{error:#}").contains("connection refused"),
        "{error:#}"
    );
    Ok(())
}
