// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

fn service() -> Arc<SourceAdmission> {
    let channel = QosChannel::volatile(QosChannelDefinition {
        stream: StreamId::try_new("source/out").expect("stream"),
        capacity: NonZeroUsize::new(1).expect("capacity"),
        durable: false,
        retention: RetentionPolicy::Backpressure,
    })
    .expect("channel");
    Arc::new(SourceAdmission {
        identity: GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(1),
            channel.definition().stream.clone(),
            1,
        )
        .expect("identity"),
        channel,
        port: PortId::try_new("out").expect("port"),
        binding: StdMutex::new(Binding::default()),
        activation_changed: Notify::new(),
        failure: StdMutex::new(None),
        failed: Notify::new(),
        runtime: tokio::runtime::Handle::current(),
    })
}

#[tokio::test]
async fn activation_wait_covers_pending_and_late_subscribers_without_lost_wakes() {
    let service = service();
    assert!(matches!(
        service.wait_active().await,
        Err(PipeError::Closed)
    ));
    let _activation = service.begin_activation().expect("scheduled processing");
    let first = service.wait_active();
    let second = service.wait_active();
    tokio::pin!(first, second);
    assert!(futures::poll!(&mut first).is_pending());
    assert!(futures::poll!(&mut second).is_pending());
    assert!(!service.is_active().expect("inactive mailbox"));
    let _lease = service.bind().expect("bind actual mailbox");
    first.await.expect("first waiter");
    second.await.expect("second waiter");
    service.wait_active().await.expect("late waiter");
    assert!(service.is_active().expect("active mailbox"));
    assert_eq!(
        service
            .channel()
            .progress()
            .await
            .expect("progress")
            .accepted,
        0
    );
}

#[tokio::test]
async fn stopped_activation_cannot_be_satisfied_by_an_immediate_restart() {
    let service = service();
    let old_activation = service.begin_activation().expect("first activation");
    let old_wait = service.wait_active();
    tokio::pin!(old_wait);
    assert!(futures::poll!(&mut old_wait).is_pending());
    let lease = service.bind().expect("first mailbox");
    let old_sender = service
        .binding
        .lock()
        .expect("binding")
        .requests
        .clone()
        .expect("sender");
    drop(lease);
    let _next_activation = service.begin_activation().expect("new activation");
    let _next_lease = service.bind().expect("new mailbox");
    drop(old_activation);
    assert!(matches!(old_wait.await, Err(PipeError::Closed)));
    assert!(old_sender.is_closed());
    service
        .wait_active()
        .await
        .expect("new waiter targets new activation");
}

#[tokio::test]
async fn cancelled_processing_before_binding_wakes_waiters_closed() {
    let service = service();
    let activation = service.begin_activation().expect("scheduled processing");
    let wait = service.wait_active();
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    drop(activation);
    assert!(matches!(wait.await, Err(PipeError::Closed)));
    assert!(matches!(service.bind(), Err(PipeError::Closed)));
    assert!(matches!(
        service.wait_active().await,
        Err(PipeError::Closed)
    ));
}

#[tokio::test]
async fn cancelling_a_wait_does_not_cancel_activation() {
    let service = service();
    let _activation = service.begin_activation().expect("scheduled processing");
    {
        let wait = service.wait_active();
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
    }
    let _lease = service.bind().expect("mailbox still binds");
    service.wait_active().await.expect("another waiter");
}

#[tokio::test]
async fn startup_worker_failure_is_retained_for_activation_waiters() {
    let service = service();
    let _activation = service.begin_activation().expect("scheduled processing");
    let wait = service.wait_active();
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    service
        .report_failure("startup worker failed")
        .expect("report failure");
    let error = wait.await.expect_err("failure must not be readiness");
    assert!(error.to_string().contains("startup worker failed"));
    let _lease = service.bind().expect("graph still observes worker failure");
    assert!(service.wait_active().await.is_err());
}

#[tokio::test]
async fn graph_failure_before_activation_retains_its_typed_cause() {
    for scheduled in [false, true] {
        let service = service();
        let activation =
            scheduled.then(|| service.begin_activation().expect("scheduled processing"));
        let wait = service.wait_active();
        tokio::pin!(wait);
        if scheduled {
            assert!(futures::poll!(&mut wait).is_pending());
        }
        let cause = Arc::new(GraphError::StaleGeneration);
        service.activation_failed(cause.clone());
        drop(activation);
        let PipeError::Backend(error) = wait.await.expect_err("failed start") else {
            panic!("expected retained backend cause");
        };
        let Some(GraphError::Reported { cause: actual }) = error.downcast_ref::<GraphError>()
        else {
            panic!("expected original typed graph cause");
        };
        assert!(Arc::ptr_eq(actual, &cause));
    }
}

#[tokio::test]
async fn channel_shutdown_wakes_an_unbound_activation_waiter() {
    let service = service();
    let _activation = service.begin_activation().expect("scheduled processing");
    let wait = service.wait_active();
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    service
        .channel()
        .shutdown()
        .await
        .expect("shutdown channel");
    assert!(matches!(wait.await, Err(PipeError::Closed)));
}

#[tokio::test]
async fn binding_is_channel_exclusive_and_old_mailboxes_stay_closed() {
    let channel = QosChannel::volatile(QosChannelDefinition {
        stream: StreamId::try_new("source/out").unwrap(),
        capacity: NonZeroUsize::new(1).unwrap(),
        durable: false,
        retention: RetentionPolicy::Backpressure,
    })
    .unwrap();
    let service = || {
        Arc::new(SourceAdmission {
            channel: channel.clone(),
            port: PortId::try_new("out").unwrap(),
            identity: GraphProducerIdentity::volatile(
                "scope".into(),
                "graph".into(),
                crate::test_fixtures::component_id(1),
                channel.definition().stream.clone(),
                1,
            )
            .unwrap(),
            binding: StdMutex::new(Binding::default()),
            activation_changed: Notify::new(),
            failure: StdMutex::new(None),
            failed: Notify::new(),
            runtime: tokio::runtime::Handle::current(),
        })
    };
    let first = service();
    let second = service();
    let _first_activation = first.begin_activation().unwrap();
    let _second_activation = second.begin_activation().unwrap();
    let lease = first.bind().unwrap();
    let old = first
        .binding
        .lock()
        .unwrap()
        .requests
        .as_ref()
        .unwrap()
        .clone();
    assert!(first.bind().is_err());
    assert!(second.bind().is_err());
    assert!(first.is_active().unwrap());
    assert!(!second.is_active().unwrap());
    drop(lease);
    let replacement = second.bind().unwrap();
    assert!(!first.is_active().unwrap());
    assert!(second.is_active().unwrap());
    assert!(matches!(first.wait_active().await, Err(PipeError::Closed)));
    second.wait_active().await.expect("replacement admission");
    assert!(old.is_closed());
    assert!(first.bind().is_err());
    drop(replacement);
    let _restarted = first.begin_activation().unwrap();
    let mut lease = first.bind().unwrap();
    let sender = first
        .binding
        .lock()
        .unwrap()
        .requests
        .as_ref()
        .unwrap()
        .clone();
    let permits = (0..PENDING_REQUESTS)
        .map(|_| sender.clone().try_reserve_owned().unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(
        sender.try_reserve(),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    first.report_failure("first worker failure").unwrap();
    first.report_failure("later worker failure").unwrap();
    let (_pause, mut quiesce) = tokio::sync::watch::channel(false);
    let error = lease
        .process(&mut quiesce, None, |_| {
            panic!("failure must not validate data")
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("first worker failure"));
    drop(permits);
    drop(lease);
    first
        .report_failure("worker failed during startup")
        .unwrap();
    let _restarted = first.begin_activation().unwrap();
    assert!(first
        .wait_active()
        .await
        .expect_err("startup worker failure")
        .to_string()
        .contains("worker failed during startup"));
    let mut lease = first.bind().unwrap();
    let error = lease
        .process(&mut quiesce, None, |_| {
            panic!("startup failure must not validate data")
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("worker failed during startup"));
}

mod backpressure;
