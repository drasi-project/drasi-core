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

//! Configuration types for source payload mapping.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Mapping configuration from source payload to graph change event.
///
/// Defines how to transform an incoming payload into a `SourceChange`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SourceMapping {
    /// Optional condition for when this mapping applies
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<MappingCondition>,

    /// Static operation type
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<OperationType>,

    /// Path to extract operation from context (e.g., "payload.action")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_from: Option<String>,

    /// Mapping from extracted values to operation types
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_map: Option<HashMap<String, OperationType>>,

    /// Element type to create
    pub element_type: ElementType,

    /// Timestamp configuration for `effectiveFrom`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<EffectiveFromConfig>,

    /// Template for element creation
    pub template: ElementTemplate,
}

/// Condition for when a mapping applies
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MappingCondition {
    /// Header to check (HTTP-specific, but included for compatibility)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,

    /// Payload field path to check (dot notation)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,

    /// Value must equal this
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,

    /// Value must contain this
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,

    /// Value must match this regex
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
}

/// Operation type for source changes
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum OperationType {
    /// Insert the element.
    Insert,
    /// Update the element.
    Update,
    /// Delete the element.
    Delete,
}

/// Element type for source changes
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ElementType {
    /// A node.
    Node,
    /// A relation.
    Relation,
}

/// Configuration of the `effectiveFrom` timestamp
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum EffectiveFromConfig {
    /// Simple template string (auto-detect format)
    Simple(String),
    /// Explicit configuration with format
    Explicit {
        /// Template for the timestamp value
        value: String,
        /// Format of the timestamp.
        format: TimestampFormat,
    },
}

/// Timestamp format for `effectiveFrom`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum TimestampFormat {
    /// ISO 8601 datetime string
    Iso8601,
    /// Unix timestamp in seconds
    UnixSeconds,
    /// Unix timestamp in milliseconds
    UnixMillis,
    /// Unix timestamp in nanoseconds
    UnixNanos,
}

/// Template for element creation
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ElementTemplate {
    /// Template for element ID
    pub id: String,

    /// Templates for element labels
    pub labels: Vec<String>,

    /// Templates for element properties (can be individual templates or a single object template)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<serde_json::Value>,

    /// Template for relation source node ID (relations only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,

    /// Template for relation target node ID (relations only)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

impl SourceMapping {
    /// Validates mapping configuration.
    pub fn validate(&self) -> anyhow::Result<()> {
        // Must have either static operation or dynamic operation_from
        if self.operation.is_none() && self.operation_from.is_none() {
            return Err(anyhow::anyhow!(
                "either 'operation' or 'operation_from' must be specified"
            ));
        }

        // If using operation_from, should have operation_map
        if self.operation_from.is_some() && self.operation_map.is_none() {
            return Err(anyhow::anyhow!(
                "'operationMap' is required when using 'operationFrom'"
            ));
        }

        // Validate template
        self.template.validate(&self.element_type)?;

        Ok(())
    }
}

impl ElementTemplate {
    /// Validates element template configuration.
    pub fn validate(&self, element_type: &ElementType) -> anyhow::Result<()> {
        if self.id.is_empty() {
            return Err(anyhow::anyhow!("template.id cannot be empty"));
        }

        if self.labels.is_empty() {
            return Err(anyhow::anyhow!("template.labels cannot be empty"));
        }

        // Relations require from and to
        if *element_type == ElementType::Relation {
            if self.from.is_none() {
                return Err(anyhow::anyhow!(
                    "template.from is required for relation elements"
                ));
            }
            if self.to.is_none() {
                return Err(anyhow::anyhow!(
                    "template.to is required for relation elements"
                ));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_mappings_use_camel_case_keys() {
        let mapping: SourceMapping = serde_json::from_str(
            r#"{
                "when": {"field": "payload.type", "equals": "order"},
                "elementType": "node",
                "operationFrom": "payload.action",
                "operationMap": {"created": "insert", "deleted": "delete"},
                "effectiveFrom": {"value": "{{payload.timestamp}}", "format": "unixMillis"},
                "template": {"id": "{{key}}", "labels": ["Order"]}
            }"#,
        )
        .unwrap();
        assert_eq!(mapping.element_type, ElementType::Node);
        assert_eq!(mapping.operation_from.as_deref(), Some("payload.action"));
        assert_eq!(
            mapping
                .when
                .and_then(|condition| condition.equals)
                .as_deref(),
            Some("order")
        );
        assert!(serde_json::from_value::<SourceMapping>(serde_json::json!({
            "element_type": "node",
            "template": {"id": "{{key}}", "labels": ["Order"]}
        }))
        .is_err());
    }

    #[test]
    fn unknown_keys_are_refused_at_every_level() {
        let valid = serde_json::json!({
            "when": {"field": "payload.type", "equals": "order"},
            "operation": "insert",
            "elementType": "node",
            "effectiveFrom": {"value": "{{payload.timestamp}}", "format": "unixMillis"},
            "template": {"id": "{{key}}", "labels": ["Order"]}
        });
        serde_json::from_value::<SourceMapping>(valid.clone()).unwrap();
        for path in [
            &[][..],
            &["when"][..],
            &["effectiveFrom"][..],
            &["template"][..],
        ] {
            let mut invalid = valid.clone();
            let mut object = &mut invalid;
            for key in path {
                object = &mut object[*key];
            }
            object["bogus"] = serde_json::json!(1);
            assert!(
                serde_json::from_value::<SourceMapping>(invalid).is_err(),
                "an unknown key under {path:?} is refused"
            );
        }
    }
}
