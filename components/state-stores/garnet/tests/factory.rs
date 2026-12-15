// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::ImplementationIdentity;
use drasi_plugin_sdk::{ProviderCreateRequest, ProviderScope, StateStoreRequest};
use drasi_state_store_garnet::provider::{plugin, CONFIGURATION_VERSION, GARNET_STATE_STORE};
use serde_json::json;

fn request(configuration: serde_json::Value) -> StateStoreRequest {
    StateStoreRequest {
        request: ProviderCreateRequest {
            implementation: ImplementationIdentity::try_new(GARNET_STATE_STORE, "1")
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
    let providers = definition.split_state_stores();
    assert_eq!(providers.len(), 1);
    assert!(providers[0].0.kind_capabilities.may_provide.contains(
        &drasi_plugin_sdk::contracts::Claim::component(
            drasi_plugin_sdk::contracts::Capability::Persistence
        )
    ));
    let factory = &providers[0].1;
    let provider = factory
        .create(&request(json!({"connectionString": "redis://127.0.0.1:1"})))
        .await?;
    // Without a declared `durability` the server's persistence is unknown.
    assert!(provider.durability().is_volatile());
    let provider = factory
        .create(&request(
            json!({"connectionString": "redis://127.0.0.1:1", "durability": "processRestart"}),
        ))
        .await?;
    assert!(!provider.durability().is_volatile());
    for invalid in [json!({}), json!({"connectionString": "http://x"})] {
        assert!(factory.validate(&request(invalid)).is_err());
    }
    Ok(())
}
