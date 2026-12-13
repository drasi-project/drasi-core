// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only source recovery: a source reads its subscribers' saved progress.
//! All handles obey the base producer-side ownership rules.

use super::*;

/// The largest encoded progress description or snapshot, in bytes.
pub const MAX_PROGRESS_BYTES: usize = 1024 * 1024;
/// The most subscriber entries in one progress snapshot.
pub const MAX_PROGRESS_ENTRIES: usize = 4096;
/// The most progress subscriptions one source may hold at once.
pub const MAX_SUBSCRIPTIONS: usize = 16;

/// The source-recovery extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginRecovery {
    /// The table's version header.
    pub header: Header,
    /// Returns the instance's immutable recovery declaration; it does not
    /// prove a Host transaction owner.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
}

impl crate::Extension for PluginRecovery {
    const NAME: &'static str = "recovery";
    fn is_well_formed(&self) -> bool {
        self.inspect.is_some()
    }
}

/// The Host's view of a source's subscriber progress, borrowed.
///
/// Retain it before storing. Synchronous reads are bounded and perform no
/// I/O. There is no write, acknowledge, reset or commit operation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceProgress {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the progress owner's description as bounded MessagePack.
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Returns the subscribers' saved progress as a bounded MessagePack snapshot.
    pub snapshot: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Opens a [`ProgressSubscription`]; on success the out table is owned by the
    /// caller.
    pub subscribe: Option<unsafe extern "C" fn(*mut c_void, *mut ProgressSubscription) -> Status>,
}

/// A progress subscription, owned by the caller after a successful subscribe.
///
/// Release it exactly once. Reads mark state observed. Wait returns empty success when state differs from
/// the last observation; cancelling a wait never consumes an observation.
/// One pending wait per subscription; all reads/waits fail after revocation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProgressSubscription {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Releases the subscription; called exactly once.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the current progress snapshot and marks it observed.
    pub snapshot: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Begins a wait for progress that differs from the last observation; on
    /// success the out handle owns the operation.
    pub wait: Option<unsafe extern "C" fn(*mut c_void, *mut OperationHandle) -> Status>,
}

impl ProgressSubscription {
    /// Returns an empty subscription, the value an out parameter holds until a
    /// call succeeds.
    pub const fn null() -> Self {
        Self {
            header: Header::new::<Self>(),
            context: ptr::null_mut(),
            release: None,
            snapshot: None,
            wait: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_extension_does_not_change_existing_tables() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginRecovery>(), 16 + pointer);
        assert_eq!(size_of::<SourceProgress>(), 16 + 6 * pointer);
        assert_eq!(size_of::<ProgressSubscription>(), 16 + 4 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
    }
}
