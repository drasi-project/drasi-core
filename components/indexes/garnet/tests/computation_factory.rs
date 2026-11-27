// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(feature = "computation")]

use drasi_computation_contracts::ImplementationIdentity;
use drasi_computation_plugin_sdk::{IndexProviderRequest, ProviderCreateRequest, ProviderScope};
use drasi_index_garnet::computation::{plugin, CONFIGURATION_VERSION, GARNET_INDEXES};
use serde_json::json;

fn request(configuration: serde_json::Value) -> IndexProviderRequest {
    IndexProviderRequest {
        request: ProviderCreateRequest {
            implementation: ImplementationIdentity::try_new(GARNET_INDEXES, "1")
                .expect("valid identity"),
            configuration_version: CONFIGURATION_VERSION,
            configuration,
            scope: ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "indexes".into(),
            },
        },
        storage_root: None,
    }
}

#[tokio::test]
async fn factory_validates_connections_without_connecting() -> anyhow::Result<()> {
    let mut definition = plugin()?;
    let providers = definition.split_index_providers();
    assert_eq!(providers.len(), 1);
    assert!(!providers[0].0.volatile);
    let factory = &providers[0].1;
    let provider = factory
        .create(&request(json!({"connectionString": "redis://127.0.0.1:1"})))
        .await?;
    assert!(!provider.is_volatile());
    for invalid in [json!({}), json!({"connectionString": "http://x"})] {
        assert!(factory.validate(&request(invalid)).is_err());
    }
    Ok(())
}
