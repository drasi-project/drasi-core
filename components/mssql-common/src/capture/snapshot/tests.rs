// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
};
fn row() -> SourceChange {
    let mut properties = ElementPropertyMap::new();
    properties.insert("text", ElementValue::String(Arc::from("Unicode 雪")));
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("s", "1"),
                labels: Arc::from([Arc::from("Items")]),
                effective_from: 1,
            },
            properties,
        },
    }
}
async fn bounded() -> Result<()> {
    let SourceChange::Insert { element } = row() else {
        panic!("row")
    };
    let size = element_size(&element)?;
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = sent.clone();
    let (run, mut rows) = SnapshotRun::spawn(
        1,
        size,
        Duration::from_secs(2),
        move |sender, _, _| async move {
            for _ in 0..1000 {
                if let Err(error) = sender.send(row()).await {
                    return Completion {
                        operation_error: Some(error.to_string()),
                        ..Default::default()
                    };
                }
                count.fetch_add(1, Ordering::Release);
            }
            Completion {
                boundary: Some(Cursor::boundary([1; 32], [7; 10])),
                ..Default::default()
            }
        },
    )?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(sent.load(Ordering::Acquire), 1);
    assert!(run.complete().await.is_err());
    let mut count = 0;
    while rows.next().await?.is_some() {
        count += 1;
    }
    assert_eq!(count, 1000);
    assert_eq!(run.complete().await?.expect("cut").lsn, [7; 10]);
    run.stop(Duration::from_secs(1)).await?;
    Ok(())
}
#[tokio::test]
async fn large_stream_with_one_row_and_exact_byte_credit_current_thread() -> Result<()> {
    bounded().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_stream_with_one_row_and_exact_byte_credit_multi_thread() -> Result<()> {
    bounded().await
}
#[tokio::test]
async fn oversized_record_fails_without_a_cut_and_cleanup_failure_never_becomes_success(
) -> Result<()> {
    let SourceChange::Insert { element } = row() else {
        panic!("row")
    };
    let bytes = element_size(&element)? - 1;
    let (run, mut rows) = SnapshotRun::spawn(
        1,
        bytes,
        Duration::from_secs(1),
        |sender, _, _| async move {
            let error = sender.send(row()).await.expect_err("oversized row");
            Completion {
                operation_error: Some(error.to_string()),
                cleanup_error: Some("rollback not confirmed".into()),
                boundary: None,
            }
        },
    )?;
    assert!(rows.next().await.is_err());
    assert!(run.complete().await.is_err());
    assert!(run.stop(Duration::from_secs(1)).await.is_err());
    assert!(run.stop(Duration::from_secs(1)).await.is_err());
    Ok(())
}
#[tokio::test]
async fn cancellation_retains_worker_until_cleanup_and_does_not_deadlock_on_full_queue(
) -> Result<()> {
    let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
    let (run, rows) =
        SnapshotRun::spawn(1, 4096, Duration::from_secs(1), |sender, _, _| async move {
            sender.send(row()).await.expect("first");
            let failed = sender.send(row()).await.is_err();
            cleanup.await.expect("cleanup release");
            Completion {
                operation_error: failed.then(|| "cancelled".into()),
                ..Default::default()
            }
        })?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    drop(rows);
    assert!(run.stop(Duration::from_millis(1)).await.is_err());
    release.send(()).expect("release");
    run.stop(Duration::from_secs(1)).await?;
    assert!(run.complete().await.is_err());
    Ok(())
}
#[tokio::test]
async fn cancelling_an_eof_wait_never_publishes_a_cut_before_cleanup() -> Result<()> {
    let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
    let (run, mut rows) =
        SnapshotRun::spawn(1, 4096, Duration::from_secs(2), |sender, _, _| async move {
            drop(sender);
            cleanup.await.expect("cleanup gate");
            Completion {
                boundary: Some(Cursor::boundary([1; 32], [8; 10])),
                ..Default::default()
            }
        })?;
    {
        let mut next = Box::pin(rows.next());
        tokio::select! {
            result=&mut next=>panic!("EOF before cleanup: {result:?}"),
            _=tokio::time::sleep(Duration::from_millis(5))=>{}
        }
    }
    assert!(run.complete().await.is_err());
    release.send(()).expect("release");
    assert!(rows.next().await?.is_none());
    assert!(run.complete().await?.is_some());
    run.stop(Duration::from_secs(1)).await?;
    Ok(())
}
#[tokio::test]
async fn stop_timeout_includes_waiting_for_an_owned_eof_reader() -> Result<()> {
    let (release, cleanup) = tokio::sync::oneshot::channel::<()>();
    let (run, mut rows) =
        SnapshotRun::spawn(1, 4096, Duration::from_secs(2), |sender, _, _| async move {
            drop(sender);
            cleanup.await.expect("cleanup gate");
            Completion::default()
        })?;
    let mut pending = Box::pin(rows.next());
    tokio::select! {
        result=&mut pending=>panic!("unexpected completion: {result:?}"),
        _=tokio::time::sleep(Duration::from_millis(5))=>{}
    }
    assert!(tokio::time::timeout(
        Duration::from_millis(50),
        run.stop(Duration::from_millis(1))
    )
    .await?
    .is_err());
    release.send(()).expect("release");
    assert!(pending.await.is_err());
    run.stop(Duration::from_secs(1)).await?;
    assert!(run.complete().await.is_err());
    Ok(())
}

/// A stop abandons a query blocked on an unresponsive server at once and
/// drops the connection it holds, instead of waiting for the query.
async fn abandons_a_blocked_query() -> Result<()> {
    let connection = Arc::new(());
    let held = connection.clone();
    let (run, _rows) = SnapshotRun::spawn(
        1,
        4096,
        Duration::from_secs(3600),
        move |_sender, cancel, _retry| async move {
            let outcome = unless_cancelled(&cancel, async move {
                let _connection = held;
                std::future::pending::<Result<()>>().await
            })
            .await;
            Completion {
                operation_error: outcome.is_none().then(|| "cancelled".into()),
                ..Default::default()
            }
        },
    )?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(Arc::strong_count(&connection), 2, "the query holds it");
    tokio::time::timeout(Duration::from_secs(1), run.stop(Duration::from_secs(3600)))
        .await
        .expect("the stop does not wait for the blocked query")?;
    assert_eq!(
        Arc::strong_count(&connection),
        1,
        "the connection is dropped"
    );
    assert!(run.complete().await.is_err());
    Ok(())
}
#[tokio::test]
async fn a_stop_abandons_a_blocked_query_at_once_current_thread() -> Result<()> {
    abandons_a_blocked_query().await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_abandons_a_blocked_query_at_once_multi_thread() -> Result<()> {
    abandons_a_blocked_query().await
}

/// A cleanup whose attempts stall while the server does not answer, and
/// keep stalling after it answers again (the request was lost), as the
/// MySQL `standalone_cleanup` case showed.
struct Stalling {
    answering: Arc<AtomicBool>,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
    abandoned: Arc<std::sync::atomic::AtomicUsize>,
    transient_failures: usize,
}
#[async_trait::async_trait]
impl Cleanup for Stalling {
    async fn attempt(&mut self) -> Result<()> {
        self.attempts.fetch_add(1, Ordering::AcqRel);
        if self.transient_failures > 0 {
            self.transient_failures -= 1;
            return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into());
        }
        if !self.answering.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
    fn abandon(&mut self) {
        self.abandoned.fetch_add(1, Ordering::AcqRel);
    }
}

#[tokio::test]
async fn a_later_stop_restarts_cleanup_that_stalled_on_an_unresponsive_server() -> Result<()> {
    let answering = Arc::new(AtomicBool::new(false));
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let abandoned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut cleanup = Stalling {
        answering: answering.clone(),
        attempts: attempts.clone(),
        abandoned: abandoned.clone(),
        transient_failures: 0,
    };
    let (run, _rows) = SnapshotRun::spawn(
        1,
        4096,
        Duration::from_secs(3600),
        move |_sender, cancel, retry| async move {
            // An I/O timeout longer than the test: only a stop restarts
            // a stalled attempt.
            let cleanup =
                retry_cleanup(&mut cleanup, Duration::from_secs(3600), &retry, &cancel).await;
            Completion {
                cleanup_error: cleanup.err().map(|error| format!("{error:#}")),
                ..Default::default()
            }
        },
    )?;
    while attempts.load(Ordering::Acquire) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    // The server does not answer: the stop gives up, keeping the cleanup
    // owned. It restarted the stalled attempt, which stalls again.
    assert!(run.stop(Duration::from_millis(50)).await.is_err());
    assert_eq!(attempts.load(Ordering::Acquire), 2);
    answering.store(true, Ordering::Release);
    // The server answers again, but the attempt in flight never will: a
    // later stop starts a fresh one at once and succeeds.
    tokio::time::timeout(Duration::from_secs(1), run.stop(Duration::from_secs(3600)))
        .await
        .expect("a fresh attempt runs at once")?;
    assert_eq!(attempts.load(Ordering::Acquire), 3);
    assert_eq!(abandoned.load(Ordering::Acquire), 2);
    Ok(())
}

#[tokio::test]
async fn cleanup_retries_transport_failures_and_reports_other_failures() -> Result<()> {
    let (_cancel, stop) = watch::channel(false);
    let retry = Notify::new();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut flaky = Stalling {
        answering: Arc::new(AtomicBool::new(true)),
        attempts: attempts.clone(),
        abandoned: Arc::default(),
        transient_failures: 2,
    };
    retry_cleanup(&mut flaky, Duration::from_secs(5), &retry, &stop).await?;
    assert_eq!(attempts.load(Ordering::Acquire), 3);
    struct Denied;
    #[async_trait::async_trait]
    impl Cleanup for Denied {
        async fn attempt(&mut self) -> Result<()> {
            anyhow::bail!("DELETE permission denied")
        }
        fn abandon(&mut self) {}
    }
    let error = retry_cleanup(&mut Denied, Duration::from_secs(5), &retry, &stop)
        .await
        .expect_err("a permanent failure is not retried");
    assert!(format!("{error:#}").contains("permission"));
    // A retired run stops retrying and reports the pending cleanup.
    let (cancel, retired) = watch::channel(false);
    drop(cancel);
    let mut failing = Stalling {
        answering: Arc::new(AtomicBool::new(true)),
        attempts: Arc::default(),
        abandoned: Arc::default(),
        transient_failures: usize::MAX,
    };
    let error = retry_cleanup(&mut failing, Duration::from_secs(5), &retry, &retired)
        .await
        .expect_err("a retired run gives up");
    assert!(format!("{error:#}").contains("retired"), "{error:#}");
    Ok(())
}
