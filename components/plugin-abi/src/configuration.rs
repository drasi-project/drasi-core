// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Optional, read-only configuration descriptions. The base plugin metadata and
//! operation tables remain unchanged. Returned bytes live as long as the library.

use crate::{BorrowedBytes, Header};

pub const VERSION: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigurationMetadataV1 {
    pub header: Header,
    pub version: u32,
    pub reserved: u32,
    /// UTF-8 JSON configuration descriptions, bounded by `MAX_METADATA_BYTES`.
    pub manifest: BorrowedBytes,
}

impl crate::Extension for ConfigurationMetadataV1 {
    const NAME: &'static str = "configuration-description";
    fn is_well_formed(&self) -> bool {
        self.version == VERSION && self.reserved == 0
    }
}
