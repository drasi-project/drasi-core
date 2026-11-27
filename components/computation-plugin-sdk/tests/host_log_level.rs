// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The host changes a library's forwarding level after install through the
//! plugin table the install returns. This target installs the process's
//! `log` logger, so it is a separate test binary.

use drasi_computation_plugin_sdk::{abi, diagnostics, log, transport};
use std::sync::Mutex;

static FORWARDED: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

unsafe extern "C" fn record(
    _context: *mut std::ffi::c_void,
    level: u32,
    _target: abi::BorrowedBytes,
    message: abi::BorrowedBytes,
) {
    let message = unsafe { std::slice::from_raw_parts(message.data, message.len) };
    FORWARDED
        .lock()
        .expect("forwarded records")
        .push((level, String::from_utf8_lossy(message).into_owned()));
}

fn forwarded() -> Vec<(u32, String)> {
    std::mem::take(&mut *FORWARDED.lock().expect("forwarded records"))
}

#[test]
fn the_host_changes_the_forwarding_level_after_install() {
    struct Host(abi::logging::HostLoggerV1);
    // No context and a thread-safe callback.
    unsafe impl Sync for Host {}
    static HOST: Host = Host(abi::logging::HostLoggerV1 {
        header: abi::Header::new::<abi::logging::HostLoggerV1>(),
        version: abi::logging::VERSION,
        max_level: abi::logging::level::WARN,
        context: std::ptr::null_mut(),
        log: Some(record),
    });
    let mut table = std::mem::MaybeUninit::<abi::logging::PluginLoggerV1>::uninit();
    unsafe { diagnostics::install_host_logger(&HOST.0, table.as_mut_ptr()) }.unwrap();
    let table = unsafe { table.assume_init() };
    table
        .header
        .validate::<abi::logging::PluginLoggerV1>()
        .unwrap();
    assert_eq!(table.version, abi::logging::VERSION);
    let set = table.set_max_level.expect("level setter");
    let set = |code| unsafe { transport::take_status(set(code)) };

    assert_eq!(log::max_level(), log::LevelFilter::Warn);
    log::info!("before");
    log::warn!("warned");
    assert_eq!(forwarded(), [(abi::logging::level::WARN, "warned".into())]);

    set(abi::logging::level::DEBUG).unwrap();
    assert_eq!(log::max_level(), log::LevelFilter::Debug);
    log::debug!("raised");
    log::trace!("hidden");
    assert_eq!(forwarded(), [(abi::logging::level::DEBUG, "raised".into())]);

    let refused = set(abi::logging::level::TRACE + 1).unwrap_err();
    assert_eq!(refused.code, abi::status::INVALID_ARGUMENT);
    assert_eq!(log::max_level(), log::LevelFilter::Debug);

    set(abi::logging::level::OFF).unwrap();
    assert_eq!(log::max_level(), log::LevelFilter::Off);
    log::error!("silenced");
    assert!(forwarded().is_empty());
}
