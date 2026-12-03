// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional host logger. A dynamically loaded library has its own `log`
//! facade state with no logger installed, so the host hands each library a
//! callback once, right after loading it, and the plugin SDK installs a
//! forwarding logger. Records then reach the host's logger with their level,
//! target and message. In return the library fills a plugin-owned table whose
//! `set_max_level` lets the host change the library's level after load. A
//! library that does not export the symbol simply has no host logger.

use super::*;

/// The NUL-terminated name of the exported [`InstallFn`].
pub const SYMBOL: &[u8] = b"drasi_plugin_logging\0";
/// Installs the borrowed host table, which the plugin copies, and on success
/// writes the plugin's [`PluginLogger`] to the second argument. Nothing is
/// written on failure.
pub type InstallFn = unsafe extern "C" fn(*const HostLogger, *mut PluginLogger) -> Status;
/// Changes the most verbose level the library forwards to the host.
pub type SetMaxLevelFn = unsafe extern "C" fn(u32) -> Status;

/// Record levels, ordered like the `log` facade. `OFF` disables forwarding.
pub mod level {
    /// Forwards nothing.
    pub const OFF: u32 = 0;
    /// Errors only.
    pub const ERROR: u32 = 1;
    /// Warnings and more severe.
    pub const WARN: u32 = 2;
    /// Information and more severe.
    pub const INFO: u32 = 3;
    /// Debug records and more severe.
    pub const DEBUG: u32 = 4;
    /// Every record.
    pub const TRACE: u32 = 5;
}

/// Host-owned and valid for the process lifetime (libraries are pinned).
/// `log` is synchronous, bounded and callable from any thread; it never
/// waits for I/O capacity on the plugin's behalf and must contain panics.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostLogger {
    /// The table's version header.
    pub header: Header,
    /// The most verbose level the host records when the library is loaded.
    pub max_level: u32,
    /// Host-owned state passed to `log`.
    pub context: *mut c_void,
    /// Level, UTF-8 target and UTF-8 message, each borrowed for the call.
    pub log: Option<unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes, BorrowedBytes)>,
}

/// Plugin-owned and valid for the process lifetime, written by a successful
/// install. `set_max_level` is synchronous, callable from any thread at any
/// time after install, and contains panics; it refuses a code outside
/// [`level`] with `INVALID_ARGUMENT` and leaves the level unchanged.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginLogger {
    /// The table's version header.
    pub header: Header,
    /// Sets the most verbose [`level`] the library forwards.
    pub set_max_level: Option<SetMaxLevelFn>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_logger_table_layout_is_frozen() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<HostLogger>(), 24 + 2 * pointer);
    }

    #[test]
    fn plugin_logger_table_layout_is_frozen() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginLogger>(), 16 + pointer);
        assert_eq!(std::mem::offset_of!(PluginLogger, set_max_level), 16);
    }
}
