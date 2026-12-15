// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `stockroom.identity-provider/warehouse-identity`: an identity provider that answers the
//! warehouse's credential requests with a token from its configuration.

use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{Capability, Claim, KindCapabilities};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    CredentialRequest, Credentials, IdentityProvider, IdentityProviderFactory,
    ProviderCreateRequest, ProviderError, ProviderFactoryMetadata, ResourceRole,
};
use std::sync::Arc;

pub(super) const WAREHOUSE_IDENTITY: &str = "stockroom.identity-provider/warehouse-identity";

// ANCHOR: identity-provider
struct WarehouseIdentity {
    token: String,
}

#[async_trait]
impl IdentityProvider for WarehouseIdentity {
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> std::result::Result<Credentials, ProviderError> {
        if request.get("hostname") != Some("warehouse.internal") {
            return Err(ProviderError::denied("unexpected credential destination"));
        }
        Ok(Credentials::Token {
            username: "stockroom".into(),
            token: self.token.clone(),
            expires_at_ms: None,
        })
    }
}

pub(crate) struct WarehouseIdentityFactory;

impl IdentityProviderFactory for WarehouseIdentityFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        let token = Field::new("token", ValueType::String, true, "The warehouse API token.");
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(WAREHOUSE_IDENTITY),
            ResourceRole::IdentityProvider,
            1,
            &Schema::new([token.secret()]),
        )
        .with_kind_capabilities(
            KindCapabilities::new().with_provides(Claim::component(Capability::Identity)),
        )
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        let token = request.configuration["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing warehouse token"))?;
        Ok(Arc::new(WarehouseIdentity {
            token: token.into(),
        }))
    }
}
// ANCHOR_END: identity-provider
