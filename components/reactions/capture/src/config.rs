// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The capture reaction's configuration.

use drasi_plugin_sdk::contracts::PermanentFailurePolicy;
use serde::{Deserialize, Serialize};

pub(crate) fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    // The reaction keeps no state of its own: it writes to the file from
    // where its input resumes, so a changed file or mode only rebuilds it.
    Schema::new([
        Field::new(
            "path",
            String,
            true,
            "Nonempty output file path; its parent directory must already exist.",
        )
        .change(Runtime),
        Field::new(
            "append",
            Boolean,
            false,
            "Append to the file instead of truncating it when the component starts.",
        )
        .default(false)
        .change(Runtime),
        Field::on_permanent_failure(),
    ])
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Configuration {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) append: bool,
    #[serde(default)]
    pub(crate) on_permanent_failure: PermanentFailurePolicy,
}

impl Configuration {
    pub(crate) fn parse(configuration: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(configuration)?;
        drasi_plugin_sdk::contracts::ConfigurationRefusal::ensure(
            !configuration.path.is_empty(),
            "path",
            "capture path must not be empty",
        )?;
        Ok(configuration)
    }
}
