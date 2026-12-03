// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Intentionally malformed optional table; metadata scans must not enter it.

mod position_policy_fixture;

use drasi_plugin_sdk::{self as sdk, abi};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

static ENTERED: AtomicBool = AtomicBool::new(false);

fn export() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: OnceLock<sdk::__host::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new(
                "fixture/malformed-position-policy",
                "1",
                position_policy_fixture::factories(),
                vec![drasi_contracts::GraphChangeCodec::schema()],
            )
            .expect("valid fixture definition"),
        )
        .expect("valid fixture export")
    })
}

/// # Safety
/// `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn drasi_plugin_metadata(out: *mut *const abi::Metadata) -> abi::Status {
    sdk::__host::transport::status_boundary(|| unsafe {
        sdk::__host::transport::write_out(out, export().metadata())
    })
}

/// # Safety
/// `out` must be writable and unowned; release the returned handle through its
/// producer callback as required by the plugin ABI.
#[no_mangle]
pub unsafe extern "C" fn drasi_plugin_entry(out: *mut abi::PluginHandle) -> abi::Status {
    ENTERED.store(true, Ordering::Release);
    sdk::__host::transport::status_boundary(|| unsafe { export().entry(out) })
}

#[no_mangle]
pub extern "C" fn drasi_plugin_position_policy() -> *const abi::position_policy::PluginPositionPolicy
{
    static TABLE: OnceLock<abi::position_policy::PluginPositionPolicy> = OnceLock::new();
    std::panic::catch_unwind(|| {
        TABLE.get_or_init(|| {
            let mut table = unsafe { *export().position_policy() };
            table.position_policy = None;
            table
        }) as *const _
    })
    .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn drasi_fixture_entered() -> u8 {
    u8::from(ENTERED.load(Ordering::Acquire))
}
