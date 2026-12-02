// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional position policy: the producer's rule for ordering its opaque input
//! positions. This extension changes neither base ABI 0.1 nor the single-owner
//! recovery-v1 ABI.

use super::*;

pub const VERSION: u32 = 1;
/// Bound of an `inspect` declaration reply.
pub const MAX_DECLARATION_BYTES: usize = 1024 * 1024;
pub const MAX_POSITION_BYTES: usize = 65_536;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginPositionPolicyV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// Immutable declaration of whether the instance has a position policy.
    pub inspect: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Borrowed immutable policy, or a null table when none was declared.
    pub position_policy:
        Option<unsafe extern "C" fn(*mut c_void, *mut InputPositionPolicyV1) -> Status>,
}

impl crate::Extension for PluginPositionPolicyV1 {
    const NAME: &'static str = "position policy";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION
            && self.reserved == 0
            && self.inspect.is_some()
            && self.position_policy.is_some()
    }
}

/// Producer-owned immutable comparator, captured at construction. Retain before
/// storing; it stays callable until release without borrowing mutable component
/// state, including during a pending data operation. Graph installation and
/// revocation remain host-owned. Comparisons perform no I/O and return a bounded
/// MessagePack boolean; invalid/incompatible positions and panics remain errors.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputPositionPolicyV1 {
    pub header: Header,
    pub context: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub describe: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    pub is_after: Option<unsafe extern "C" fn(*mut c_void, BorrowedBytes, BorrowedBytes) -> Reply>,
}

impl InputPositionPolicyV1 {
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
        assert_eq!(size_of::<PluginPositionPolicyV1>(), 24 + 2 * pointer);
        assert_eq!(size_of::<InputPositionPolicyV1>(), 16 + 5 * pointer);
        assert_eq!(size_of::<recovery::PluginRecoveryV1>(), 24 + pointer);
        assert_eq!(size_of::<recovery::SourceProgressV1>(), 16 + 6 * pointer);
        assert_eq!(
            size_of::<recovery::ProgressSubscriptionV1>(),
            16 + 4 * pointer
        );
        assert_eq!(size_of::<ComponentVTable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.1.0");
        assert_eq!(WIRE_VERSION, 1);
        assert!(InputPositionPolicyV1::null().context.is_null());
    }
}
