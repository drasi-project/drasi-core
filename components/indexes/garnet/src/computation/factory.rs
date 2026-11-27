// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The in-process `drasi.garnet/indexes` provider factory.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_computation_contracts::ImplementationIdentity;
use drasi_computation_plugin_sdk::{
    ConfigDefinition, ConfigOption, ConfigType, IndexProviderFactory, IndexProviderRequest,
    PluginDefinition, ProviderCategory, ProviderFactory, ProviderFactoryMetadata,
};
use drasi_core::computation::ComputationIndexProvider;
use serde_json::Value;

use super::GarnetComputationProvider;

/// The provider kind.
pub const GARNET_INDEXES: &str = "drasi.garnet/indexes";
pub const CONFIGURATION_VERSION: u32 = 1;

/// The static-only plugin publishing [`GarnetIndexFactory`].
pub fn plugin() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        vec![ProviderFactory::Indexes(Arc::new(GarnetIndexFactory))],
    )
}

fn configuration() -> anyhow::Result<ConfigDefinition> {
    ConfigDefinition::try_new([
        ConfigOption::new(
            "connectionString",
            ConfigType::String,
            true,
            "Redis or Garnet connection URL, such as redis://host:6379. It may contain a \
             password, so supply it through a reference.",
        ),
        ConfigOption::new(
            "enableArchive",
            ConfigType::Boolean,
            false,
            "Keep the archive index for point-in-time queries.",
        )
        .default(Value::from(false)),
    ])
}

/// Creates [`GarnetComputationProvider`]s.
pub struct GarnetIndexFactory;

fn settings(configuration: &Value) -> anyhow::Result<(String, bool)> {
    let connection = configuration
        .get("connectionString")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Garnet indexes require a nonempty connectionString"))?;
    anyhow::ensure!(
        connection.starts_with("redis://") || connection.starts_with("rediss://"),
        "Garnet connectionString must be a redis:// or rediss:// URL"
    );
    let archive = configuration
        .get("enableArchive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok((connection.to_owned(), archive))
}

#[async_trait]
impl IndexProviderFactory for GarnetIndexFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new(GARNET_INDEXES, "1")
                .expect("valid Garnet index provider identity"),
            ProviderCategory::Indexes,
            CONFIGURATION_VERSION,
            &configuration().expect("valid Garnet index configuration"),
        )
    }

    fn validate(&self, request: &IndexProviderRequest) -> anyhow::Result<()> {
        settings(&request.request.configuration).map(|_| ())
    }

    async fn create(
        &self,
        request: &IndexProviderRequest,
    ) -> anyhow::Result<Arc<dyn ComputationIndexProvider>> {
        let (connection, archive) = settings(&request.request.configuration)?;
        Ok(Arc::new(GarnetComputationProvider::new(
            connection, archive,
        )))
    }
}
