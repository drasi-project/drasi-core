// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Source data: transactions, progress, schema discovery and permanent failures.

pub mod failure;
pub(crate) mod progress;
pub(crate) mod schema;
#[doc(hidden)]
pub mod transaction;
