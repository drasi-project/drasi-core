// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! References, secrets and environment defaults at any depth of a plugin's
//! configuration, from shorthand through validation to resolution.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Result;
use drasi_host_sdk::management::{ConfigurationReferences, HostConfigurationResolver};
use drasi_lib::computation::v1::{
    ConfigurationResolverResource, ConfigurationSchema, ConfigurationValue, ResourceHandle,
    ResourceId, ResourceRole,
};
use drasi_plugin_sdk::{
    configuration::{ConfigDefinition, ConfigOption},
    ConfigType,
};
use serde_json::json;

fn schema() -> ConfigurationSchema {
    let auth = ConfigDefinition::try_new([
        ConfigOption::new("user", ConfigType::String, false, "User."),
        ConfigOption::new("token", ConfigType::String, false, "Token.").secret(),
    ])
    .expect("members");
    let definition = ConfigDefinition::try_new([
        ConfigOption::new("url", ConfigType::String, true, "Endpoint."),
        ConfigOption::new("port", ConfigType::Integer, false, "Port."),
        ConfigOption::object("auth", false, "Authentication.", auth),
        ConfigOption::array(
            "headers",
            false,
            "Secret headers.",
            ConfigOption::item(ConfigType::String, "One header.").secret(),
        ),
        ConfigOption::map(
            "secretHeaders",
            false,
            "Header name to secret value.",
            ConfigOption::item(ConfigType::String, "Header value.").secret(),
        ),
    ])
    .expect("definition");
    drasi_host_sdk::computation::runtime_configuration_schema(&definition.schema())
}

fn resources() -> (ResourceId, BTreeMap<ResourceId, ResourceHandle>) {
    let id = ResourceId::try_new("settings").expect("id");
    let handle = ResourceHandle::new(
        ResourceRole::SecretStore,
        Arc::new(ConfigurationResolverResource(Arc::new(
            HostConfigurationResolver::new()
                .with_secret("token", "t0ken")
                .with_secret("header", "X-Key: 1")
                .with_secret("headers", r#"{"x-api-key":"k"}"#),
        ))),
    );
    (id.clone(), BTreeMap::from([(id, handle)]))
}

fn declarations(
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> BTreeMap<ResourceId, ResourceRole> {
    resources
        .iter()
        .map(|(id, handle)| (id.clone(), handle.role()))
        .collect()
}

#[tokio::test]
async fn references_and_environment_defaults_resolve_at_any_depth() -> Result<()> {
    let (id, resources) = resources();
    let references = ConfigurationReferences::new(id.clone());
    let configuration = references.configuration(json!({
        "url": "${DRASI_TEST_UNSET_URL:-http://localhost}",
        "port": "${DRASI_TEST_UNSET_PORT:-8080}",
        "auth": {
            "user": {"kind": "EnvironmentVariable", "name": "PATH"},
            "token": {"kind": "Secret", "name": "token"},
        },
        "headers": [{"kind": "Secret", "name": "header"}],
        "secretHeaders": {"x-api-key": {"kind": "Secret", "name": "header"}},
    }))?;
    assert!(matches!(
        configuration["auth"],
        ConfigurationValue::Object(_)
    ));
    assert_eq!(configuration["auth"].resources(), vec![&id, &id]);
    let schema = schema();
    schema.validate_values(&configuration, &declarations(&resources), &resources)?;
    let resolved = schema
        .resolve_values(&configuration, &resources)
        .await
        .map_err(|error| error.source)?;
    assert_eq!(resolved["url"], json!("http://localhost"));
    assert_eq!(resolved["port"], json!(8080));
    assert_eq!(
        resolved["auth"],
        json!({"user": std::env::var("PATH")?, "token": "t0ken"})
    );
    assert_eq!(resolved["headers"], json!(["X-Key: 1"]));
    assert_eq!(resolved["secretHeaders"], json!({"x-api-key": "X-Key: 1"}));
    // A whole map may also come from one JSON secret.
    let whole = BTreeMap::from([
        (Arc::from("url"), ConfigurationValue::Literal(json!("u"))),
        (
            Arc::from("secretHeaders"),
            ConfigurationValue::Reference {
                resource: id.clone(),
                key: Arc::from("secret-json:headers"),
                secret: true,
            },
        ),
    ]);
    schema.validate_values(&whole, &declarations(&resources), &resources)?;
    let resolved = schema
        .resolve_values(&whole, &resources)
        .await
        .map_err(|error| error.source)?;
    assert_eq!(resolved["secretHeaders"], json!({"x-api-key": "k"}));
    // A value without references stays one literal.
    assert_eq!(
        references.value(json!({"user": "fixed", "ports": [1, "${x"]}))?,
        ConfigurationValue::Literal(json!({"user": "fixed", "ports": [1, "${x"]}))
    );
    Ok(())
}

#[test]
fn nested_secret_positions_require_secret_references() -> Result<()> {
    let (id, resources) = resources();
    let references = ConfigurationReferences::new(id);
    let schema = schema();
    for configuration in [
        json!({"url": "u", "auth": {"token": "literal"}}),
        json!({"url": "u", "auth": {"user": "${USER}", "token": "literal"}}),
        json!({"url": "u", "auth": {"token": "${TOKEN}"}}),
        json!({"url": "u", "auth": {"token": "${TOKEN:-fallback}"}}),
        json!({"url": "u", "headers": ["literal"]}),
        json!({"url": "u", "secretHeaders": {"x-api-key": "literal"}}),
        json!({"url": "u", "secretHeaders": "${HEADERS}"}),
        json!({"url": "u", "auth": "${AUTH:-x}"}),
        json!({"url": "u", "headers": [{"kind": "Secret", "name": "header"}, "literal"]}),
    ] {
        let values = references.configuration(configuration.clone())?;
        let error = schema
            .validate_values(&values, &declarations(&resources), &resources)
            .expect_err("secret positions refuse literals and plain references");
        assert!(
            error.to_string().contains("secret"),
            "{configuration}: {error}"
        );
    }
    assert!(references.value(json!("${}")).is_err());
    assert!(references.value(json!("${A B}")).is_err());
    Ok(())
}

/// The HTTP source's webhook secrets and the HTTP bootstrap provider's
/// endpoint credentials are nested secret positions of their published
/// schemas: the Host resolves secret references there and refuses literals.
#[tokio::test]
async fn http_webhook_and_bootstrap_secrets_resolve_from_secret_references() -> Result<()> {
    let (id, resources) = resources();
    let references = ConfigurationReferences::new(id);
    let route = |auth: serde_json::Value| {
        json!({"stream": "events", "webhooks": {"routes": [{
            "path": "/hook", "auth": auth,
            "mappings": [{"operation": "insert", "elementType": "node",
                "template": {"id": "{{payload.id}}", "labels": ["Hook"]}}],
        }]}})
    };
    let endpoint = |auth: serde_json::Value| {
        json!({"settings": {"endpoints": [{
            "url": "https://api.example/items", "auth": auth,
            "response": {"mappings": [{"elementType": "node",
                "template": {"id": "{{item.id}}", "labels": ["Item"]}}]},
        }]}})
    };
    let source = drasi_host_sdk::computation::runtime_configuration_schema(
        &drasi_source_http::HttpSourceConfig::definition().schema(),
    );
    let provider = drasi_host_sdk::computation::runtime_configuration_schema(
        &drasi_bootstrap_http::definition().schema(),
    );
    let secret = json!({"kind": "Secret", "name": "token"});
    for (schema, configuration, path) in [
        (
            &source,
            route(json!({"bearer": {"token": secret},
                "signature": {"type": "hmac-sha256", "secret": secret, "header": "X-Signature"}})),
            ["webhooks", "routes"],
        ),
        (
            &provider,
            endpoint(json!({"type": "bearer", "token": secret})),
            ["settings", "endpoints"],
        ),
    ] {
        let values = references.configuration(configuration)?;
        schema.validate_values(&values, &declarations(&resources), &resources)?;
        let resolved = schema
            .resolve_values(&values, &resources)
            .await
            .map_err(|error| error.source)?;
        let auth = &resolved[path[0]][path[1]][0]["auth"];
        let tokens = [
            &auth["token"],
            &auth["bearer"]["token"],
            &auth["signature"]["secret"],
        ];
        assert!(
            tokens.iter().any(|token| **token == json!("t0ken")),
            "{auth}"
        );
        assert!(tokens
            .iter()
            .all(|token| token.is_null() || **token == json!("t0ken")));
    }
    for (schema, configuration) in [
        (&source, route(json!({"bearer": {"token": "literal"}}))),
        (
            &provider,
            endpoint(json!({"type": "bearer", "token": "literal"})),
        ),
    ] {
        let values = references.configuration(configuration.clone())?;
        assert!(
            schema
                .validate_values(&values, &declarations(&resources), &resources)
                .is_err(),
            "{configuration}"
        );
    }
    Ok(())
}
