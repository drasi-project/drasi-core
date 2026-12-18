// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Ownership helpers shared as source code, never as Rust objects across a cdylib.
//! Unsafe entry points require valid pointers obeying the ABI ownership contract.

pub(crate) mod query;
pub(crate) mod telemetry;
pub(crate) mod timing;

use drasi_contracts::sync::MutexExt;
use std::{
    ffi::c_void,
    future::Future,
    panic::{catch_unwind, AssertUnwindSafe},
    pin::Pin,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    task::{Context, Poll, Wake as RustWake, Waker},
};

use crate::abi::{self, status, BorrowedBytes, Header, OperationHandle, OwnedBytes, Reply, Status};
use serde::{Deserialize, Serialize};

/// A failure carried across the plugin boundary as an ABI status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    /// The ABI status code (see [`abi::status`]).
    pub code: u32,
    /// A description of the failure.
    pub message: String,
    /// Whether the same owner may retry the operation.
    pub retryable: bool,
    /// Operation-specific structured detail, such as a management apply outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// A reaction's classification of a failed delivery, carried from the
    /// [`drasi_contracts::DeliveryFailure`] in the plugin's error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<drasi_contracts::DeliveryFailureClass>,
    /// The failure's [`drasi_contracts::FailureKind`], from the plugin's
    /// typed error. The host restores it as a typed cause; `None` is an
    /// unclassified failure, which the host treats as permanent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<drasi_contracts::FailureKind>,
    /// The refusal of a configuration, carried from the
    /// [`drasi_contracts::ConfigurationRefusal`] in the plugin's error, so
    /// the Host places it at the refused setting. It is the failure's
    /// [`std::error::Error::source`], so it stays in the Host's error chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Box<drasi_contracts::ConfigurationRefusal>>,
}
impl Failure {
    /// Creates a non-retryable failure with a status code and message.
    pub fn new(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            data: None,
            delivery: None,
            kind: None,
            refusal: None,
        }
    }
    /// Creates an `INVALID_ARGUMENT` configuration failure that carries
    /// `refusal`, the refused setting and why.
    pub fn refused(refusal: drasi_contracts::ConfigurationRefusal) -> Self {
        let mut failure = Self::new(status::INVALID_ARGUMENT, refusal.to_string());
        failure.kind = Some(drasi_contracts::FailureKind::Configuration);
        failure.refusal = Some(Box::new(refusal));
        failure
    }
    /// Sets the failure's structured detail.
    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }
    /// Creates a `FAILED` failure.
    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(status::FAILED, message)
    }
    /// Creates a `PROTOCOL` failure: the other side broke the ABI contract.
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(status::PROTOCOL, message)
    }
    /// Creates a `CANCELLED` failure.
    pub fn cancelled() -> Self {
        Self::new(status::CANCELLED, "operation was cancelled")
    }
    /// Creates a `CLOSED` failure: the capability is no longer active.
    pub fn closed() -> Self {
        Self::new(status::CLOSED, "capability is no longer active")
    }
    /// Creates a `PANICKED` failure.
    pub fn panicked() -> Self {
        Self::new(status::PANICKED, "operation panicked")
    }
    /// Marks the failure retryable on the same owner.
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
    /// Creates a failure of `kind`: its status code and retryability follow the
    /// kind (cancelled and unsupported have their own codes; transient and
    /// cancelled are retryable).
    pub fn of_kind(kind: drasi_contracts::FailureKind, message: impl Into<String>) -> Self {
        use drasi_contracts::FailureKind;
        let code = match kind {
            FailureKind::Cancelled => status::CANCELLED,
            FailureKind::Unsupported => status::UNSUPPORTED,
            _ => status::FAILED,
        };
        let mut failure = Self::new(code, message);
        failure.retryable = kind.is_retryable();
        failure.kind = Some(kind);
        failure
    }
    /// Creates a protocol failure for a message that could not be decoded: `what`,
    /// then the decoding cause with every quoted value redacted. Decoding
    /// messages quote the value they refused, and these messages can carry
    /// activation credentials, resolved secrets or issued credentials.
    pub fn undecodable(what: &str, error: &anyhow::Error) -> Self {
        Self::protocol(undecodable(what, error))
    }
}

/// `what`, then `error` with every quoted value redacted (see
/// [`Failure::undecodable`]).
pub(crate) fn undecodable(what: &str, error: &anyhow::Error) -> String {
    format!("{what}: {}", redact_quoted(&format!("{error:#}")))
}

/// Replaces the contents of every double-quoted value in `text`.
fn redact_quoted(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        redacted.push(character);
        if character != '"' {
            continue;
        }
        redacted.push_str("<redacted>\"");
        let mut escaped = false;
        for quoted in characters.by_ref() {
            match quoted {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => break,
                _ => escaped = false,
            }
        }
    }
    redacted
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "error {}: {}", self.code, self.message)
    }
}
impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.refusal
            .as_ref()
            .map(|refusal| refusal.as_ref() as &(dyn std::error::Error + 'static))
    }
}
impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        match error.downcast::<Self>() {
            Ok(failure) => failure,
            Err(error) => {
                let message = drasi_contracts::ErrorChain(&error).to_string();
                // An explicit kind anywhere in the chain, a Host failure's
                // included, decides before an inferred one.
                let kind = error
                    .chain()
                    .find_map(|cause| {
                        drasi_contracts::cause_kind(cause).or_else(|| {
                            cause
                                .downcast_ref::<Self>()
                                .and_then(|failure| failure.kind)
                        })
                    })
                    .or_else(|| drasi_contracts::failure_kind(&error));
                let mut failure = match kind {
                    Some(kind) => Self::of_kind(kind, message),
                    None => Self::failed(message),
                };
                failure.delivery = drasi_contracts::delivery_failure_class(&error);
                failure.refusal = drasi_contracts::ConfigurationRefusal::of(&error)
                    .cloned()
                    .map(Box::new);
                failure
            }
        }
    }
}

/// Runs a release callback, discarding any panic so that it cannot unwind
/// across the ABI.
pub fn drop_boundary(action: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(action));
}

/// The ABI `retain` callback of a table whose context is the value of an
/// `Arc<T>` this side handed out with the table ([`Arc::into_raw`], or
/// [`Arc::as_ptr`] of an `Arc` that outlives the borrowed table).
///
/// # Safety
///
/// `context` must be such a pointer, with its `Arc` still alive: the ABI pairs
/// every retain with one release, so the other side never retains a released
/// context.
pub unsafe extern "C" fn retain_arc<T>(context: *mut c_void) {
    // SAFETY: per this function's contract, the context is the value of a live
    // `Arc<T>` this side handed out with the table.
    drop_boundary(|| unsafe { Arc::increment_strong_count(context.cast::<T>()) });
}

/// The ABI `release` callback paired with [`retain_arc`].
///
/// # Safety
///
/// As for [`retain_arc`]; each release consumes one reference counted for the
/// other side: the one a leaked table was handed out with, or one retain.
pub unsafe extern "C" fn release_arc<T>(context: *mut c_void) {
    // SAFETY: per this function's contract, the context is the value of a live
    // `Arc<T>`, and this release consumes one of its counted references.
    drop_boundary(|| unsafe { Arc::decrement_strong_count(context.cast::<T>()) });
}

/// Borrows the `T` behind a table context handed to an ABI callback; a null
/// context is a protocol failure naming `what`.
///
/// # Safety
///
/// `context` must be null or an `Arc<T>` this side handed out with its table;
/// the ABI keeps it alive until the release callback, which cannot run while
/// the callback borrowing it is still running.
pub unsafe fn context_ref<'a, T>(context: *mut c_void, what: &str) -> Result<&'a T, Failure> {
    if context.is_null() {
        return Err(Failure::protocol(format!("null {what}")));
    }
    // SAFETY: per this function's contract the pointer is the state this side
    // handed out with its table, alive for the callback, and null is refused.
    Ok(unsafe { &*context.cast::<T>() })
}

/// Takes a counted reference to the `Arc<T>` behind a table context, for work
/// that outlives the callback.
///
/// # Safety
///
/// As for [`retain_arc`].
pub unsafe fn clone_arc<T>(context: *mut c_void) -> Arc<T> {
    // SAFETY: per this function's contract, the context is the value of a live
    // `Arc<T>`; the count taken here is owned by the returned `Arc`.
    unsafe {
        Arc::increment_strong_count(context.cast::<T>());
        Arc::from_raw(context.cast::<T>())
    }
}
/// Runs an ABI callback and returns its result as a [`Status`]; a panic
/// becomes a `PANICKED` status.
pub fn status_boundary(action: impl FnOnce() -> Result<(), Failure>) -> Status {
    status_result(
        catch_unwind(AssertUnwindSafe(action)).unwrap_or_else(|_| Err(Failure::panicked())),
    )
}
/// Runs an ABI callback and returns its result as a [`Reply`]; a panic
/// becomes a `PANICKED` status.
pub fn reply_boundary(action: impl FnOnce() -> Result<Vec<u8>, Failure>) -> Reply {
    reply_result(
        catch_unwind(AssertUnwindSafe(action)).unwrap_or_else(|_| Err(Failure::panicked())),
    )
}
// INVARIANT: Failure is serializable
/// Converts a result into a [`Status`]; a failure with the `OK` code becomes
/// `FAILED`.
///
/// # Panics
///
/// Never in practice: it panics only when a [`Failure`] cannot be
/// serialized, which it always can.
#[allow(clippy::expect_used)]
pub fn status_result(result: Result<(), Failure>) -> Status {
    match result {
        Ok(()) => Status::ok(),
        Err(mut error) => {
            if error.code == status::OK {
                error.code = status::FAILED;
            }
            Status {
                code: error.code,
                error: owned_bytes(serde_json::to_vec(&error).expect("Failure is serializable")),
            }
        }
    }
}
/// Converts a result into a [`Reply`]; a payload larger than
/// [`abi::MAX_MESSAGE_BYTES`] becomes a `PROTOCOL` failure.
pub fn reply_result(result: Result<Vec<u8>, Failure>) -> Reply {
    match result {
        Ok(bytes) if bytes.len() <= abi::MAX_MESSAGE_BYTES => Reply {
            status: Status::ok(),
            payload: owned_bytes(bytes),
        },
        Ok(_) => Reply {
            status: status_result(Err(Failure::protocol("output exceeds size limit"))),
            payload: OwnedBytes::empty(),
        },
        Err(error) => Reply {
            status: status_result(Err(error)),
            payload: OwnedBytes::empty(),
        },
    }
}

/// Hands a byte vector to the other side as [`OwnedBytes`], which releases it.
pub fn owned_bytes(bytes: Vec<u8>) -> OwnedBytes {
    if bytes.is_empty() {
        return OwnedBytes::empty();
    }

    let bytes = Box::new(bytes);
    OwnedBytes {
        data: bytes.as_ptr(),
        len: bytes.len(),
        context: Box::into_raw(bytes).cast(),
        release: Some(release_bytes),
    }
}
unsafe extern "C" fn release_bytes(context: *mut c_void) {
    // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state, and
    // the ABI calls release exactly once.
    drop_boundary(|| unsafe { drop(Box::from_raw(context.cast::<Vec<u8>>())) });
}

fn reply_with_timing(
    result: Result<Vec<u8>, Failure>,
    timing: Option<Arc<dyn crate::telemetry::HandledBranchTransport>>,
) -> Reply {
    let Some(timing) = timing else {
        return reply_result(result);
    };
    struct TimedBuffer {
        bytes: Vec<u8>,
        _timing: Arc<dyn crate::telemetry::HandledBranchTransport>,
    }
    unsafe extern "C" fn release_timed(context: *mut c_void) {
        // SAFETY: the pointer came from `Box::into_raw` when this side handed out the state,
        // and the ABI calls release exactly once.
        drop_boundary(|| unsafe { drop(Box::from_raw(context.cast::<TimedBuffer>())) });
    }
    match result {
        Ok(bytes) if bytes.len() <= abi::MAX_MESSAGE_BYTES => {
            let buffer = Box::new(TimedBuffer {
                bytes,
                _timing: timing,
            });
            Reply {
                status: Status::ok(),
                payload: OwnedBytes {
                    data: buffer.bytes.as_ptr(),
                    len: buffer.bytes.len(),
                    context: Box::into_raw(buffer).cast(),
                    release: Some(release_timed),
                },
            }
        }
        result => reply_result(result),
    }
}

/// Borrows the bytes of a [`BorrowedBytes`] of at most `limit` bytes.
///
/// # Errors
///
/// Returns a `PROTOCOL` failure for a buffer over `limit` or nonempty with
/// a null pointer.
///
/// # Safety
///
/// Nonempty data must point to `len` readable bytes for the returned borrow.
pub unsafe fn borrowed_bytes<'a>(bytes: BorrowedBytes, limit: usize) -> Result<&'a [u8], Failure> {
    if bytes.len > limit || bytes.len > isize::MAX as usize {
        return Err(Failure::protocol("byte buffer exceeds size limit"));
    }
    if bytes.len == 0 {
        return Ok(&[]);
    }
    if bytes.data.is_null() {
        return Err(Failure::protocol("null byte buffer"));
    }
    // SAFETY: the producer keeps `len` readable bytes at `data` for the borrow (see `#
    // Safety`), and `len` is bounded above.
    Ok(unsafe { std::slice::from_raw_parts(bytes.data, bytes.len) })
}

struct BufferGuard(OwnedBytes);
impl Drop for BufferGuard {
    fn drop(&mut self) {
        if let Some(release) = self.0.release {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe { release(self.0.context) };
        }
    }
}

/// Local owner of a producer-allocated, immutable FFI byte buffer.
/// Borrow it for decoding; dropping it invokes the producer's release callback.
pub struct ReceivedBytes(BufferGuard);

// SAFETY: The ABI permits immutable buffers and their release callbacks on any thread.
unsafe impl Send for ReceivedBytes {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ReceivedBytes {}

impl std::ops::Deref for ReceivedBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        let bytes = &self.0 .0;
        if bytes.len == 0 {
            &[]
        } else {
            // SAFETY: take_bytes validated the complete buffer before constructing us.
            unsafe { std::slice::from_raw_parts(bytes.data, bytes.len) }
        }
    }
}

impl AsRef<[u8]> for ReceivedBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl std::fmt::Debug for ReceivedBytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReceivedBytes")
            .field("len", &self.len())
            .finish()
    }
}

/// Takes ownership of an [`OwnedBytes`] of at most `limit` bytes; dropping
/// the result releases it through its producer.
///
/// # Errors
///
/// Returns a `PROTOCOL` failure for a buffer over `limit` or without a
/// release callback; the buffer is still released.
///
/// # Safety
///
/// The buffer and its producer-side release function must obey the ABI contract.
pub unsafe fn take_bytes(bytes: OwnedBytes, limit: usize) -> Result<ReceivedBytes, Failure> {
    let guard = BufferGuard(bytes);
    let bytes = &guard.0;
    let canonical_empty = bytes.data.is_null()
        && bytes.len == 0
        && bytes.context.is_null()
        && bytes.release.is_none();
    if !canonical_empty && (bytes.release.is_none() || bytes.context.is_null()) {
        return Err(Failure::protocol(
            "owned buffer has no producer-side owner/release",
        ));
    }
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    unsafe {
        borrowed_bytes(
            BorrowedBytes {
                data: bytes.data,
                len: bytes.len,
            },
            limit,
        )?
    };
    Ok(ReceivedBytes(guard))
}

/// Takes ownership of a [`Status`] and converts it into a result.
///
/// # Errors
///
/// Returns the status's [`Failure`], or a `PROTOCOL` failure when the
/// status is malformed.
///
/// # Safety
///
/// Error buffer ownership is transferred according to the ABI.
pub unsafe fn take_status(status: Status) -> Result<(), Failure> {
    // SAFETY: the producer transferred this buffer to this side, which releases it exactly once
    // through its release callback.
    let bytes = unsafe { take_bytes(status.error, abi::MAX_METADATA_BYTES)? };
    if status.code == status::OK {
        if !bytes.is_empty() {
            return Err(Failure::protocol("success carries an error"));
        }
        return Ok(());
    }
    let failure = serde_json::from_slice::<Failure>(&bytes)
        .map_err(|_| Failure::protocol("failure is missing structured error details"))?;
    if failure.code != status.code || failure.message.is_empty() {
        return Err(Failure::protocol("invalid failure details"));
    }
    Err(failure)
}

/// Takes ownership of a [`Reply`] and returns its payload.
///
/// # Errors
///
/// Returns the reply's [`Failure`], or a `PROTOCOL` failure when the reply
/// is malformed.
///
/// # Safety
///
/// Both buffers transfer ownership and must obey their producer's contract.
pub unsafe fn take_reply(reply: Reply) -> Result<ReceivedBytes, Failure> {
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    let result = unsafe { take_status(reply.status) };
    // SAFETY: the producer transferred this buffer to this side, which releases it exactly once
    // through its release callback.
    let payload = unsafe { take_bytes(reply.payload, abi::MAX_MESSAGE_BYTES) };
    result?;
    payload
}

/// Reads only the frozen header until its version/size is accepted.
///
/// # Safety
/// `table` must point to at least a readable Header. On a matching header it must
/// point to an initialized T whose first field is that Header, valid for 'a.
pub unsafe fn checked_table<'a, T>(table: *const T) -> Result<&'a T, Failure> {
    if table.is_null() || !table.is_aligned() {
        return Err(Failure::protocol("null or unaligned vtable"));
    }
    // SAFETY: every table starts with a `Header`; the pointer is non-null and aligned, and only
    // the header is read until it is accepted.
    let header = unsafe { ptr::read(table.cast::<Header>()) };
    header
        .validate::<T>()
        .map_err(|error| Failure::protocol(error.to_string()))?;
    // SAFETY: the header was accepted, so the pointer refers to an initialized table valid for
    // `'a` (see `# Safety`).
    Ok(unsafe { &*table })
}

checked_table! {
    struct CheckedWake(abi::Wake) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        wake: unsafe extern "C" fn(*mut std::ffi::c_void),
    }
}

struct ForeignWake(CheckedWake);
// SAFETY: Only callback functions touch the producing side's state. Their ABI requires
// thread safety, and this side owns exactly one retained reference.
unsafe impl Send for ForeignWake {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ForeignWake {}
impl ForeignWake {
    unsafe fn from_borrowed(wake: *const abi::Wake) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let wake = CheckedWake::check(*unsafe { checked_table(wake)? })
            .filter(|wake| !wake.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete wake callbacks"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (wake.retain)(wake.context) };
        Ok(Self(wake))
    }
}
impl RustWake for ForeignWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.wake)(self.0.context) };
    }
}
impl Drop for ForeignWake {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

type Work = Pin<Box<dyn Future<Output = Result<Vec<u8>, Failure>> + Send>>;

thread_local! {
    static OBSERVED_INSTANCE: std::cell::RefCell<Option<std::sync::Weak<PanicState>>> =
        const { std::cell::RefCell::new(None) };
}

/// Keeps an instance installed as the observer of the workers its operation
/// registers; restores the previous one when dropped.
pub(crate) struct WorkerObservation {
    _panics: drasi_contracts::runtime::workers::WorkerPanicScope,
    previous: Option<std::sync::Weak<PanicState>>,
}

impl Drop for WorkerObservation {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = OBSERVED_INSTANCE.try_with(|current| *current.borrow_mut() = previous);
    }
}

/// Returns the instance whose operation is being polled on this thread, which
/// receives the failures of the workers that operation registers.
pub(crate) fn observed_instance() -> Option<std::sync::Weak<PanicState>> {
    OBSERVED_INSTANCE
        .try_with(|current| current.borrow().clone())
        .ok()
        .flatten()
}

/// Per-instance unwinding state: a panic inside one of the instance's
/// operations quarantines it; a panic inside an owned worker the instance
/// registered fails only its current activation (see [`Self::worker_failed`]).
pub(crate) struct PanicState {
    damaged: AtomicBool,
    changed: tokio::sync::watch::Sender<bool>,
    worker_failure: tokio::sync::watch::Sender<Option<String>>,
    observer: OnceLock<drasi_contracts::runtime::workers::WorkerPanicObserver>,
}

impl Default for PanicState {
    fn default() -> Self {
        Self {
            damaged: AtomicBool::new(false),
            changed: tokio::sync::watch::channel(false).0,
            worker_failure: tokio::sync::watch::channel(None).0,
            observer: OnceLock::new(),
        }
    }
}

impl PanicState {
    /// Records the first worker failure of the current activation.
    pub(crate) fn worker_failed(&self, reason: &str) {
        self.worker_failure.send_if_modified(|failure| {
            if failure.is_some() {
                return false;
            }
            *failure = Some(reason.to_owned());
            true
        });
    }

    /// Clears the previous activation's failure, so a new activation starts
    /// without it.
    pub(crate) fn clear_worker_failure(&self) {
        self.worker_failure.send_replace(None);
    }

    /// Completes with the first worker failure of the current activation.
    pub(crate) async fn wait_worker_failure(&self) -> String {
        let mut failure = self.worker_failure.subscribe();
        let reason = failure
            .wait_for(Option::is_some)
            .await
            .map(|failure| failure.clone().unwrap_or_default());
        match reason {
            Ok(reason) => reason,
            // The sender lives as long as `self`.
            Err(_) => std::future::pending().await,
        }
    }

    /// Installs this instance as the observer of workers registered while
    /// one of its operations is polled: their panics, and the failures of
    /// workers registered through [`crate::lifecycle::ActivationScope`].
    pub(crate) fn observe_workers(self: &Arc<Self>) -> WorkerObservation {
        let observer = self.observer.get_or_init(|| {
            let state = Arc::downgrade(self);
            Arc::new(move |message: &str| {
                if let Some(state) = state.upgrade() {
                    state.worker_failed(&format!("worker panicked: {message}"));
                }
            })
        });
        let previous = OBSERVED_INSTANCE
            .try_with(|current| current.borrow_mut().replace(Arc::downgrade(self)))
            .ok()
            .flatten();
        WorkerObservation {
            _panics: drasi_contracts::runtime::workers::observe_worker_panics(observer.clone()),
            previous,
        }
    }

    pub(crate) fn is_damaged(&self) -> bool {
        self.damaged.load(Ordering::Acquire)
    }

    pub(crate) fn quarantine(&self) {
        self.damaged.store(true, Ordering::Release);
        self.changed.send_replace(true);
    }
}

struct Operation {
    future: Option<Work>,
    terminal: u32,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    damaged: Option<Arc<PanicState>>,
    cleanup: bool,
    /// Lifecycle hook token, signalled before the future is dropped on cancel.
    cancellation: Option<drasi_contracts::component::lifecycle::CancellationToken>,
    timing: Option<Arc<dyn crate::telemetry::HandledBranchTransport>>,
}

impl Operation {
    fn quarantined(&self) -> bool {
        !self.cleanup
            && self
                .damaged
                .as_ref()
                .is_some_and(|damaged| damaged.is_damaged())
    }

    fn record_panic(&mut self) {
        self.terminal = status::PANICKED;
        if let Some(damaged) = &self.damaged {
            damaged.quarantine();
        }
    }

    fn drop_work(&mut self) -> bool {
        if catch_unwind(AssertUnwindSafe(|| drop(self.future.take()))).is_err() {
            self.record_panic();
            true
        } else {
            false
        }
    }
}

/// Creates a producer-owned, caller-polled operation. The optional runtime is
/// entered only on this side while polling; no runtime or future crosses FFI.
pub fn export_operation(
    future: impl Future<Output = Result<Vec<u8>, Failure>> + Send + 'static,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
) -> OperationHandle {
    export_owned_operation(future, runtime, None, false, None, None)
}

pub(crate) fn export_component_operation(
    future: impl Future<Output = Result<Vec<u8>, Failure>> + Send + 'static,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    damaged: Arc<PanicState>,
    cleanup: bool,
) -> OperationHandle {
    export_owned_operation(future, runtime, Some(damaged), cleanup, None, None)
}

/// Returns a component operation whose hook observes `cancellation`. ABI cancel signals
/// the token before dropping the future. `timing` is retained with the reply.
pub(crate) fn export_cancellable_operation(
    future: impl Future<Output = Result<Vec<u8>, Failure>> + Send + 'static,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    damaged: Arc<PanicState>,
    cleanup: bool,
    cancellation: drasi_contracts::component::lifecycle::CancellationToken,
    timing: Option<Arc<dyn crate::telemetry::HandledBranchTransport>>,
) -> OperationHandle {
    export_owned_operation(
        future,
        runtime,
        Some(damaged),
        cleanup,
        Some(cancellation),
        timing,
    )
}

pub(crate) fn export_timing_operation(
    future: impl Future<Output = Result<Vec<u8>, Failure>> + Send + 'static,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    damaged: Arc<PanicState>,
    cleanup: bool,
    timing: Option<Arc<dyn crate::telemetry::HandledBranchTransport>>,
) -> OperationHandle {
    export_owned_operation(future, runtime, Some(damaged), cleanup, None, timing)
}

fn export_owned_operation(
    future: impl Future<Output = Result<Vec<u8>, Failure>> + Send + 'static,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    damaged: Option<Arc<PanicState>>,
    cleanup: bool,
    cancellation: Option<drasi_contracts::component::lifecycle::CancellationToken>,
    timing: Option<Arc<dyn crate::telemetry::HandledBranchTransport>>,
) -> OperationHandle {
    let future: Work = if let Some(state) = damaged.as_ref().filter(|_| !cleanup) {
        let mut changed = state.changed.subscribe();
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = changed.wait_for(|quarantined| *quarantined) => Err(Failure::panicked()),
                result = future => result,
            }
        })
    } else {
        Box::pin(future)
    };
    OperationHandle {
        state: Box::into_raw(Box::new(Operation {
            future: Some(future),
            terminal: 0,
            runtime,
            damaged,
            cleanup,
            cancellation,
            timing,
        }))
        .cast(),
        vtable: &OPERATION_VTABLE,
    }
}

static OPERATION_VTABLE: abi::OperationVtable = abi::OperationVtable {
    header: Header::new::<abi::OperationVtable>(),
    poll: Some(poll_operation),
    cancel: Some(cancel_operation),
    release: Some(release_operation),
};

unsafe extern "C" fn poll_operation(state: *mut c_void, wake: *const abi::Wake) -> abi::PollResult {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if state.is_null() {
            return abi::PollResult {
                state: abi::POLL_READY,
                reply: reply_result(Err(Failure::protocol("null operation"))),
            };
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let operation = unsafe { &mut *state.cast::<Operation>() };
        if operation.quarantined() {
            operation.record_panic();
            operation.drop_work();
            return abi::PollResult {
                state: abi::POLL_READY,
                reply: reply_result(Err(Failure::panicked())),
            };
        }
        let Some(future) = operation.future.as_mut() else {
            let error = match operation.terminal {
                status::CANCELLED => Failure::cancelled(),
                status::PANICKED => Failure::panicked(),
                _ => Failure::protocol("operation already completed"),
            };
            return abi::PollResult {
                state: abi::POLL_READY,
                reply: reply_result(Err(error)),
            };
        };
        let polled = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            let waker = Waker::from(Arc::new(unsafe { ForeignWake::from_borrowed(wake)? }));
            let _entered = operation.runtime.as_ref().map(|runtime| runtime.enter());
            // Workers this operation registers report their panics to the instance.
            let _workers = operation.damaged.as_ref().map(PanicState::observe_workers);
            Ok::<_, Failure>(future.as_mut().poll(&mut Context::from_waker(&waker)))
        }));
        let result = match polled {
            Ok(Ok(Poll::Pending)) => {
                return abi::PollResult {
                    state: abi::POLL_PENDING,
                    reply: Reply::empty(),
                }
            }
            Ok(Ok(Poll::Ready(result))) => result,
            Ok(Err(error)) => Err(error),
            Err(_) => {
                operation.record_panic();
                Err(Failure::panicked())
            }
        };
        if result
            .as_ref()
            .is_err_and(|failure| failure.code == status::PANICKED)
        {
            operation.record_panic();
        }
        operation.terminal = result
            .as_ref()
            .err()
            .map_or(status::PROTOCOL, |error| error.code);
        let dropped_panicked = operation.drop_work();
        abi::PollResult {
            state: abi::POLL_READY,
            reply: reply_with_timing(
                if dropped_panicked || operation.quarantined() {
                    Err(Failure::panicked())
                } else {
                    result
                },
                operation.timing.take(),
            ),
        }
    }));
    result.unwrap_or_else(|_| {
        if !state.is_null() {
            // SAFETY: The uniquely polled allocation remains owned until release_operation.
            unsafe { &mut *state.cast::<Operation>() }.record_panic();
        }
        abi::PollResult {
            state: abi::POLL_READY,
            reply: reply_result(Err(Failure::panicked())),
        }
    })
}

unsafe extern "C" fn cancel_operation(state: *mut c_void) -> Status {
    status_boundary(|| {
        if state.is_null() {
            return Err(Failure::protocol("null operation"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let operation = unsafe { &mut *state.cast::<Operation>() };
        if operation.future.is_some() {
            operation.terminal = status::CANCELLED;
            if let Some(token) = &operation.cancellation {
                token.cancel();
            }
            if operation.drop_work() {
                return Err(Failure::panicked());
            }
        }
        Ok(())
    })
}
unsafe extern "C" fn release_operation(state: *mut c_void) {
    drop_boundary(|| {
        if !state.is_null() {
            // SAFETY: the pointer came from `Box::into_raw` when this side handed out the
            // state, and the ABI calls release exactly once.
            let mut operation = unsafe { Box::from_raw(state.cast::<Operation>()) };
            operation.drop_work();
        }
    });
}

struct WakeContext {
    waker: Mutex<Option<Waker>>,
    closed: AtomicBool,
}
impl WakeContext {
    fn new() -> Self {
        Self {
            waker: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }
    fn table(this: &Arc<Self>) -> abi::Wake {
        abi::Wake {
            header: Header::new::<abi::Wake>(),
            context: Arc::as_ptr(this).cast_mut().cast(),
            retain: Some(retain_arc::<WakeContext>),
            release: Some(release_arc::<WakeContext>),
            wake: Some(wake_host),
        }
    }
}
unsafe extern "C" fn wake_host(context: *mut c_void) {
    drop_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let context = unsafe { &*context.cast::<WakeContext>() };
        if context.closed.load(Ordering::Acquire) {
            return;
        }
        let waker = context.waker.lock_recover().clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    });
}

/// An operation vtable's callbacks, checked when its handle was adopted.
#[derive(Clone, Copy)]
struct CheckedOperation {
    poll: unsafe extern "C" fn(*mut std::ffi::c_void, *const abi::Wake) -> abi::PollResult,
    cancel: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Status,
    release: unsafe extern "C" fn(*mut std::ffi::c_void),
}

impl CheckedOperation {
    fn check(table: &abi::OperationVtable) -> Option<Self> {
        Some(Self {
            poll: table.poll?,
            cancel: table.cancel?,
            release: table.release?,
        })
    }
}

/// A local Future around a foreign C operation. Drop cancels/releases work but
/// never frees a wake context still retained by the producer or an I/O driver.
pub struct OperationFuture {
    handle: OperationHandle,
    /// The handle's vtable, checked when the handle was adopted.
    table: CheckedOperation,
    wake: Arc<WakeContext>,
    active: Arc<AtomicBool>,
    calls: Arc<Mutex<()>>,
    done: bool,
}
// SAFETY: The native operation contract permits moving the owner between threads. It
// does not permit simultaneous poll/release of one handle.
unsafe impl Send for OperationFuture {}
impl OperationFuture {
    /// Adopts an operation handle the other side returned.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete operation
    /// table.
    ///
    /// # Safety
    ///
    /// Transfers a unique, valid operation handle produced by a pinned library.
    pub unsafe fn new(handle: OperationHandle) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(handle.vtable)? };
        let table = CheckedOperation::check(table)
            .filter(|_| !handle.state.is_null())
            .ok_or_else(|| Failure::protocol("incomplete operation table"))?;
        Ok(Self {
            handle,
            table,
            wake: Arc::new(WakeContext::new()),
            active: Arc::new(AtomicBool::new(true)),
            calls: Arc::new(Mutex::new(())),
            done: false,
        })
    }
    /// Returns a handle that cancels this operation from elsewhere.
    pub fn cancellation(&self) -> OperationCancellation {
        OperationCancellation {
            state: self.handle.state,
            cancel: self.table.cancel,
            active: Arc::downgrade(&self.active),
            calls: Arc::downgrade(&self.calls),
        }
    }
    /// Asks the producer to cancel the operation.
    ///
    /// # Errors
    ///
    /// Returns the producer's failure.
    pub fn cancel(&mut self) -> Result<(), Failure> {
        self.cancellation().cancel()
    }
}

/// A handle that cancels an [`OperationFuture`] without owning it.
///
/// It does nothing once the operation has completed or been dropped.
#[derive(Clone)]
pub struct OperationCancellation {
    state: *mut std::ffi::c_void,
    cancel: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Status,
    active: std::sync::Weak<AtomicBool>,
    calls: std::sync::Weak<Mutex<()>>,
}
// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for OperationCancellation {}
// SAFETY: as for `Send` above.
unsafe impl Sync for OperationCancellation {}
impl OperationCancellation {
    /// Returns whether the operation is still running.
    pub fn is_active(&self) -> bool {
        self.active
            .upgrade()
            .is_some_and(|active| active.load(Ordering::Acquire))
    }

    /// Asks the producer to cancel the operation, if it is still running.
    ///
    /// # Errors
    ///
    /// Returns the producer's failure.
    pub fn cancel(&self) -> Result<(), Failure> {
        let Some(calls) = self.calls.upgrade() else {
            return Ok(());
        };
        let _call = calls
            .lock_checked("operation call")
            .map_err(|poisoned| Failure::protocol(poisoned.to_string()))?;
        let Some(active) = self.active.upgrade() else {
            return Ok(());
        };
        if !active.load(Ordering::Acquire) {
            return Ok(());
        }
        // SAFETY: `cancel` was checked when the handle was adopted, and the
        // operation is still active, so its state has not been released.
        unsafe { take_status((self.cancel)(self.state)) }
    }
}
impl Future for OperationFuture {
    type Output = Result<ReceivedBytes, Failure>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.done {
            return Poll::Ready(Err(Failure::protocol("future polled after completion")));
        }
        *self.wake.waker.lock_recover() = Some(cx.waker().clone());
        let wake = WakeContext::table(&self.wake);
        let calls = self.calls.clone();
        let _call = match calls.lock_checked("operation call") {
            Ok(call) => call,
            Err(poisoned) => return Poll::Ready(Err(Failure::protocol(poisoned.to_string()))),
        };
        // SAFETY: the vtable was checked when the handle was adopted, and an owned
        // handle's state stays valid until it is released in `Drop`.
        let polled = unsafe { (self.table.poll)(self.handle.state, &wake) };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let reply = unsafe { take_reply(polled.reply) };
        if polled.state == abi::POLL_PENDING && reply.as_ref().is_ok_and(|bytes| bytes.is_empty()) {
            return Poll::Pending;
        }
        self.done = true;
        self.active.store(false, Ordering::Release);
        self.wake.closed.store(true, Ordering::Release);
        Poll::Ready(match polled.state {
            abi::POLL_READY => reply,
            abi::POLL_PENDING => Err(reply
                .err()
                .unwrap_or_else(|| Failure::protocol("pending operation carries output"))),
            _ => Err(Failure::protocol("unknown poll state")),
        })
    }
}
impl Drop for OperationFuture {
    fn drop(&mut self) {
        let _call = self.calls.lock_recover();
        self.active.store(false, Ordering::Release);
        self.wake.closed.store(true, Ordering::Release);
        self.wake.waker.lock_recover().take();
        if !self.done {
            // SAFETY: the vtable was checked when the handle was adopted, and the
            // state is not released yet.
            let _ = unsafe { take_status((self.table.cancel)(self.handle.state)) };
        }
        // SAFETY: the vtable was checked when the handle was adopted; the owned
        // handle is released exactly once, here.
        unsafe { (self.table.release)(self.handle.state) };
    }
}

/// Writes a newly owned handle only to a nonnull output pointer.
///
/// # Safety
/// out must be writable for T. The caller must not already own a value in it.
pub unsafe fn write_out<T>(out: *mut T, value: T) -> Result<(), Failure> {
    if out.is_null() {
        return Err(Failure::protocol("null output pointer"));
    }
    // SAFETY: `out` is non-null, and the caller guarantees it is writable and holds no value.
    unsafe { ptr::write(out, value) };
    Ok(())
}

#[cfg(test)]
mod tests;
