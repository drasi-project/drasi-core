// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::IndexError;
use thiserror::Error;

/// A source middleware failed to process a change.
#[derive(Error, Debug, PartialEq)]
pub enum MiddlewareError {
    /// The change could not be processed.
    #[error("Error processing source change: {0}")]
    SourceChangeError(String),

    /// The element index failed.
    #[error("Error processing source change: {0}")]
    IndexError(IndexError),
}

impl From<IndexError> for MiddlewareError {
    fn from(val: IndexError) -> Self {
        MiddlewareError::IndexError(val)
    }
}

/// A source middleware could not be created.
#[derive(Error, Debug)]
pub enum MiddlewareSetupError {
    /// The middleware's configuration is invalid.
    #[error("Invalid configuration: {0}")]
    InvalidConfiguration(String),
    /// No middleware registry is available.
    #[error("No registry found for middleware")]
    NoRegistry,
}
