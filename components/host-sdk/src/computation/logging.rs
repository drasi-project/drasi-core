// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The host side of the native logging extension: records a loaded library
//! writes through its `log` facade reach this process's logger, and
//! [`set_max_log_level`] changes every loaded library's level after load.

use drasi_computation_plugin_abi as abi;
use drasi_computation_plugin_sdk::transport::take_status;
use std::sync::{Mutex, PoisonError};

struct Table(abi::logging::HostLoggerV1);
// The table has no context and a thread-safe callback.
unsafe impl Sync for Table {}

/// The level setters of loaded libraries that installed the host logger.
/// Libraries are pinned for the process lifetime, so their function pointers
/// stay valid. The lock also orders installs against level changes, so a
/// library loaded during a change never keeps the previous level.
static LIBRARIES: Mutex<Vec<abi::logging::SetMaxLevelFn>> = Mutex::new(Vec::new());

/// Gives a freshly loaded library the host logger. The table must outlive
/// the library, which is pinned for the process lifetime, so it is built
/// once per load with the host's level at that time and leaked.
pub(super) fn install(entry: abi::logging::InstallFn) -> anyhow::Result<()> {
    let mut libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
    let table: &'static Table = Box::leak(Box::new(Table(abi::logging::HostLoggerV1 {
        header: abi::Header::new::<abi::logging::HostLoggerV1>(),
        version: abi::logging::VERSION,
        max_level: level_code(log::max_level()),
        context: std::ptr::null_mut(),
        log: Some(forward),
    })));
    let mut plugin = abi::logging::PluginLoggerV1 {
        header: abi::Header::new::<abi::logging::PluginLoggerV1>(),
        version: 0,
        reserved: 0,
        set_max_level: None,
    };
    unsafe { take_status(entry(&table.0, &mut plugin)) }
        .map_err(|failure| anyhow::anyhow!("native logging extension refused: {failure}"))?;
    plugin
        .header
        .validate::<abi::logging::PluginLoggerV1>()
        .map_err(|error| anyhow::anyhow!("invalid plugin logger table: {error}"))?;
    anyhow::ensure!(
        plugin.version == abi::logging::VERSION,
        "unsupported plugin logger table version {}",
        plugin.version
    );
    if let Some(setter) = plugin.set_max_level {
        libraries.push(setter);
    }
    Ok(())
}

/// Sets this process's maximum log level (`log::set_max_level`) and changes
/// every dynamically loaded native library that installed the host logger to
/// the same level, so their records are filtered inside the library before
/// formatting. Libraries loaded later receive the level at load. Statically
/// linked plugins share this process's `log` facade and follow
/// `log::set_max_level` directly.
///
/// Every library is updated even when one refuses; the refusals are reported
/// together.
pub fn set_max_log_level(level: log::LevelFilter) -> anyhow::Result<()> {
    let libraries = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
    log::set_max_level(level);
    let code = level_code(level);
    let refusals: Vec<String> = libraries
        .iter()
        .filter_map(|setter| unsafe { take_status(setter(code)) }.err())
        .map(|failure| failure.to_string())
        .collect();
    anyhow::ensure!(
        refusals.is_empty(),
        "plugin libraries refused log level {level}: {}",
        refusals.join("; ")
    );
    Ok(())
}

fn level_code(filter: log::LevelFilter) -> u32 {
    match filter {
        log::LevelFilter::Off => abi::logging::level::OFF,
        log::LevelFilter::Error => abi::logging::level::ERROR,
        log::LevelFilter::Warn => abi::logging::level::WARN,
        log::LevelFilter::Info => abi::logging::level::INFO,
        log::LevelFilter::Debug => abi::logging::level::DEBUG,
        log::LevelFilter::Trace => abi::logging::level::TRACE,
    }
}

unsafe extern "C" fn forward(
    _context: *mut std::ffi::c_void,
    level: u32,
    target: abi::BorrowedBytes,
    message: abi::BorrowedBytes,
) {
    let _ = std::panic::catch_unwind(|| {
        let level = match level {
            abi::logging::level::ERROR => log::Level::Error,
            abi::logging::level::WARN => log::Level::Warn,
            abi::logging::level::INFO => log::Level::Info,
            abi::logging::level::DEBUG => log::Level::Debug,
            abi::logging::level::TRACE => log::Level::Trace,
            _ => return,
        };
        let text = |bytes: abi::BorrowedBytes| {
            if bytes.len == 0 || bytes.data.is_null() {
                return std::borrow::Cow::Borrowed("");
            }
            // Safety: the plugin borrows `len` readable bytes for this call.
            String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes.data, bytes.len) })
        };
        let target = text(target);
        let message = text(message);
        log::logger().log(
            &log::Record::builder()
                .level(level)
                .target(&target)
                .args(format_args!("{message}"))
                .build(),
        );
    });
}
