// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

#[test]
fn test_deserialize_full_config() {
    let json = r#"{
        "endpoints": [{
            "url": "https://api.example.com/users",
            "method": "GET",
            "auth": {
                "type": "bearer",
                "token": "api-token"
            },
            "pagination": {
                "type": "offsetLimit",
                "offsetParam": "offset",
                "limitParam": "limit",
                "pageSize": 100
            },
            "response": {
                "itemsPath": "$.data",
                "mappings": [{
                    "elementType": "node",
                    "template": {
                        "id": "{{item.id}}",
                        "labels": ["User"],
                        "properties": {
                            "name": "{{item.name}}"
                        }
                    }
                }]
            }
        }],
        "timeoutMs": 30000,
        "maxRetries": 3,
        "retryDelayMs": 1000
    }"#;

    let config: HttpBootstrapSettings = serde_json::from_str(json).unwrap();
    assert_eq!(config.endpoints.len(), 1);
    assert_eq!(config.timeout_ms, 30_000);
    assert_eq!(config.endpoints[0].url, "https://api.example.com/users");

    // Backward compat: missing "operation" field should default to Update
    assert_eq!(
        config.endpoints[0].response.mappings[0].operation,
        OperationType::Update
    );
}

#[test]
fn test_deserialize_cursor_pagination() {
    let json = r#"{
        "type": "cursor",
        "cursorParam": "starting_after",
        "cursorPath": "$.data[-1].id",
        "hasMorePath": "$.has_more",
        "pageSizeParam": "limit",
        "pageSize": 100
    }"#;

    let config: PaginationConfig = serde_json::from_str(json).unwrap();
    match config {
        PaginationConfig::Cursor {
            cursor_param,
            cursor_path,
            has_more_path,
            ..
        } => {
            assert_eq!(cursor_param, "starting_after");
            assert_eq!(cursor_path, "$.data[-1].id");
            assert_eq!(has_more_path, Some("$.has_more".to_string()));
        }
        _ => panic!("Expected Cursor pagination"),
    }
}

#[test]
fn test_deserialize_oauth2_auth() {
    let json = r#"{
        "type": "oauth2ClientCredentials",
        "tokenUrl": "https://auth.example.com/token",
        "clientId": "client-id",
        "clientSecret": "client-secret",
        "scopes": ["read", "write"]
    }"#;

    let config: AuthConfig = serde_json::from_str(json).unwrap();
    match config {
        AuthConfig::Oauth2ClientCredentials {
            token_url, scopes, ..
        } => {
            assert_eq!(token_url, "https://auth.example.com/token");
            assert_eq!(scopes, vec!["read", "write"]);
        }
        _ => panic!("Expected Oauth2ClientCredentials"),
    }
}

#[test]
fn test_deserialize_next_url_pagination() {
    let json = r#"{
        "type": "nextUrl",
        "nextUrlPath": "$.nextRecordsUrl",
        "baseUrl": "https://instance.salesforce.com"
    }"#;

    let config: PaginationConfig = serde_json::from_str(json).unwrap();
    match config {
        PaginationConfig::NextUrl {
            next_url_path,
            base_url,
        } => {
            assert_eq!(next_url_path, "$.nextRecordsUrl");
            assert_eq!(
                base_url,
                Some("https://instance.salesforce.com".to_string())
            );
        }
        _ => panic!("Expected NextUrl pagination"),
    }
}

#[test]
fn keys_are_camel_case_and_unknown_nested_keys_are_refused() {
    let endpoint =
        |auth: serde_json::Value, pagination: serde_json::Value, template: serde_json::Value| {
            serde_json::json!({"endpoints": [{
                "url": "https://api.example.com/users",
                "auth": auth,
                "pagination": pagination,
                "response": {"mappings": [{"elementType": "node", "template": template}]}
            }]})
        };
    let template = serde_json::json!({"id": "{{item.id}}", "labels": ["User"]});
    let good = endpoint(
        serde_json::json!({"type": "bearer", "token": "token"}),
        serde_json::json!({"type": "offsetLimit", "offsetParam": "o", "pageSize": 10}),
        template.clone(),
    );
    serde_json::from_value::<HttpBootstrapSettings>(good).unwrap();
    for (auth, pagination, template) in [
        (
            serde_json::json!({"type": "bearer", "token_env": "TOKEN"}),
            serde_json::Value::Null,
            template.clone(),
        ),
        // Environment-variable names were replaced by secret values.
        (
            serde_json::json!({"type": "bearer", "tokenEnv": "TOKEN"}),
            serde_json::Value::Null,
            template.clone(),
        ),
        (
            serde_json::Value::Null,
            serde_json::json!({"type": "offsetLimit", "page_size": 10}),
            template.clone(),
        ),
        (
            serde_json::Value::Null,
            serde_json::Value::Null,
            serde_json::json!({"id": "x", "labels": [], "propertys": {}}),
        ),
    ] {
        let value = endpoint(auth, pagination, template);
        assert!(serde_json::from_value::<HttpBootstrapSettings>(value).is_err());
    }
    let mut misspelled = endpoint(serde_json::Value::Null, serde_json::Value::Null, template);
    misspelled["endpoints"][0]["response"]["itemPath"] = serde_json::json!("$");
    assert!(serde_json::from_value::<HttpBootstrapSettings>(misspelled).is_err());
    misspelled = serde_json::json!({"endpoints": [], "timeout_ms": 1});
    assert!(serde_json::from_value::<HttpBootstrapSettings>(misspelled).is_err());
    misspelled = serde_json::json!({"endpoints": [], "timeoutSeconds": 30});
    assert!(serde_json::from_value::<HttpBootstrapSettings>(misspelled).is_err());
}

fn make_valid_config() -> HttpBootstrapSettings {
    HttpBootstrapSettings {
        endpoints: vec![EndpointConfig {
            url: "https://api.example.com/users".to_string(),
            method: HttpMethod::Get,
            headers: HashMap::new(),
            body: None,
            auth: None,
            pagination: None,
            response: ResponseConfig {
                items_path: "$".to_string(),
                content_type: None,
                mappings: vec![ElementMappingConfig {
                    element_type: ElementType::Node,
                    operation: Default::default(),
                    template: ElementTemplate {
                        id: "{{item.id}}".to_string(),
                        labels: vec!["User".to_string()],
                        properties: None,
                        from: None,
                        to: None,
                    },
                }],
            },
        }],
        timeout_ms: 30_000,
        max_retries: 3,
        retry_delay_ms: 1000,
        max_pages: None,
    }
}

/// The setting a refused configuration names.
fn refused_at(config: &HttpBootstrapSettings) -> String {
    let error = config.validate().unwrap_err();
    drasi_plugin_sdk::contracts::ConfigurationRefusal::of(&error)
        .and_then(|refusal| refusal.field.clone())
        .unwrap_or_else(|| panic!("{error:#} names no setting"))
}

#[test]
fn test_validate_valid_config() {
    let config = make_valid_config();
    assert!(config.validate().is_ok());
}

#[test]
fn test_validate_no_endpoints() {
    let mut config = make_valid_config();
    config.endpoints.clear();
    assert_eq!(refused_at(&config), "endpoints");
}

#[test]
fn test_validate_empty_url() {
    let mut config = make_valid_config();
    config.endpoints[0].url = String::new();
    assert_eq!(refused_at(&config), "endpoints[0].url");
}

#[test]
fn test_validate_no_mappings() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings.clear();
    assert_eq!(refused_at(&config), "endpoints[0].response.mappings");
}

#[test]
fn test_validate_zero_page_size() {
    let mut config = make_valid_config();
    config.endpoints[0].pagination = Some(PaginationConfig::OffsetLimit {
        offset_param: "offset".to_string(),
        limit_param: "limit".to_string(),
        page_size: 0,
        total_path: None,
    });
    assert_eq!(refused_at(&config), "endpoints[0].pagination.pageSize");
}

#[test]
fn test_validate_zero_timeout() {
    let mut config = make_valid_config();
    config.timeout_ms = 0;
    assert_eq!(refused_at(&config), "timeoutMs");
}

#[test]
fn test_validate_relation_missing_from() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
    // from is None
    assert_eq!(
        refused_at(&config),
        "endpoints[0].response.mappings[0].template.from"
    );
}

#[test]
fn test_validate_empty_labels() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings[0]
        .template
        .labels
        .clear();
    assert_eq!(
        refused_at(&config),
        "endpoints[0].response.mappings[0].template.labels"
    );
}

#[test]
fn test_validate_relation_delete_skips_from_to() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
    config.endpoints[0].response.mappings[0].operation = OperationType::Delete;
    config.endpoints[0].response.mappings[0].template.from = None;
    config.endpoints[0].response.mappings[0].template.to = None;
    // Delete relations don't need from/to
    assert!(config.validate().is_ok());
}

#[test]
fn test_validate_relation_update_requires_from_to() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
    config.endpoints[0].response.mappings[0].operation = OperationType::Update;
    config.endpoints[0].response.mappings[0].template.from = None;
    config.endpoints[0].response.mappings[0].template.to = None;
    assert_eq!(
        refused_at(&config),
        "endpoints[0].response.mappings[0].template.from"
    );
}

#[test]
fn test_validate_relation_insert_requires_from_to() {
    let mut config = make_valid_config();
    config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
    config.endpoints[0].response.mappings[0].operation = OperationType::Insert;
    config.endpoints[0].response.mappings[0].template.from = None;
    config.endpoints[0].response.mappings[0].template.to = Some("{{item.to}}".to_string());
    assert_eq!(
        refused_at(&config),
        "endpoints[0].response.mappings[0].template.from"
    );
}
