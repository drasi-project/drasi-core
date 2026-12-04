// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! RocksDB index setup for tests: no archive, no direct I/O and a small
//! bounded memory budget.

use std::path::PathBuf;

use crate::{provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions};

/// The memory budget of [`options`] and [`provider`], in bytes.
pub const BUDGET_BYTES: usize = 32 << 20;

/// Index options without archive or direct I/O and a `budget_bytes` memory
/// budget.
///
/// # Panics
///
/// When `budget_bytes` is not a valid memory budget.
#[allow(clippy::expect_used, reason = "test setup with a fixed budget")]
pub fn options_with_budget(budget_bytes: usize) -> RocksIndexOptions {
    RocksIndexOptions::new(
        false,
        false,
        RocksDbMemoryBudget::from_total_budget_bytes(budget_bytes).expect("bounded test storage"),
    )
}

/// Index options without archive or direct I/O and a [`BUDGET_BYTES`] memory
/// budget.
pub fn options() -> RocksIndexOptions {
    options_with_budget(BUDGET_BYTES)
}

/// A provider storing its databases under `path` with [`options`].
pub fn provider(path: impl Into<PathBuf>) -> RocksDbGraphIndexProvider {
    RocksDbGraphIndexProvider::new(path, options())
}
