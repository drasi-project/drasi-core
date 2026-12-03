// Copyright 2025 The Drasi Authors.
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

//! Configuration shared by HTTP bootstrap providers.

use drasi_http_common::content::ContentType;
use drasi_plugin_sdk::contracts::SecretString;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Top-level configuration for the HTTP bootstrap provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpBootstrapConfig {
    /// List of endpoint configurations to fetch data from.
    pub endpoints: Vec<EndpointConfig>,

    /// HTTP request timeout in seconds (default: 30).
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,

    /// Maximum number of retries on failure (default: 3).
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,

    /// Delay between retries in milliseconds (default: 1000).
    #[serde(default = "default_retry_delay_ms")]
    pub retry_delay_ms: u64,

    /// Maximum number of pages to fetch per endpoint (default: 10,000).
    /// Set a higher value for very large initial loads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pages: Option<u64>,
}

fn default_timeout_ms() -> u64 {
    30_000
}

fn default_max_retries() -> u32 {
    3
}

fn default_retry_delay_ms() -> u64 {
    1000
}

/// Configuration for a single HTTP endpoint to bootstrap from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndpointConfig {
    /// The URL to fetch data from.
    pub url: String,

    /// HTTP method (default: GET).
    #[serde(default = "default_method")]
    pub method: HttpMethod,

    /// Additional HTTP headers to include in requests.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,

    /// Optional request body (for POST/PUT methods).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,

    /// Authentication configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,

    /// Pagination configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<PaginationConfig>,

    /// Response parsing and element mapping configuration.
    pub response: ResponseConfig,
}

fn default_method() -> HttpMethod {
    HttpMethod::Get
}

/// HTTP methods supported for bootstrap requests.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
}

/// Authentication configuration. Secret values (`token`, `value`,
/// `password`, `clientSecret`) are secret positions: the Host resolves a
/// secret reference there before the provider sees the value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AuthConfig {
    /// Bearer token authentication.
    Bearer {
        /// The token.
        token: SecretString,
    },
    /// API key authentication (in header or query parameter).
    ApiKey {
        /// Where to send the API key.
        location: ApiKeyLocation,
        /// Header name or query parameter name.
        name: String,
        /// The API key.
        value: SecretString,
    },
    /// HTTP Basic authentication.
    Basic {
        /// The user name.
        username: String,
        /// The password (optional, empty when absent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<SecretString>,
    },
    /// OAuth2 Client Credentials flow.
    #[serde(rename = "oauth2ClientCredentials")]
    Oauth2ClientCredentials {
        /// Token endpoint URL.
        token_url: String,
        /// The client ID.
        client_id: String,
        /// The client secret.
        client_secret: SecretString,
        /// Optional scopes to request.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scopes: Vec<String>,
    },
}

/// Where to place an API key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum ApiKeyLocation {
    Header,
    Query,
}

/// Pagination configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PaginationConfig {
    /// Offset/limit pagination.
    OffsetLimit {
        /// Query parameter name for offset (default: "offset").
        #[serde(default = "default_offset_param")]
        offset_param: String,
        /// Query parameter name for limit/page size (default: "limit").
        #[serde(default = "default_limit_param")]
        limit_param: String,
        /// Number of items per page.
        page_size: u64,
        /// JSONPath to extract total count from response (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_path: Option<String>,
    },
    /// Page number pagination.
    PageNumber {
        /// Query parameter name for page number (default: "page").
        #[serde(default = "default_page_param")]
        page_param: String,
        /// Query parameter name for page size (default: "per_page").
        #[serde(default = "default_per_page_param")]
        page_size_param: String,
        /// Number of items per page.
        page_size: u64,
        /// JSONPath to extract total pages from response (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_pages_path: Option<String>,
    },
    /// Cursor-based pagination (e.g., Stripe's `starting_after`).
    Cursor {
        /// Query parameter name to send the cursor value.
        cursor_param: String,
        /// JSONPath to extract the next cursor value from the response.
        cursor_path: String,
        /// JSONPath to a boolean `has_more` field (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_more_path: Option<String>,
        /// Query parameter name for page size (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_size_param: Option<String>,
        /// Number of items per page (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_size: Option<u64>,
    },
    /// Link header pagination (RFC 5988).
    LinkHeader {
        /// Query parameter name for page size (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_size_param: Option<String>,
        /// Number of items per page (optional).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_size: Option<u64>,
    },
    /// Next URL from response body (e.g., Salesforce `nextRecordsUrl`).
    NextUrl {
        /// JSONPath to extract the next URL from the response body.
        next_url_path: String,
        /// Base URL to prepend if the extracted URL is relative.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
    },
}

impl HttpBootstrapConfig {
    /// Validate the configuration and return an error if invalid.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.endpoints.is_empty() {
            return Err(anyhow::anyhow!(
                "Validation error: at least one endpoint must be configured"
            ));
        }
        if self.timeout_ms == 0 {
            return Err(anyhow::anyhow!(
                "Validation error: timeoutMs must be greater than 0"
            ));
        }
        for (i, endpoint) in self.endpoints.iter().enumerate() {
            endpoint.validate(i)?;
        }
        Ok(())
    }
}

impl EndpointConfig {
    fn validate(&self, index: usize) -> anyhow::Result<()> {
        if self.url.is_empty() {
            return Err(anyhow::anyhow!(
                "Validation error: endpoint[{index}].url cannot be empty"
            ));
        }
        if !self.url.starts_with("http://") && !self.url.starts_with("https://") {
            return Err(anyhow::anyhow!(
                "Validation error: endpoint[{index}].url must start with http:// or https://"
            ));
        }
        if self.response.mappings.is_empty() {
            return Err(anyhow::anyhow!(
                "Validation error: endpoint[{index}].response.mappings must have at least one mapping"
            ));
        }
        if let Some(ref pagination) = self.pagination {
            pagination.validate(index)?;
        }
        for (j, mapping) in self.response.mappings.iter().enumerate() {
            mapping.validate(index, j)?;
        }
        Ok(())
    }
}

impl PaginationConfig {
    fn validate(&self, endpoint_index: usize) -> anyhow::Result<()> {
        match self {
            PaginationConfig::OffsetLimit { page_size, .. } => {
                if *page_size == 0 {
                    return Err(anyhow::anyhow!(
                        "Validation error: endpoint[{endpoint_index}].pagination.page_size must be greater than 0"
                    ));
                }
            }
            PaginationConfig::PageNumber { page_size, .. } => {
                if *page_size == 0 {
                    return Err(anyhow::anyhow!(
                        "Validation error: endpoint[{endpoint_index}].pagination.page_size must be greater than 0"
                    ));
                }
            }
            PaginationConfig::Cursor {
                cursor_param,
                cursor_path,
                ..
            } => {
                if cursor_param.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Validation error: endpoint[{endpoint_index}].pagination.cursor_param cannot be empty"
                    ));
                }
                if cursor_path.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Validation error: endpoint[{endpoint_index}].pagination.cursor_path cannot be empty"
                    ));
                }
            }
            PaginationConfig::NextUrl { next_url_path, .. } => {
                if next_url_path.is_empty() {
                    return Err(anyhow::anyhow!(
                        "Validation error: endpoint[{endpoint_index}].pagination.next_url_path cannot be empty"
                    ));
                }
            }
            PaginationConfig::LinkHeader { .. } => {}
        }
        Ok(())
    }
}

impl ElementMappingConfig {
    fn validate(&self, endpoint_index: usize, mapping_index: usize) -> anyhow::Result<()> {
        if self.template.id.is_empty() {
            return Err(anyhow::anyhow!(
                "Validation error: endpoint[{endpoint_index}].mappings[{mapping_index}].template.id cannot be empty"
            ));
        }
        if self.template.labels.is_empty() {
            return Err(anyhow::anyhow!(
                "Validation error: endpoint[{endpoint_index}].mappings[{mapping_index}].template.labels must have at least one label"
            ));
        }
        if self.element_type == ElementType::Relation && self.operation != OperationType::Delete {
            if self.template.from.is_none() {
                return Err(anyhow::anyhow!(
                    "Validation error: endpoint[{endpoint_index}].mappings[{mapping_index}].template.from is required for relation mappings"
                ));
            }
            if self.template.to.is_none() {
                return Err(anyhow::anyhow!(
                    "Validation error: endpoint[{endpoint_index}].mappings[{mapping_index}].template.to is required for relation mappings"
                ));
            }
        }
        Ok(())
    }
}

fn default_offset_param() -> String {
    "offset".to_string()
}

fn default_limit_param() -> String {
    "limit".to_string()
}

fn default_page_param() -> String {
    "page".to_string()
}

fn default_per_page_param() -> String {
    "per_page".to_string()
}

/// Response parsing configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResponseConfig {
    /// JSONPath expression to locate the array of items in the response.
    /// Use "$" if the response is a top-level array.
    #[serde(default = "default_items_path")]
    pub items_path: String,

    /// Content type override (auto-detected from Content-Type header if not set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentTypeOverride>,

    /// Element mapping configurations.
    pub mappings: Vec<ElementMappingConfig>,
}

fn default_items_path() -> String {
    "$".to_string()
}

/// Override for response content type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ContentTypeOverride {
    Json,
    Xml,
    Yaml,
}

impl From<&ContentTypeOverride> for ContentType {
    fn from(value: &ContentTypeOverride) -> Self {
        match value {
            ContentTypeOverride::Json => ContentType::Json,
            ContentTypeOverride::Xml => ContentType::Xml,
            ContentTypeOverride::Yaml => ContentType::Yaml,
        }
    }
}

/// Mapping configuration from response items to Drasi graph elements.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementMappingConfig {
    /// Type of element to create.
    pub element_type: ElementType,

    /// Operation type for the source change (default: update for idempotent bootstrap).
    #[serde(default)]
    pub operation: OperationType,

    /// Template for element creation.
    pub template: ElementTemplate,
}

/// Operation type for source changes.
/// Matches the HTTP webhook source naming convention.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OperationType {
    Insert,
    #[default]
    Update,
    Delete,
}

/// Element type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ElementType {
    Node,
    Relation,
}

/// Template for element creation using Handlebars expressions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementTemplate {
    /// Handlebars template for element ID.
    pub id: String,

    /// Handlebars templates for element labels.
    pub labels: Vec<String>,

    /// Properties mapping (each value is a Handlebars template or literal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<serde_json::Value>,

    /// Template for relation source node ID (relations only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,

    /// Template for relation target node ID (relations only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[cfg(test)]
mod tests {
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

        let config: HttpBootstrapConfig = serde_json::from_str(json).unwrap();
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
        let endpoint = |auth: serde_json::Value,
                        pagination: serde_json::Value,
                        template: serde_json::Value| {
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
        serde_json::from_value::<HttpBootstrapConfig>(good).unwrap();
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
            assert!(serde_json::from_value::<HttpBootstrapConfig>(value).is_err());
        }
        let mut misspelled = endpoint(serde_json::Value::Null, serde_json::Value::Null, template);
        misspelled["endpoints"][0]["response"]["itemPath"] = serde_json::json!("$");
        assert!(serde_json::from_value::<HttpBootstrapConfig>(misspelled).is_err());
        misspelled = serde_json::json!({"endpoints": [], "timeout_ms": 1});
        assert!(serde_json::from_value::<HttpBootstrapConfig>(misspelled).is_err());
        misspelled = serde_json::json!({"endpoints": [], "timeoutSeconds": 30});
        assert!(serde_json::from_value::<HttpBootstrapConfig>(misspelled).is_err());
    }

    fn make_valid_config() -> HttpBootstrapConfig {
        HttpBootstrapConfig {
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

    #[test]
    fn test_validate_valid_config() {
        let config = make_valid_config();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_validate_no_endpoints() {
        let mut config = make_valid_config();
        config.endpoints.clear();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("at least one endpoint"));
    }

    #[test]
    fn test_validate_empty_url() {
        let mut config = make_valid_config();
        config.endpoints[0].url = String::new();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("url cannot be empty"));
    }

    #[test]
    fn test_validate_no_mappings() {
        let mut config = make_valid_config();
        config.endpoints[0].response.mappings.clear();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("at least one mapping"));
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
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("page_size must be greater than 0"));
    }

    #[test]
    fn test_validate_zero_timeout() {
        let mut config = make_valid_config();
        config.timeout_ms = 0;
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("timeoutMs must be greater than 0"));
    }

    #[test]
    fn test_validate_relation_missing_from() {
        let mut config = make_valid_config();
        config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
        // from is None
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("from is required"));
    }

    #[test]
    fn test_validate_empty_labels() {
        let mut config = make_valid_config();
        config.endpoints[0].response.mappings[0]
            .template
            .labels
            .clear();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("at least one label"));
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
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("from is required"));
    }

    #[test]
    fn test_validate_relation_insert_requires_from_to() {
        let mut config = make_valid_config();
        config.endpoints[0].response.mappings[0].element_type = ElementType::Relation;
        config.endpoints[0].response.mappings[0].operation = OperationType::Insert;
        config.endpoints[0].response.mappings[0].template.from = None;
        config.endpoints[0].response.mappings[0].template.to = Some("{{item.to}}".to_string());
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("from is required"));
    }
}
