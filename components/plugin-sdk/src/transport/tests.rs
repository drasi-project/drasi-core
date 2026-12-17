// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn cancellation_cannot_enter_a_foreign_operation_while_it_is_polled() {
    struct Probe {
        polling: AtomicBool,
        overlap: AtomicBool,
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    unsafe extern "C" fn poll(state: *mut c_void, _: *const abi::Wake) -> abi::PollResult {
        let probe = unsafe { &*state.cast::<Arc<Probe>>() };
        probe.polling.store(true, Ordering::Release);
        probe.entered.send(()).unwrap();
        probe.release.lock().unwrap().recv().unwrap();
        probe.polling.store(false, Ordering::Release);
        abi::PollResult {
            state: abi::POLL_PENDING,
            reply: Reply::empty(),
        }
    }

    unsafe extern "C" fn cancel(state: *mut c_void) -> Status {
        let probe = unsafe { &*state.cast::<Arc<Probe>>() };
        if probe.polling.load(Ordering::Acquire) {
            probe.overlap.store(true, Ordering::Release);
        }
        Status::ok()
    }

    unsafe extern "C" fn release(state: *mut c_void) {
        drop(unsafe { Box::from_raw(state.cast::<Arc<Probe>>()) });
    }

    static TABLE: abi::OperationVtable = abi::OperationVtable {
        header: Header::new::<abi::OperationVtable>(),
        poll: Some(poll),
        cancel: Some(cancel),
        release: Some(release),
    };
    let (entered, entering) = std::sync::mpsc::channel();
    let (release_poll, released) = std::sync::mpsc::channel();
    let probe = Arc::new(Probe {
        polling: AtomicBool::new(false),
        overlap: AtomicBool::new(false),
        entered,
        release: Mutex::new(released),
    });
    let handle = OperationHandle {
        state: Box::into_raw(Box::new(probe.clone())).cast(),
        vtable: &TABLE,
    };
    let mut operation = unsafe { OperationFuture::new(handle) }.unwrap();
    let cancellation = operation.cancellation();
    let polling = std::thread::spawn(move || {
        assert!(Pin::new(&mut operation)
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
    });
    entering.recv().unwrap();
    let (attempted, attempts) = std::sync::mpsc::channel();
    let (finished, finishes) = std::sync::mpsc::channel();
    let cancelling = std::thread::spawn(move || {
        attempted.send(()).unwrap();
        cancellation.cancel().unwrap();
        finished.send(()).unwrap();
    });
    attempts.recv().unwrap();
    let before_release = finishes.recv_timeout(std::time::Duration::from_millis(100));
    release_poll.send(()).unwrap();
    polling.join().unwrap();
    cancelling.join().unwrap();
    assert!(matches!(
        before_release,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    assert!(!probe.overlap.load(Ordering::Acquire));
}

#[tokio::test(flavor = "current_thread")]
async fn poll_wake_and_owned_output_cross_the_real_c_table() {
    let (send, receive) = tokio::sync::oneshot::channel::<()>();
    let handle = export_operation(
        async move {
            receive.await.map_err(|_| Failure::closed())?;
            Ok(vec![1, 2, 3])
        },
        None,
    );
    let mut future = Box::pin(unsafe { OperationFuture::new(handle) }.unwrap());
    assert!(std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await);
    send.send(()).unwrap();
    assert_eq!(future.await.unwrap().as_ref(), &[1, 2, 3]);
}

#[tokio::test]
async fn cancellation_never_becomes_success() {
    let handle = export_operation(std::future::pending(), None);
    let mut operation = unsafe { OperationFuture::new(handle) }.unwrap();
    operation.cancel().unwrap();
    assert_eq!(operation.await.unwrap_err().code, status::CANCELLED);
    let handle = export_operation(async { Err(Failure::failed("failure")) }, None);
    assert_eq!(
        unsafe { OperationFuture::new(handle) }
            .unwrap()
            .await
            .unwrap_err()
            .code,
        status::FAILED
    );
    let handle = export_operation(
        async {
            panic!("contained panic");
        },
        None,
    );
    assert_eq!(
        unsafe { OperationFuture::new(handle) }
            .unwrap()
            .await
            .unwrap_err()
            .code,
        status::PANICKED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn component_panic_wakes_existing_calls_and_cleanup_cannot_revive_the_instance() {
    let state = Arc::new(PanicState::default());
    let waiting = export_component_operation(std::future::pending(), None, state.clone(), false);
    let mut waiting = Box::pin(unsafe { OperationFuture::new(waiting) }.unwrap());
    std::future::poll_fn(|cx| {
        assert!(waiting.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;

    let panicking = export_component_operation(
        async { panic!("component body panicked") },
        None,
        state.clone(),
        false,
    );
    assert_eq!(
        unsafe { OperationFuture::new(panicking) }
            .unwrap()
            .await
            .unwrap_err()
            .code,
        status::PANICKED
    );
    assert!(state.is_damaged());
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap_err()
            .code,
        status::PANICKED,
        "a control panic must wake a separately pending data operation"
    );

    let calls = Arc::new(AtomicUsize::new(0));
    for cleanup in [true, false] {
        let called = calls.clone();
        let operation = export_component_operation(
            async move {
                called.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            None,
            state.clone(),
            cleanup,
        );
        let result = unsafe { OperationFuture::new(operation) }.unwrap().await;
        if cleanup {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().code, status::PANICKED);
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(state.is_damaged());
    let fresh = export_component_operation(
        async { Ok(vec![1]) },
        None,
        Arc::new(PanicState::default()),
        false,
    );
    assert_eq!(
        unsafe { OperationFuture::new(fresh) }
            .unwrap()
            .await
            .unwrap()
            .as_ref(),
        &[1]
    );
}

struct PanicOnDrop {
    ready: bool,
    dropped: Arc<AtomicUsize>,
}

impl Future for PanicOnDrop {
    type Output = Result<Vec<u8>, Failure>;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        if self.ready {
            Poll::Ready(Ok(Vec::new()))
        } else {
            Poll::Pending
        }
    }
}

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
        panic!("operation destructor panicked");
    }
}

#[tokio::test]
async fn component_future_destruction_quarantines_poll_cancel_and_release_paths() {
    for mode in 0..4 {
        let state = Arc::new(PanicState::default());
        let dropped = Arc::new(AtomicUsize::new(0));
        let raw = export_component_operation(
            PanicOnDrop {
                ready: mode == 3,
                dropped: dropped.clone(),
            },
            None,
            state.clone(),
            false,
        );
        if mode == 2 {
            unsafe { release_operation(raw.state) };
        } else {
            let mut operation = unsafe { OperationFuture::new(raw) }.unwrap();
            if mode == 0 {
                assert_eq!(operation.cancel().unwrap_err().code, status::PANICKED);
                assert_eq!(operation.await.unwrap_err().code, status::PANICKED);
            } else if mode == 1 {
                drop(operation);
            } else {
                assert_eq!(operation.await.unwrap_err().code, status::PANICKED);
            }
        }
        assert!(state.is_damaged(), "path {mode} failed to retain the panic");
        assert_eq!(dropped.load(Ordering::SeqCst), 1, "path {mode} drops once");
    }
}

#[tokio::test]
async fn normal_cancellation_and_returned_failure_do_not_quarantine_a_component() {
    let state = Arc::new(PanicState::default());
    let raw = export_component_operation(std::future::pending(), None, state.clone(), false);
    let mut operation = unsafe { OperationFuture::new(raw) }.unwrap();
    operation.cancel().unwrap();
    assert_eq!(operation.await.unwrap_err().code, status::CANCELLED);
    assert!(!state.is_damaged());
    let raw = export_component_operation(
        async { Err(Failure::failed("plain operation error")) },
        None,
        state.clone(),
        false,
    );
    assert_eq!(
        unsafe { OperationFuture::new(raw) }
            .unwrap()
            .await
            .unwrap_err()
            .code,
        status::FAILED
    );
    assert!(!state.is_damaged());
}

#[tokio::test]
async fn wake_during_poll_is_not_lost() {
    let mut first = true;
    let work = std::future::poll_fn(move |cx| {
        if first {
            first = false;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(Ok(vec![7]))
        }
    });
    let operation = unsafe { OperationFuture::new(export_operation(work, None)) }.unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(1), operation)
            .await
            .unwrap()
            .unwrap()
            .as_ref(),
        &[7]
    );
}

struct RememberWake(Arc<Mutex<Option<Waker>>>);
impl Future for RememberWake {
    type Output = Result<Vec<u8>, Failure>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        *self.0.lock().unwrap() = Some(cx.waker().clone());
        Poll::Pending
    }
}
#[tokio::test]
async fn callback_owner_survives_operation_cancellation_and_release() {
    let remembered = Arc::new(Mutex::new(None));
    let handle = export_operation(RememberWake(remembered.clone()), None);
    let mut future = Box::pin(unsafe { OperationFuture::new(handle) }.unwrap());
    let weak = Arc::downgrade(&future.wake);
    std::future::poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(future);
    assert!(weak.upgrade().is_some());
    let late_wake = remembered.lock().unwrap().take().unwrap();
    late_wake.wake_by_ref();
    drop(late_wake);
    assert!(weak.upgrade().is_none());
}

#[test]
fn malformed_error_releases_both_producer_buffers() {
    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn release(context: *mut c_void) {
        RELEASES.fetch_add(1, Ordering::SeqCst);
        unsafe { release_bytes(context) };
    }
    let mut error = owned_bytes(b"not an error object".to_vec());
    error.release = Some(release);
    let mut payload = owned_bytes(b"must also release".to_vec());
    payload.release = Some(release);
    assert!(unsafe {
        take_reply(Reply {
            status: Status {
                code: status::FAILED,
                error,
            },
            payload,
        })
    }
    .is_err());
    assert_eq!(RELEASES.load(Ordering::SeqCst), 2);
}

struct CountedBuffer {
    bytes: Vec<u8>,
    released: Arc<AtomicUsize>,
}

fn counted_buffer(bytes: Vec<u8>, released: &Arc<AtomicUsize>) -> OwnedBytes {
    let owner = Box::new(CountedBuffer {
        bytes,
        released: released.clone(),
    });
    OwnedBytes {
        data: owner.bytes.as_ptr(),
        len: owner.bytes.len(),
        context: Box::into_raw(owner).cast(),
        release: Some(release_counted_buffer),
    }
}

unsafe extern "C" fn release_counted_buffer(context: *mut c_void) {
    let owner = unsafe { Box::from_raw(context.cast::<CountedBuffer>()) };
    owner.released.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn received_payload_borrows_producer_allocation_until_release_on_another_thread() {
    let released = Arc::new(AtomicUsize::new(0));
    let original = counted_buffer(vec![0, 127, 128, 255], &released);
    let pointer = original.data;
    let received = unsafe { take_bytes(original, 4) }.unwrap();
    assert_eq!(received.as_ptr(), pointer, "no intermediate receive copy");
    assert_eq!(released.load(Ordering::SeqCst), 0);
    std::thread::spawn(move || {
        assert_eq!(received.as_ref(), &[0, 127, 128, 255]);
    })
    .join()
    .unwrap();
    assert_eq!(released.load(Ordering::SeqCst), 1);
}

#[test]
fn producer_buffer_is_released_on_decode_error_and_unwind() {
    for unwind in [false, true] {
        let released = Arc::new(AtomicUsize::new(0));
        let original = counted_buffer(vec![0xc6, 255, 255, 255, 255], &released);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let received = unsafe { take_bytes(original, 64) }.unwrap();
            assert!(crate::wire::decode::<String>(&received).is_err());
            assert_eq!(released.load(Ordering::SeqCst), 0);
            if unwind {
                panic!("subscriber failed while holding the producer buffer");
            }
        }));
        assert_eq!(result.is_err(), unwind);
        assert_eq!(released.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn oversized_null_and_empty_buffers_release_exactly_once() {
    for case in ["oversized", "null", "empty"] {
        let released = Arc::new(AtomicUsize::new(0));
        let mut original = counted_buffer(
            if case == "empty" {
                Vec::new()
            } else {
                vec![1, 2, 3]
            },
            &released,
        );
        if case == "null" {
            original.data = std::ptr::null();
        }
        let received = unsafe { take_bytes(original, if case == "oversized" { 2 } else { 3 }) };
        assert_eq!(received.is_ok(), case == "empty", "{case}");
        drop(received);
        assert_eq!(released.load(Ordering::SeqCst), 1, "{case}");
    }
    assert!(unsafe { take_bytes(OwnedBytes::empty(), 0) }
        .unwrap()
        .is_empty());
}

#[test]
fn foreign_reply_release_is_not_skipped_when_status_reports_failure() {
    let released = Arc::new(AtomicUsize::new(0));
    let error = counted_buffer(
        serde_json::to_vec(&Failure::cancelled()).unwrap(),
        &released,
    );
    let payload = counted_buffer(vec![1, 2, 3], &released);
    let result = unsafe {
        take_reply(Reply {
            status: Status {
                code: status::CANCELLED,
                error,
            },
            payload,
        })
    };
    assert_eq!(result.unwrap_err().code, status::CANCELLED);
    assert_eq!(released.load(Ordering::SeqCst), 2);
}

#[test]
fn undecodable_messages_keep_the_cause_without_quoted_values() {
    let error =
        anyhow::anyhow!(r#"invalid type: string "s3cr\"et", expected u64"#).context("decode");
    let failure = Failure::undecodable("invalid lifecycle context", &error);
    assert_eq!(failure.code, status::PROTOCOL);
    assert_eq!(
        failure.message,
        r#"invalid lifecycle context: decode: invalid type: string "<redacted>", expected u64"#
    );
    let missing = anyhow::anyhow!("missing field `generation`");
    assert_eq!(
        Failure::undecodable("invalid lifecycle context", &missing).message,
        "invalid lifecycle context: missing field `generation`"
    );
}

#[test]
fn failures_carry_the_shared_lifecycle_classification() {
    use drasi_contracts::{runtime::workers::WorkerCleanupError, SourceFailure};
    let transport =
        anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
            .context("connect");
    assert!(Failure::from(transport).retryable);
    let kept = anyhow::Error::new(WorkerCleanupError::TimedOut {
        timeout: std::time::Duration::from_secs(1),
    });
    assert!(Failure::from(kept).retryable);
    let typed = Failure::from(anyhow::Error::new(SourceFailure::SchemaChanged(
        "orders".into(),
    )));
    assert!(!typed.retryable);
    assert_eq!(
        typed.kind,
        Some(drasi_contracts::FailureKind::ResetRequired)
    );
    // A lifecycle error shows its wrapped message as its own: the failure
    // that crosses the ABI says it once.
    let wrapped = anyhow::Error::new(
        drasi_contracts::component::lifecycle::LifecycleError::terminal(
            anyhow::anyhow!("no such file").context("cannot read reorders.txt"),
        ),
    );
    assert_eq!(
        Failure::from(wrapped).message,
        "cannot read reorders.txt: no such file"
    );
    let unclassified = Failure::from(anyhow::anyhow!("invalid configuration"));
    assert!(!unclassified.retryable);
    assert_eq!(unclassified.kind, None);
    let refused = Failure::from(anyhow::Error::new(
        crate::providers::identity::CredentialError {
            kind: crate::providers::identity::CredentialErrorKind::Denied,
            message: "token refused".into(),
        },
    ));
    assert_eq!(
        refused.kind,
        Some(drasi_contracts::FailureKind::Authentication)
    );
    let classified = anyhow::Error::new(
        drasi_contracts::component::lifecycle::LifecycleError::terminal(std::io::Error::from(
            std::io::ErrorKind::ConnectionReset,
        )),
    );
    assert!(!Failure::from(classified).retryable);
}
