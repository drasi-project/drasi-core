// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional, read-only plugin information: presentation (display name,
//! description, icon) of the plugin and its factories, and build provenance.
//! Hosts may read it without calling the plugin entry. The base plugin metadata
//! and operation tables remain unchanged. Returned bytes live as long as the
//! library.

use crate::{BorrowedBytes, Header};

pub const VERSION: u32 = 1;
pub const SYMBOL: &[u8] = b"drasi_computation_plugin_info_v1\0";

#[repr(C)]
pub struct PluginInfoV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// UTF-8 JSON plugin information, bounded by `MAX_METADATA_BYTES`.
    pub manifest: BorrowedBytes,
}

pub type InfoFn = unsafe extern "C" fn() -> *const PluginInfoV1;
