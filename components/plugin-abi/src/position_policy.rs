// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The position policy: the producer's rule for ordering its opaque input
//! positions. The extension leaves the base and recovery tables unchanged.

use super::*;

/// The largest `inspect` declaration reply, in bytes.
pub const MAX_DECLARATION_BYTES: usize = 1024 * 1024;
/// The longest encoded position, in bytes.
pub const MAX_POSITION_BYTES: usize = 65_536;

/// The position-policy extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginPositionPolicy {
    /// The table's version header.
    pub header: Header,
    /// Returns the instance's immutable declaration of whether it has a
    /// position policy.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Writes the instance's immutable policy table, borrowed, to the out
    /// parameter, or a null table when none was declared.
    pub position_policy:
        Option<unsafe extern "C" fn(*mut c_void, *mut InputPositionPolicy) -> Status>,
}

impl crate::Extension for PluginPositionPolicy {
    const NAME: &'static str = "position policy";
    fn is_well_formed(&self) -> bool {
        self.inspect.is_some() && self.position_policy.is_some()
    }
}

/// A producer-owned, immutable position comparator, captured at construction.
///
/// Retain it before storing; it stays callable until release without borrowing mutable component
/// state, including during a pending data operation. Graph installation and
/// revocation remain host-owned. Comparisons perform no I/O and return a bounded
/// MessagePack boolean; invalid/incompatible positions and panics remain errors.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputPositionPolicy {
    /// The table's version header.
    pub header: Header,
    /// Producer-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Returns the policy's description as bounded MessagePack.
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Returns, as a MessagePack bool, whether the first position is after the
    /// second.
    pub is_after: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, BorrowedBytes) -> Reply>,
}

impl InputPositionPolicy {
    /// Returns an empty policy, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            header: Header::new::<Self>(),
            context: ptr::null_mut(),
            retain: None,
            release: None,
            describe: None,
            is_after: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_policy_preserves_base_and_single_owner_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginPositionPolicy>(), 16 + 2 * pointer);
        assert_eq!(size_of::<InputPositionPolicy>(), 16 + 5 * pointer);
        assert_eq!(size_of::<recovery::PluginRecovery>(), 16 + pointer);
        assert_eq!(size_of::<recovery::SourceProgress>(), 16 + 6 * pointer);
        assert_eq!(
            size_of::<recovery::ProgressSubscription>(),
            16 + 4 * pointer
        );
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
        assert!(InputPositionPolicy::null().context.is_null());
    }
}
