// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::IngressSecurity;
use drasi_core_types::models::{Element, ElementMetadata, ElementReference};
use tokio::sync::Notify;

const SOURCE_ID: &str = "495412a1-7a8f-505f-a9ca-a0da3eeadc36";
const OTHER_SOURCE_ID: &str = "9a7efebd-4820-5bea-9eb3-17e12e60b60a";

fn descriptor() -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        ComponentId::try_new(SOURCE_ID)?,
        vec![],
    )?)
}

fn config(capacity: usize) -> Result<IngressConfig> {
    Ok(IngressConfig {
        stream: drasi_contracts::StreamId::try_new("test")?,
        host: "127.0.0.1".into(),
        port: 0,
        timeout_ms: 60_000,
        ingress_capacity: capacity,
        max_message_bytes: 2 * 1024 * 1024,
        max_connections: 16,
        security: IngressSecurity::default(),
    })
}

fn runtime() -> Result<SourceRuntime> {
    SourceRuntime::new(descriptor()?, config(1024)?, None, None)
}

fn token() -> LifecycleCancellation {
    LifecycleCancellation::new()
}

fn change(id: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test", id),
                labels: Arc::from(vec![Arc::from("Item")]),
                effective_from: 1,
            },
            properties: Default::default(),
        },
    }
}

/// Starts a runtime whose listener only exposes its ingress to the test.
async fn started(runtime: &mut SourceRuntime) -> Result<Arc<Ingress>> {
    // The host gives the incarnation it assigned the output at Start.
    runtime.assign_incarnation(1_765_000_000_000_000)?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    runtime
        .start(&token(), None, move |_listener, ingress| async move {
            let cancel = ingress.shutdown.clone();
            let _ = sender.send(ingress);
            cancel.cancelled().await;
            Ok(())
        })
        .await
        .map_err(LifecycleError::into_source)?;
    Ok(receiver.await?)
}

fn sequence_of(envelope: &OutputEnvelope) -> u64 {
    envelope.envelope.system().sequence()
}

#[tokio::test(flavor = "current_thread")]
async fn admit_all_queues_a_group_with_consecutive_sequences() -> Result<()> {
    let mut runtime = runtime()?;
    let ingress = started(&mut runtime).await?;
    ingress
        .admit(vec![change("a")])
        .await
        .map_err(|failure| failure.error)?;
    ingress
        .admit_all(vec![change("b"), change("c"), change("d")])
        .await?;
    let mut sequences = Vec::new();
    for _ in 0..4 {
        sequences.push(sequence_of(&runtime.next().await?.context("envelope")?));
    }
    assert_eq!(sequences, vec![1, 2, 3, 4]);
    ingress.admit_all(Vec::new()).await?;
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn admit_all_refuses_groups_larger_than_capacity_without_queueing() -> Result<()> {
    let mut runtime = SourceRuntime::new(descriptor()?, config(2)?, None, None)?;
    let ingress = started(&mut runtime).await?;
    let error = ingress
        .admit_all(vec![change("a"), change("b"), change("c")])
        .await
        .expect_err("oversized group");
    assert_eq!(error.kind, IngressErrorKind::Invalid);
    ingress.admit_all(vec![change("d"), change("e")]).await?;
    assert_eq!(sequence_of(&runtime.next().await?.context("first")?), 1);
    assert_eq!(sequence_of(&runtime.next().await?.context("second")?), 2);
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn admit_all_times_out_whole_when_the_queue_cannot_hold_the_group() -> Result<()> {
    let mut config = config(2)?;
    config.timeout_ms = 50;
    let mut runtime = SourceRuntime::new(descriptor()?, config, None, None)?;
    let ingress = started(&mut runtime).await?;
    ingress.admit_all(vec![change("a")]).await?;
    // One free slot cannot take a group of two: nothing is queued.
    let error = ingress
        .admit_all(vec![change("b"), change("c")])
        .await
        .expect_err("group cannot fit");
    assert_eq!(error.kind, IngressErrorKind::Timeout);
    assert_eq!(sequence_of(&runtime.next().await?.context("first")?), 1);
    // The refused group consumed no sequence numbers.
    ingress.admit_all(vec![change("d"), change("e")]).await?;
    assert_eq!(sequence_of(&runtime.next().await?.context("d")?), 2);
    assert_eq!(sequence_of(&runtime.next().await?.context("e")?), 3);
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn admit_all_is_refused_while_paused_and_after_stop() -> Result<()> {
    let mut runtime = runtime()?;
    let ingress = started(&mut runtime).await?;
    runtime.pause(&token(), None).await?;
    let error = ingress
        .admit_all(vec![change("a")])
        .await
        .expect_err("paused");
    assert_eq!(error.kind, IngressErrorKind::Paused);
    runtime.resume()?;
    ingress.admit_all(vec![change("b")]).await?;
    assert_eq!(sequence_of(&runtime.next().await?.context("b")?), 1);
    runtime.stop(StopMode::Drain, None).await?;
    let error = ingress
        .admit_all(vec![change("c")])
        .await
        .expect_err("stopped");
    assert_eq!(error.kind, IngressErrorKind::Stopped);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn start_listeners_binds_every_port_and_releases_them_on_stop() -> Result<()> {
    let mut runtime = runtime()?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    runtime
        .start_listeners(
            &token(),
            None,
            &[0, 0],
            move |listeners, ingress| async move {
                let _ = sender.send(listeners.len());
                ingress.shutdown.cancelled().await;
                drop(listeners);
                Ok(())
            },
        )
        .await
        .map_err(LifecycleError::into_source)?;
    assert_eq!(receiver.await?, 2);
    let addresses = runtime.local_addresses();
    assert_eq!(addresses.len(), 2);
    assert_ne!(addresses[0].port(), addresses[1].port());
    assert_eq!(runtime.local_address(), Some(addresses[0]));
    runtime.stop(StopMode::Drain, None).await?;
    assert!(runtime.local_addresses().is_empty());
    for address in addresses {
        TcpListener::bind(address).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_second_bind_leaves_nothing_running() -> Result<()> {
    let occupied = TcpListener::bind("127.0.0.1:0").await?;
    let port = occupied.local_addr()?.port();
    let mut runtime = runtime()?;
    let error = runtime
        .start_listeners(&token(), None, &[0, port], |_, _| async { Ok(()) })
        .await
        .expect_err("second port is occupied");
    assert!(format!("{:#}", error.source_error()).contains("bind source"));
    assert!(!runtime.is_running());
    runtime
        .start_listeners(&token(), None, &[], |_, _| async { Ok(()) })
        .await
        .expect_err("no listeners");
    started(&mut runtime).await?;
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[test]
fn source_identity_is_bound_only_from_the_descriptor() -> Result<()> {
    let runtime = SourceRuntime::new(descriptor()?, config(8)?, None, None)?;
    assert_eq!(runtime.descriptor.id(), &ComponentId::try_new(SOURCE_ID)?);
    let other = ComponentId::try_new(OTHER_SOURCE_ID)?;
    let runtime = SourceRuntime::new(
        ComponentDescriptor::try_new(other.clone(), vec![])?,
        config(8)?,
        None,
        None,
    )?;
    assert_eq!(runtime.descriptor.id(), &other);
    Ok(())
}

async fn failing(runtime: &mut SourceRuntime, panics: bool) -> Result<()> {
    runtime
        .start(&token(), None, move |_listener, _ingress| async move {
            if panics {
                panic!("listener panic probe");
            }
            anyhow::bail!("listener error probe");
        })
        .await
        .map_err(LifecycleError::into_source)?;
    runtime
        .running
        .as_ref()
        .expect("running owner")
        .shutdown
        .cancelled()
        .await;
    Ok(())
}

/// A listener failure or panic is reported once, when it happens (and
/// through `next`); Stop does not report it again, and the source starts
/// afresh after it.
#[tokio::test(flavor = "current_thread")]
async fn reported_listener_failures_are_not_stop_failures_and_do_not_poison_retries() -> Result<()>
{
    for panics in [false, true] {
        let probe = if panics {
            "listener panic probe"
        } else {
            "listener error probe"
        };
        let mut runtime = runtime()?;
        failing(&mut runtime, panics).await?;
        runtime.stop(StopMode::Drain, None).await?;
        started(&mut runtime).await?;
        runtime.stop(StopMode::Drain, None).await?;

        failing(&mut runtime, panics).await?;
        let error = runtime.next().await.expect_err("listener failure");
        assert!(format!("{error:#}").contains(probe), "{error:#}");
        runtime.stop(StopMode::Drain, None).await?;
        started(&mut runtime).await?;
        runtime.stop(StopMode::Drain, None).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_stop_retains_listener_until_join_and_unexpected_exit_is_not_eof() -> Result<()> {
    let mut runtime = runtime()?;
    let entered = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let worker_entered = entered.clone();
    let worker_resume = resume.clone();
    runtime
        .start(&token(), None, move |_listener, ingress| async move {
            ingress.shutdown.cancelled().await;
            worker_entered.notify_one();
            worker_resume.notified().await;
            Ok(())
        })
        .await?;
    tokio::select! {
        result = runtime.stop(StopMode::Drain, None) => panic!("stop completed before listener exit: {result:?}"),
        _ = entered.notified() => {}
    }
    let listener = runtime
        .running
        .as_mut()
        .expect("cancelled stop retains owner")
        .listener
        .get_mut()
        .as_ref()
        .expect("cancelled stop retains join handle");
    assert!(!listener.is_finished());
    assert!(runtime
        .start(&token(), None, |_, _| async { Ok(()) })
        .await
        .is_err());
    resume.notify_one();
    runtime.stop(StopMode::Drain, None).await?;
    runtime
        .start(&token(), None, |_, _| async { Ok(()) })
        .await?;
    assert!(
        runtime.next().await.is_err(),
        "listener exit must not be successful EOF"
    );
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn drain_deadline_retains_a_draining_listener_and_abort_cancels_it() -> Result<()> {
    let mut runtime = runtime()?;
    runtime
        .start(&token(), None, |_listener, _ingress| async move {
            // Simulates connections that never finish draining.
            std::future::pending::<()>().await;
            Ok(())
        })
        .await?;
    let error = runtime
        .stop(
            StopMode::Drain,
            Some(Instant::now() + Duration::from_millis(20)),
        )
        .await
        .expect_err("drain cannot finish");
    assert!(error.is_retryable(), "{error:#}");
    assert!(runtime.is_running(), "timed-out drain retains ownership");
    runtime.stop(StopMode::Abort, None).await?;
    assert!(!runtime.is_running());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn pre_cancelled_start_binds_nothing() -> Result<()> {
    let mut runtime = runtime()?;
    let cancelled = token();
    cancelled.cancel();
    let error = runtime
        .start(&cancelled, None, |_, _| async { Ok(()) })
        .await
        .expect_err("cancelled start");
    assert_eq!(
        error.kind(),
        drasi_plugin_sdk::lifecycle::FailureKind::Cancelled
    );
    assert!(!runtime.is_running());
    started(&mut runtime).await?;
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn pause_refuses_new_admission_keeps_queued_events_and_resume_reopens() -> Result<()> {
    let mut runtime = runtime()?;
    let ingress = started(&mut runtime).await?;
    assert_eq!(ingress.admit(vec![change("a")]).await.expect("admit"), 1);
    runtime.pause(&token(), None).await?;
    assert!(runtime.is_paused());
    let failure = ingress
        .admit(vec![change("b")])
        .await
        .expect_err("paused admission");
    assert_eq!(failure.error.kind, IngressErrorKind::Paused);
    assert_eq!(failure.accepted, 0);
    // Pause gates data admission only; request slots stay available for
    // health and producer-session metadata.
    drop(ingress.request_permit().expect("paused metadata permit"));
    // The event accepted before Pause is still delivered.
    assert!(runtime.next().await?.is_some());
    runtime.resume()?;
    assert_eq!(ingress.admit(vec![change("c")]).await.expect("admit"), 1);
    assert!(runtime.next().await?.is_some());
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn pause_interrupts_admission_blocked_on_a_full_queue() -> Result<()> {
    let mut runtime = SourceRuntime::new(descriptor()?, config(1)?, None, None)?;
    let ingress = started(&mut runtime).await?;
    let blocked = {
        let ingress = ingress.clone();
        tokio::spawn(async move { ingress.admit(vec![change("a"), change("b")]).await })
    };
    // Let the batch fill the single queue slot and block on the second.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    tokio::time::timeout(Duration::from_secs(5), runtime.pause(&token(), None))
        .await
        .context("pause must not wait for queue capacity")??;
    let failure = blocked.await?.expect_err("interrupted batch");
    assert_eq!(failure.error.kind, IngressErrorKind::Paused);
    assert_eq!(failure.accepted, 1, "the queued prefix stays accepted");
    runtime.stop(StopMode::Abort, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_pause_reopens_admission() -> Result<()> {
    let mut runtime = runtime()?;
    let ingress = started(&mut runtime).await?;
    // Hold an admission guard so Pause cannot settle.
    let guard = ingress.enter_admission().await.expect("guard");
    let cancelled = token();
    cancelled.cancel();
    let error = runtime
        .pause(&cancelled, None)
        .await
        .expect_err("cancelled pause");
    assert_eq!(
        error.kind(),
        drasi_plugin_sdk::lifecycle::FailureKind::Cancelled
    );
    assert!(!runtime.is_paused());
    drop(guard);
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn live_settings_swap_without_restart() -> Result<()> {
    let mut runtime = runtime()?;
    let ingress = started(&mut runtime).await?;
    assert!(ingress.authorize(None, None, true).is_ok());
    let mut secured = config(1024)?;
    secured.security.auth_tokens = vec![crate::config::SecretString::new("0123456789abcdef")];
    runtime.update_live(secured)?;
    assert_eq!(
        ingress.authorize(None, None, true).expect_err("token").kind,
        IngressErrorKind::Unauthorized
    );
    assert!(ingress
        .authorize(None, Some("Bearer 0123456789abcdef"), true)
        .is_ok());
    runtime.stop(StopMode::Drain, None).await?;
    Ok(())
}
