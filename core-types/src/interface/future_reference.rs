// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::models::{ElementReference, ElementTimestamp};
use serde::{Deserialize, Serialize};

/// A scheduled future re-evaluation of an element.
#[derive(Debug, Clone, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct FutureElementRef {
    /// The element to re-evaluate.
    pub element_ref: ElementReference,
    /// The transaction time of the change that scheduled it.
    pub original_time: ElementTimestamp,
    /// When the re-evaluation is due, in milliseconds since the Unix epoch.
    pub due_time: ElementTimestamp,
    /// The grouping signature of the row that scheduled it.
    pub group_signature: u64,
}
