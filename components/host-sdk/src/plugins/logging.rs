// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The host side of the logging extension: records a loaded library
//! writes through its `log` facade reach this process's logger, and
//! [`set_max_log_level`] changes every loaded library's level after load.

use drasi_contracts::sync::MutexExt;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::__host::transport::take_status;
use std::sync::Mutex;

struct Table(abi::logging::HostLogger);
// SAFETY: The table has no context and a thread-safe callback.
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
    let mut libraries = LIBRARIES.lock_recover();
    let table: &'static Table = Box::leak(Box::new(Table(abi::logging::HostLogger {
        header: abi::Header::new::<abi::logging::HostLogger>(),
        max_level: level_code(log::max_level()),
        context: std::ptr::null_mut(),
        log: Some(forward),
    })));
    let mut plugin = abi::logging::PluginLogger {
        header: abi::Header::new::<abi::logging::PluginLogger>(),
        set_max_level: None,
    };
    // SAFETY: the callback table was validated when it was bound and its context stays retained
    // until release; the call follows the callback's ABI contract.
    unsafe { take_status(entry(&table.0, &mut plugin)) }
        .map_err(|failure| anyhow::anyhow!("logging extension refused: {failure}"))?;
    plugin
        .header
        .validate::<abi::logging::PluginLogger>()
        .map_err(|error| anyhow::anyhow!("invalid plugin logger table: {error}"))?;
    if let Some(setter) = plugin.set_max_level {
        libraries.push(setter);
    }
    Ok(())
}

/// Sets this process's maximum log level (`log::set_max_level`) and changes
/// every dynamically loaded plugin library that installed the host logger to
/// the same level, so their records are filtered inside the library before
/// formatting. Libraries loaded later receive the level at load. Statically
/// linked plugins share this process's `log` facade and follow
/// `log::set_max_level` directly.
///
/// Every library is updated even when one refuses; the refusals are reported
/// together.
pub fn set_max_log_level(level: log::LevelFilter) -> anyhow::Result<()> {
    let libraries = LIBRARIES.lock_recover();
    log::set_max_level(level);
    let code = level_code(level);
    let refusals: Vec<String> = libraries
        .iter()
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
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
            // SAFETY: the plugin borrows `len` readable bytes for this call.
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
