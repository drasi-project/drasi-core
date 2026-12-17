// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The file secret store's configuration and its published schema.

use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal};
use drasi_plugin_sdk::ProviderCreateRequest;
use std::path::PathBuf;

/// The published configuration. The secret store keeps no data of its own,
/// so `path` is `runtime`: a new path builds the secret store again.
pub(crate) fn definition() -> Schema {
    Schema::new([Field::new(
        "path",
        ValueType::String,
        true,
        "Path of a JSON file whose top-level object maps secret names to string values. \
         The file is read when the secret store opens and again at every request, so a \
         changed value is used by the next request. A change of path builds the secret \
         store again.",
    )
    .change(ChangeClass::Runtime)])
}

/// The parsed configuration of one file secret store.
pub(crate) struct FileSecretStoreConfig {
    pub(crate) path: PathBuf,
}

impl FileSecretStoreConfig {
    /// Parses a request the SDK has already checked against [`definition`],
    /// adding the rule the schema cannot express: the path is not blank.
    pub(crate) fn parse(request: &ProviderCreateRequest) -> anyhow::Result<Self> {
        let path = request.configuration["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| {
                ConfigurationRefusal::at("path", "the file secret store requires a nonempty path")
            })?;
        Ok(Self {
            path: PathBuf::from(path),
        })
    }
}
