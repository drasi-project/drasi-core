// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only configuration descriptions. Returned bytes live as long as the library.

use crate::{BorrowedBytes, Header};

/// The version of the configuration description manifest.
pub const VERSION: u32 = 1;

/// The configuration-description extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigurationMetadata {
    /// The table's version header.
    pub header: Header,
    /// UTF-8 JSON configuration descriptions, bounded by `MAX_METADATA_BYTES`.
    pub manifest: BorrowedBytes,
}

impl crate::Extension for ConfigurationMetadata {
    const NAME: &'static str = "configuration description";
    fn is_well_formed(&self) -> bool {
        true
    }
}
