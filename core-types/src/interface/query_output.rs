// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a query in a plugin asks its host about its output.

use std::num::NonZeroUsize;

use super::IndexError;

/// A single row mutation: upsert if data is `Some`, delete if `None`.
#[derive(Debug, Clone)]
pub struct RowMutation<'a> {
    /// Stable row identifier (hash of the row's key columns).
    pub row_signature: u64,
    /// Serialized row data for upsert, or `None` for delete.
    pub data: Option<&'a [u8]>,
}

/// Bounds one read's record count and stored payload bytes. A first record larger
/// than the byte limit is returned alone so paging always makes progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboxPageLimits {
    /// The most records in one page.
    pub max_records: NonZeroUsize,
    /// The most stored payload bytes in one page, except a lone first record.
    pub max_bytes: NonZeroUsize,
}

impl OutboxPageLimits {
    /// Returns whether a page holding `records` records of `bytes` bytes can take
    /// one more record of `next_bytes` bytes.
    pub fn admits(&self, records: usize, bytes: usize, next_bytes: usize) -> bool {
        records < self.max_records.get()
            && (records == 0
                || (bytes <= self.max_bytes.get() && next_bytes <= self.max_bytes.get() - bytes))
    }

    /// Checks that a page read from storage respects these limits.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::CorruptedData`] when it does not.
    pub fn validate_page(&self, entries: &[(u64, Vec<u8>)]) -> Result<(), IndexError> {
        let mut bytes = 0;
        for (records, (_, value)) in entries.iter().enumerate() {
            if !self.admits(records, bytes, value.len()) {
                return Err(IndexError::CorruptedData);
            }
            bytes += value.len();
        }
        Ok(())
    }
}
