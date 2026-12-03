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

//! Common template configuration types for reactions.
//!
//! This module provides shared template structures that can be used across
//! different reaction implementations (SSE, Logger, StoredProc, etc.) to support
//! Handlebars template syntax for formatting outputs based on operation types.

use serde::{Deserialize, Serialize};

/// Specification for template-based output.
///
/// This type is used to configure templates for different operation types (added, updated, deleted).
/// Template fields support Handlebars template syntax for dynamic content generation.
///
/// # Type Parameter
///
/// - `T` - Optional extension type for reaction-specific fields. Use `()` (default) if no extensions needed.
///
/// # Template Variables
///
/// Templates have access to the following variables:
/// - `after` - The data after the change (available for ADD and UPDATE)
/// - `before` - The data before the change (available for UPDATE and DELETE)
/// - `data` - The raw data field (available for UPDATE)
/// - `query_name` - The name of the query that produced the result
/// - `operation` - The operation type ("ADD", "UPDATE", or "DELETE")
/// - `timestamp` - The timestamp of the event (if available)
///
/// # Example (Basic)
///
/// ```rust
/// use drasi_reaction_common::TemplateSpec;
///
/// let spec: TemplateSpec = TemplateSpec {
///     template: "[NEW] ID: {{after.id}}, Name: {{after.name}}".to_string(),
///     extension: (),
/// };
/// ```
///
/// # Example (With Extensions)
///
/// ```rust
/// use drasi_reaction_common::TemplateSpec;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
/// struct MyExtension {
///     custom_field: String,
/// }
///
/// let spec: TemplateSpec<MyExtension> = TemplateSpec {
///     template: "[NEW] {{after.id}}".to_string(),
///     extension: MyExtension {
///         custom_field: "value".to_string(),
///     },
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    bound(deserialize = "T: Deserialize<'de> + Default"),
    from = "StrictTemplateSpec<T>"
)]
pub struct TemplateSpec<T = ()>
where
    T: Default,
{
    /// Output template as a Handlebars template.
    /// If empty, the reaction may use a default format (typically raw JSON).
    #[serde(default)]
    pub template: String,

    /// Extension data for reaction-specific fields.
    /// This is flattened in the JSON representation, so extension fields appear at the same level as `template`.
    #[serde(flatten, default)]
    pub extension: T,
}

/// How a [`TemplateSpec`] is read: `template`, the extension's own fields,
/// and nothing else. A flattened extension never sees keys it does not
/// declare, so the keys left over after it are refused here; this is what
/// `deny_unknown_fields` cannot do next to `flatten`.
#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de> + Default"))]
struct StrictTemplateSpec<T: Default> {
    #[serde(default)]
    template: String,
    #[serde(flatten, default)]
    extension: T,
    #[serde(flatten)]
    _unknown: NoUnknownFields,
}

impl<T: Default> From<StrictTemplateSpec<T>> for TemplateSpec<T> {
    fn from(spec: StrictTemplateSpec<T>) -> Self {
        Self {
            template: spec.template,
            extension: spec.extension,
        }
    }
}

/// Refuses any key that reaches it.
struct NoUnknownFields;

impl<'de> Deserialize<'de> for NoUnknownFields {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = NoUnknownFields;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("no fields other than the template's")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                match map.next_key::<String>()? {
                    Some(key) => Err(serde::de::Error::custom(format!(
                        "unknown template field `{key}`"
                    ))),
                    None => Ok(NoUnknownFields),
                }
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl TemplateSpec {
    /// Creates a new TemplateSpec with no extensions (for reactions that don't need custom fields).
    ///
    /// # Example
    ///
    /// ```rust
    /// use drasi_reaction_common::TemplateSpec;
    ///
    /// let spec = TemplateSpec::new("{{after.id}}");
    /// ```
    pub fn new(template: impl Into<String>) -> Self {
        Self {
            template: template.into(),
            extension: (),
        }
    }
}

impl<T: Default> TemplateSpec<T> {
    /// Creates a new TemplateSpec with a custom extension.
    ///
    /// # Example
    ///
    /// ```rust
    /// use drasi_reaction_common::TemplateSpec;
    /// use serde::{Deserialize, Serialize};
    ///
    /// #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
    /// struct MyExtension {
    ///     custom_field: String,
    /// }
    ///
    /// let spec = TemplateSpec::with_extension(
    ///     "{{after.id}}",
    ///     MyExtension { custom_field: "value".to_string() }
    /// );
    /// ```
    pub fn with_extension(template: impl Into<String>, extension: T) -> Self {
        Self {
            template: template.into(),
            extension,
        }
    }
}

impl<T: Default> Default for TemplateSpec<T> {
    /// Creates a default TemplateSpec with empty template and default extension.
    ///
    /// This allows using the `..Default::default()` syntax:
    ///
    /// # Example
    ///
    /// ```rust
    /// use drasi_reaction_common::TemplateSpec;
    ///
    /// let spec: TemplateSpec<()> = TemplateSpec {
    ///     template: "{{after.id}}".to_string(),
    ///     ..Default::default()
    /// };
    /// ```
    fn default() -> Self {
        Self {
            template: String::new(),
            extension: T::default(),
        }
    }
}

/// The templates of one route: the output of one query, or the default route.
///
/// Defines different template specifications for each operation type (added, updated, deleted).
/// Each operation type can have its own formatting template.
///
/// # Type Parameter
///
/// - `T` - Optional extension type for reaction-specific fields. Use `()` (default) if no extensions needed.
///
/// # Example
///
/// ```rust
/// use drasi_reaction_common::{RouteTemplates, TemplateSpec};
///
/// let config: RouteTemplates = RouteTemplates {
///     added: Some(TemplateSpec {
///         template: "[ADD] {{after.id}}".to_string(),
///         extension: (),
///     }),
///     updated: Some(TemplateSpec {
///         template: "[UPD] {{after.id}}".to_string(),
///         extension: (),
///     }),
///     deleted: Some(TemplateSpec {
///         template: "[DEL] {{before.id}}".to_string(),
///         extension: (),
///     }),
/// };
/// ```
///
/// # Example (Omitting fields with Default)
///
/// ```rust
/// use drasi_reaction_common::{RouteTemplates, TemplateSpec};
///
/// // Only specify the added operation, others will be None
/// let config: RouteTemplates = RouteTemplates {
///     added: Some(TemplateSpec::new("[ADD] {{after.id}}")),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    bound(deserialize = "T: Deserialize<'de> + Default"),
    deny_unknown_fields
)]
pub struct RouteTemplates<T = ()>
where
    T: Default,
{
    /// Template specification for ADD operations (new rows in query results).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<TemplateSpec<T>>,

    /// Template specification for UPDATE operations (modified rows in query results).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<TemplateSpec<T>>,

    /// Template specification for DELETE operations (removed rows from query results).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<TemplateSpec<T>>,
}

impl<T: Default> Default for RouteTemplates<T> {
    fn default() -> Self {
        Self {
            added: None,
            updated: None,
            deleted: None,
        }
    }
}

impl<T: Default> RouteTemplates<T> {
    /// The template configured for one operation, if any. Choosing between
    /// routes and the default is `drasi_template_common::routing::select`.
    pub fn spec(&self, operation: OperationType) -> Option<&TemplateSpec<T>> {
        match operation {
            OperationType::Add => self.added.as_ref(),
            OperationType::Update => self.updated.as_ref(),
            OperationType::Delete => self.deleted.as_ref(),
        }
    }
}

/// Resolves presentation routing without substituting a query UUID for its name.
pub fn input_alias<'a>(
    alias: Option<&'a str>,
    name: Option<&'a drasi_contracts::ComponentName>,
) -> Option<&'a str> {
    alias.or_else(|| name.map(|name| name.as_str()))
}

/// Default presentation aliases for explicitly declared input references.
/// An ID-selected input uses its UUID text as an alias, not a component name.
pub fn input_aliases(inputs: &[drasi_contracts::ComponentReference]) -> Vec<String> {
    inputs
        .iter()
        .map(|input| match input {
            drasi_contracts::ComponentReference::Name(name) => name.to_string(),
            drasi_contracts::ComponentReference::Id { id } => id.to_string(),
        })
        .collect()
}

/// Operation type for query results
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationType {
    /// Adds operation (new row).
    Add,
    /// Updates operation (modified row).
    Update,
    /// Deletes operation (removed row).
    Delete,
}

impl std::str::FromStr for OperationType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "add" => Ok(Self::Add),
            "update" => Ok(Self::Update),
            "delete" => Ok(Self::Delete),
            _ => Err(format!("Invalid operation type: {s}")),
        }
    }
}

impl OperationType {
    /// Converts to string representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_operation_type_from_str() {
        use std::str::FromStr;
        assert_eq!(OperationType::from_str("add"), Ok(OperationType::Add));
        assert_eq!(OperationType::from_str("ADD"), Ok(OperationType::Add));
        assert_eq!(OperationType::from_str("update"), Ok(OperationType::Update));
        assert_eq!(OperationType::from_str("UPDATE"), Ok(OperationType::Update));
        assert_eq!(OperationType::from_str("delete"), Ok(OperationType::Delete));
        assert_eq!(OperationType::from_str("DELETE"), Ok(OperationType::Delete));
        assert!(OperationType::from_str("invalid").is_err());
    }

    #[test]
    fn test_operation_type_as_str() {
        assert_eq!(OperationType::Add.as_str(), "add");
        assert_eq!(OperationType::Update.as_str(), "update");
        assert_eq!(OperationType::Delete.as_str(), "delete");
    }

    #[test]
    fn test_template_spec_serialization() {
        let spec: TemplateSpec = TemplateSpec {
            template: "{{after.id}}".to_string(),
            extension: (),
        };

        let json = serde_json::to_string(&spec).unwrap();
        let deserialized: TemplateSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, deserialized);
    }

    #[test]
    fn test_query_config_serialization() {
        let config: RouteTemplates = RouteTemplates {
            added: Some(TemplateSpec {
                template: "[ADD] {{after.id}}".to_string(),
                extension: (),
            }),
            updated: None,
            deleted: Some(TemplateSpec {
                template: "[DEL] {{before.id}}".to_string(),
                extension: (),
            }),
        };

        let json = serde_json::to_string(&config).unwrap();
        let deserialized: RouteTemplates = serde_json::from_str(&json).unwrap();
        assert_eq!(config, deserialized);
    }

    #[test]
    fn unknown_template_and_route_fields_are_refused() {
        #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
        #[serde(deny_unknown_fields)]
        struct Extension {
            #[serde(default)]
            path: Option<String>,
        }
        let spec: TemplateSpec<Extension> =
            serde_json::from_value(serde_json::json!({"template": "t", "path": "/p"})).unwrap();
        assert_eq!(spec.extension.path.as_deref(), Some("/p"));
        let error = serde_json::from_value::<TemplateSpec<Extension>>(
            serde_json::json!({"template": "t", "path": "/p", "bogus": 1}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("unknown template field `bogus`"));
        assert!(serde_json::from_value::<TemplateSpec>(
            serde_json::json!({"template": "t", "path": "/p"})
        )
        .is_err());
        assert!(serde_json::from_value::<RouteTemplates>(
            serde_json::json!({"added": {"template": "t"}, "removed": {"template": "t"}})
        )
        .is_err());
    }

    #[test]
    fn spec_selects_the_operation() {
        let config: RouteTemplates = RouteTemplates {
            added: Some(TemplateSpec::new("add")),
            updated: None,
            deleted: Some(TemplateSpec::new("")),
        };
        assert_eq!(
            config
                .spec(OperationType::Add)
                .map(|spec| spec.template.as_str()),
            Some("add")
        );
        assert!(config.spec(OperationType::Update).is_none());
        assert_eq!(
            config
                .spec(OperationType::Delete)
                .map(|spec| spec.template.as_str()),
            Some("")
        );
    }
}
