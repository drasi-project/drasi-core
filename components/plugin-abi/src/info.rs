// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only plugin information: presentation (display name,
//! description, icon) of the plugin and its factories, and build provenance.
//! Hosts may read it without calling the plugin entry. Returned bytes live as
//! long as the library.

use crate::{BorrowedBytes, Header};

pub const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginInfo {
    pub header: Header,
    /// UTF-8 JSON plugin information, bounded by `MAX_METADATA_BYTES`.
    pub manifest: BorrowedBytes,
}

impl crate::Extension for PluginInfo {
    const NAME: &'static str = "plugin information";
    fn is_well_formed(&self) -> bool {
        true
    }
}
