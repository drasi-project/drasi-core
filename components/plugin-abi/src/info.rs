// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional, read-only plugin information: presentation (display name,
//! description, icon) of the plugin and its factories, and build provenance.
//! Hosts may read it without calling the plugin entry. The base plugin metadata
//! and operation tables remain unchanged. Returned bytes live as long as the
//! library.

use crate::{BorrowedBytes, Header};

pub const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginInfoV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// UTF-8 JSON plugin information, bounded by `MAX_METADATA_BYTES`.
    pub manifest: BorrowedBytes,
}

impl crate::Extension for PluginInfoV1 {
    const NAME: &'static str = "plugin information";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION && self.reserved == 0
    }
}
