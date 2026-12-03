// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Operator-visible output from plugins.
//!
//! Plugins write diagnostics and operator output with the [`log`] facade
//! (re-exported as `drasi_plugin_sdk::log`). Statically linked,
//! the plugin shares the host's facade. Loaded as a library, the plugin has
//! its own facade state; the exported library installs a logger that forwards
//! every enabled record to the host's logger through the ABI's
//! [`abi::logging`] table, so the same `log::info!` reaches the host either
//! way. A host that does not install a logger leaves the library's facade
//! disabled, exactly as an application without a logger would.
//!
//! The library has a single `log` logger, shared with telemetry: a
//! record written inside a component's telemetry scope is captured for that
//! component, and every other record is forwarded to the host's logger.
//!
//! The host can change a loaded library's level after load through the
//! plugin table the install returns (`drasi_host_sdk::plugins::
//! set_max_log_level` does this for every loaded library). A statically
//! linked plugin follows the host's `log::set_max_level` directly.

use crate::{abi, transport::Failure};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    OnceLock,
};

struct HostLogger {
    table: abi::logging::HostLogger,
    // Native telemetry can raise the library's global maximum level, so the
    // host's own level is kept separately, as a level code.
    level: AtomicU32,
}

// SAFETY: The table is host-owned for the process lifetime and its callback is
// callable from any thread.
unsafe impl Send for HostLogger {}
// SAFETY: as for `Send` above.
unsafe impl Sync for HostLogger {}

static HOST_LOGGER: OnceLock<HostLogger> = OnceLock::new();

impl log::Log for HostLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= level_filter(self.level.load(Ordering::Relaxed))
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let Some(callback) = self.table.log else {
            return;
        };
        let message = record.args().to_string();
        let target = record.target();
        // SAFETY: the host guarantees the callback and its context for the
        // process lifetime; both byte strings are borrowed for the call.
        unsafe {
            callback(
                self.table.context,
                level_code(record.level()),
                abi::BorrowedBytes::new(target.as_bytes()),
                abi::BorrowedBytes::new(message.as_bytes()),
            )
        };
    }

    fn flush(&self) {}
}

fn level_code(level: log::Level) -> u32 {
    match level {
        log::Level::Error => abi::logging::level::ERROR,
        log::Level::Warn => abi::logging::level::WARN,
        log::Level::Info => abi::logging::level::INFO,
        log::Level::Debug => abi::logging::level::DEBUG,
        log::Level::Trace => abi::logging::level::TRACE,
    }
}

fn level_code_of(filter: log::LevelFilter) -> u32 {
    filter
        .to_level()
        .map_or(abi::logging::level::OFF, level_code)
}

fn level_filter(code: u32) -> log::LevelFilter {
    match code {
        abi::logging::level::ERROR => log::LevelFilter::Error,
        abi::logging::level::WARN => log::LevelFilter::Warn,
        abi::logging::level::INFO => log::LevelFilter::Info,
        abi::logging::level::DEBUG => log::LevelFilter::Debug,
        code if code >= abi::logging::level::TRACE => log::LevelFilter::Trace,
        _ => log::LevelFilter::Off,
    }
}

static PLUGIN_LOGGER: abi::logging::PluginLogger = abi::logging::PluginLogger {
    header: abi::Header::new::<abi::logging::PluginLogger>(),
    set_max_level: Some(set_max_level_boundary),
};

/// Installs the host's logger as this library's `log` logger and writes the
/// library's plugin table to `out`. Called once by the host through the
/// exported `drasi_plugin_logging`; a repeated call keeps the
/// first host table.
///
/// # Safety
/// `table` must point to a valid [`abi::logging::HostLogger`] that, with its
/// context, stays valid for the process lifetime. `out` must be writable for
/// an [`abi::logging::PluginLogger`].
#[doc(hidden)]
pub unsafe fn install_host_logger(
    table: *const abi::logging::HostLogger,
    out: *mut abi::logging::PluginLogger,
) -> Result<(), Failure> {
    // SAFETY: the host passes null or a logger table that outlives the plugin.
    let table = unsafe { table.as_ref() }
        .copied()
        .ok_or_else(|| Failure::protocol("missing host logger table"))?;
    table
        .header
        .validate::<abi::logging::HostLogger>()
        .map_err(|error| Failure::protocol(error.to_string()))?;
    if table.log.is_none() {
        return Err(Failure::protocol("unsupported host logger table"));
    }
    if out.is_null() {
        return Err(Failure::protocol("missing plugin logger table"));
    }
    let mut installed = false;
    HOST_LOGGER.get_or_init(|| {
        installed = true;
        HostLogger {
            table,
            level: AtomicU32::new(level_code_of(level_filter(table.max_level))),
        }
    });
    if installed {
        apply_max_level();
    }
    // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be writable
    // and unowned, and `write_out` refuses null.
    unsafe { crate::transport::write_out(out, PLUGIN_LOGGER) }
}

/// Changes the most verbose level forwarded to the host's logger. Refuses a
/// code outside [`abi::logging::level`] and a library without a host logger.
fn set_host_max_level(code: u32) -> Result<(), Failure> {
    if code > abi::logging::level::TRACE {
        return Err(Failure::new(
            abi::status::INVALID_ARGUMENT,
            format!("unknown log level code {code}"),
        ));
    }
    let logger = HOST_LOGGER
        .get()
        .ok_or_else(|| Failure::new(abi::status::CLOSED, "no host logger is installed"))?;
    logger.level.store(code, Ordering::Relaxed);
    apply_max_level();
    Ok(())
}

unsafe extern "C" fn set_max_level_boundary(code: u32) -> abi::Status {
    crate::transport::status_boundary(|| set_host_max_level(code))
}

/// Sets the library's global level to the host's, unless telemetry has
/// raised it to capture every scoped record, and only while the library's
/// logger is the SDK's.
fn apply_max_level() {
    let Some(logger) = HOST_LOGGER.get() else {
        return;
    };
    if crate::telemetry::capture::install_logger().is_ok() {
        let host = level_filter(logger.level.load(Ordering::Relaxed));
        log::set_max_level(host.max(crate::telemetry::bridge::telemetry_level_floor()));
    }
}

/// Returns the host's logger, once the host has installed one.
pub(crate) fn host_logger() -> Option<&'static dyn log::Log> {
    HOST_LOGGER.get().map(|logger| logger as &dyn log::Log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_codes_round_trip_through_the_host_table() {
        for level in [
            log::Level::Error,
            log::Level::Warn,
            log::Level::Info,
            log::Level::Debug,
            log::Level::Trace,
        ] {
            assert_eq!(level_filter(level_code(level)), level.to_level_filter());
        }
        assert_eq!(
            level_filter(abi::logging::level::OFF),
            log::LevelFilter::Off
        );
    }

    // This test binary never installs a host logger; the installed path is
    // covered by tests/host_log_level.rs, which owns its process's logger.
    #[test]
    fn level_changes_refuse_unknown_codes_and_a_missing_host_logger() {
        let status = unsafe { set_max_level_boundary(abi::logging::level::TRACE + 1) };
        assert_eq!(status.code, abi::status::INVALID_ARGUMENT);
        assert!(unsafe { crate::transport::take_status(status) }.is_err());
        let status = unsafe { set_max_level_boundary(abi::logging::level::INFO) };
        assert_eq!(status.code, abi::status::CLOSED);
        assert!(unsafe { crate::transport::take_status(status) }.is_err());
    }
}
