// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The position policy: the producer's rule for ordering its opaque input
//! positions. This extension changes neither base ABI 0.1 nor the single-owner
//! recovery-v1 ABI.

use super::*;

/// Bound of an `inspect` declaration reply.
pub const MAX_DECLARATION_BYTES: usize = 1024 * 1024;
pub const MAX_POSITION_BYTES: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginPositionPolicy {
    pub header: Header,
    /// Immutable declaration of whether the instance has a position policy.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Borrowed immutable policy, or a null table when none was declared.
    pub position_policy:
        Option<unsafe extern "C" fn(*mut c_void, *mut InputPositionPolicy) -> Status>,
}

impl crate::Extension for PluginPositionPolicy {
    const NAME: &'static str = "position policy";
    fn is_well_formed(&self) -> bool {
        self.inspect.is_some() && self.position_policy.is_some()
    }
}

/// Producer-owned immutable comparator, captured at construction. Retain before
/// storing; it stays callable until release without borrowing mutable component
/// state, including during a pending data operation. Graph installation and
/// revocation remain host-owned. Comparisons perform no I/O and return a bounded
/// MessagePack boolean; invalid/incompatible positions and panics remain errors.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputPositionPolicy {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    pub is_after: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, BorrowedBytes) -> Reply>,
}

impl InputPositionPolicy {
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
