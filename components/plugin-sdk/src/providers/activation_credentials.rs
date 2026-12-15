// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bounded, activation-only authentication data. Identity providers are Host
//! resources; these values must never become part of a component's
//! configuration.

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundCreateRequest {
    activation_credentials_version: u32,
    request: crate::wire::CreateRequest,
}

/// Only use after negotiating the activation-credentials extension for the
/// factory. The ordinary CreateRequest encoding remains unchanged.
pub fn encode_bound_create_request(
    request: &crate::wire::CreateRequest,
) -> anyhow::Result<Vec<u8>> {
    if request.update_directive.is_some() {
        let mut request = request.clone();
        request.activation_credentials_bound = true;
        return crate::wire::encode_create_request(&request);
    }
    crate::wire::encode(&BoundCreateRequest {
        activation_credentials_version: crate::abi::activation_credentials::VERSION,
        request: request.clone(),
    })
}

pub(crate) fn decode_create_request(bytes: &[u8]) -> anyhow::Result<crate::wire::CreateRequest> {
    if let Ok(request) = crate::wire::decode::<crate::wire::CreateRequest>(bytes) {
        return Ok(request);
    }
    if let Ok(mut bound) = crate::wire::decode::<BoundCreateRequest>(bytes) {
        anyhow::ensure!(
            bound.activation_credentials_version == crate::abi::activation_credentials::VERSION,
            "unsupported activation credential creation version"
        );
        bound.request.activation_credentials_bound = true;
        return Ok(bound.request);
    }
    crate::wire::decode_update_creation(bytes).context("invalid component creation request")
}

/// The component's configured endpoint, computed without I/O during construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationCredentialContext {
    /// The endpoint's host name.
    pub hostname: String,
    /// The endpoint's port.
    pub port: u16,
}

impl ActivationCredentialContext {
    /// Returns the checked endpoint `hostname`:`port`.
    ///
    /// # Errors
    ///
    /// As [`Self::validate`].
    pub fn new(hostname: impl Into<String>, port: u16) -> anyhow::Result<Self> {
        let context = Self {
            hostname: hostname.into(),
            port,
        };
        context.validate()?;
        Ok(context)
    }

    /// Checks the endpoint.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty host name, one longer than 4096 bytes or
    /// containing NUL, or port 0.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.hostname.is_empty()
                && self.hostname.len() <= 4096
                && !self.hostname.contains('\0')
                && self.port != 0,
            "invalid activation credential endpoint"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{ComponentId, ImplementationIdentity};
    use serde_json::json;

    #[test]
    fn activation_credentials_creation_marker_is_never_in_base_wire_or_configuration(
    ) -> anyhow::Result<()> {
        let request = crate::wire::CreateRequest {
            inputs: Vec::new(),
            id: ComponentId::try_new("be265aa1-f390-4488-b8c1-f9145f17e406")?,
            implementation: ImplementationIdentity::try_new("fixture.source/credentials", "1")?,
            configuration_version: 1,
            configuration: json!({"hostname":"host", "port":3306, "user":""}),
            scope: None,
            activation_credentials_bound: true,
            update_directive: None,
        };
        let json = serde_json::to_value(&request)?;
        assert!(json.get("activation_credentials_bound").is_none());
        assert_eq!(json.as_object().unwrap().len(), 5);
        let base = decode_create_request(&crate::wire::encode(&request)?)?;
        assert!(!base.activation_credentials_bound);
        assert_eq!(base.configuration, request.configuration);
        let bound = decode_create_request(&encode_bound_create_request(&request)?)?;
        assert!(bound.activation_credentials_bound);
        assert_eq!(bound.configuration, request.configuration);
        assert_eq!(serde_json::to_value(bound)?, json);
        let mut invalid = json;
        invalid["activation_credentials_bound"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<crate::wire::CreateRequest>(invalid).is_err());
        let unsupported = crate::wire::encode(&BoundCreateRequest {
            activation_credentials_version: 2,
            request,
        })?;
        assert!(decode_create_request(&unsupported).is_err());
        Ok(())
    }

    #[test]
    fn activation_credentials_context_is_validated() {
        assert!(ActivationCredentialContext {
            hostname: "host".into(),
            port: 0
        }
        .validate()
        .is_err());
        assert!(ActivationCredentialContext {
            hostname: String::new(),
            port: 1
        }
        .validate()
        .is_err());
    }

    #[test]
    fn reconstruction_and_credentials_share_one_strict_execution_envelope() -> anyhow::Result<()> {
        let directive = crate::wire::UpdateDirective {
            operation_id: "accepted-operation".into(),
            plan: crate::contracts::ComponentUpdatePlan {
                mode: crate::contracts::ComponentUpdateMode::Recreate,
                data: crate::contracts::ComponentUpdateData::Preserve,
            },
        };
        let mut request = crate::wire::CreateRequest {
            id: ComponentId::try_new("be265aa1-f390-4488-b8c1-f9145f17e406")?,
            implementation: ImplementationIdentity::try_new("fixture.source/credentials", "1")?,
            configuration_version: 1,
            configuration: json!({"hostname": "host", "port": 3306}),
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: true,
            update_directive: Some(directive.clone()),
        };
        let bytes = crate::wire::encode_create_request(&request)?;
        assert_eq!(decode_create_request(&bytes)?, request);
        assert_eq!(
            decode_create_request(&encode_bound_create_request(&request)?)?,
            request
        );
        let mut envelope: serde_json::Value = crate::wire::decode(&bytes)?;
        assert!(envelope["request"]
            .get("activation_credentials_bound")
            .is_none());
        assert!(envelope["request"].get("update_directive").is_none());
        envelope["activation_credentials_version"] = json!(2);
        assert!(decode_create_request(&crate::wire::encode(&envelope)?).is_err());
        request.activation_credentials_bound = false;
        let decoded = decode_create_request(&crate::wire::encode_create_request(&request)?)?;
        assert!(!decoded.activation_credentials_bound);
        assert_eq!(decoded.update_directive, Some(directive));
        let described = decode_create_request(&crate::wire::encode(&request)?)?;
        assert!(described.update_directive.is_none());
        assert_eq!(described.configuration, request.configuration);
        Ok(())
    }
}
