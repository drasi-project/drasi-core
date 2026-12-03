// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A bootstrap library that exports an incomplete coordination table and
//! omits the other extension tables; the Host refuses it without entering it.

mod bootstrap_fixture;

use drasi_plugin_sdk::{self as sdk, abi};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};

static ENTERED: AtomicBool = AtomicBool::new(false);

fn export() -> &'static sdk::__host::ExportedPlugin {
    static EXPORT: OnceLock<sdk::__host::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| {
        sdk::__host::ExportedPlugin::new(
            sdk::PluginDefinition::new_with_bootstrap(
                "fixture/malformed-bootstrap-coordination",
                "1",
                Vec::new(),
                vec![Arc::new(bootstrap_fixture::Factory { progress: false })],
                vec![drasi_contracts::GraphChangeCodec::schema()],
            )
            .expect("valid fixture definition"),
        )
        .expect("valid export")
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
/// `out` must be writable and unowned; release the returned handle.
#[no_mangle]
pub unsafe extern "C" fn drasi_plugin_entry(out: *mut abi::PluginHandle) -> abi::Status {
    ENTERED.store(true, Ordering::Release);
    sdk::__host::transport::status_boundary(|| unsafe { export().entry(out) })
}

#[no_mangle]
pub extern "C" fn drasi_plugin_bootstrap() -> *const abi::bootstrap::PluginBootstrap {
    export().bootstrap()
}

#[no_mangle]
pub extern "C" fn drasi_plugin_bootstrap_coordination(
) -> *const abi::bootstrap_coordination::PluginBootstrapCoordination {
    static TABLE: OnceLock<abi::bootstrap_coordination::PluginBootstrapCoordination> =
        OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = unsafe { *export().bootstrap_coordination() };
        table.create_bootstrap = None;
        table
    })
}

#[no_mangle]
pub extern "C" fn drasi_fixture_entered() -> u8 {
    u8::from(ENTERED.load(Ordering::Acquire))
}
