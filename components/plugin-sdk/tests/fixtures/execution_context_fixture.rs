// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A plugin that carries execution context but advertises no shared
//! telemetry: its telemetry table claims only `CONTEXT`, and it records its
//! own spans with a plugin-local subscriber.

mod execution_context_common;
use drasi_plugin_sdk::{__host::transport, __host::ExportedPlugin, abi};
use std::sync::OnceLock;

fn exported() -> &'static ExportedPlugin {
    static EXPORTED: OnceLock<ExportedPlugin> = OnceLock::new();
    EXPORTED.get_or_init(|| {
        ExportedPlugin::new(execution_context_common::definition().expect("context fixture"))
            .expect("context exports")
    })
}

/// # Safety
/// `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn drasi_plugin_metadata(out: *mut *const abi::Metadata) -> abi::Status {
    transport::status_boundary(|| unsafe { transport::write_out(out, exported().metadata()) })
}

#[no_mangle]
/// # Safety
/// The caller supplies a writable plugin handle.
pub unsafe extern "C" fn drasi_plugin_entry(out: *mut abi::PluginHandle) -> abi::Status {
    transport::status_boundary(|| unsafe { exported().entry(out) })
}

macro_rules! export_tables {
    () => {};
    (telemetry: $symbol:ident => $table:ty $(, $($rest:tt)*)?) => {
        #[no_mangle]
        pub extern "C" fn $symbol() -> *const $table {
            static TABLE: OnceLock<$table> = OnceLock::new();
            std::panic::catch_unwind(|| {
                TABLE.get_or_init(|| {
                    let mut table = unsafe { *exported().telemetry() };
                    table.capabilities = abi::telemetry::CONTEXT;
                    table
                }) as *const $table
            })
            .unwrap_or(std::ptr::null())
        }
        export_tables!($($($rest)*)?);
    };
    ($name:ident: $symbol:ident => $table:ty $(, $($rest:tt)*)?) => {
        #[no_mangle]
        pub extern "C" fn $symbol() -> *const $table {
            std::panic::catch_unwind(|| exported().$name()).unwrap_or(std::ptr::null())
        }
        export_tables!($($($rest)*)?);
    };
}
abi::extensions!(export_tables);
