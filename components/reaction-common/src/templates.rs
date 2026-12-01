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
use std::collections::HashMap;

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
#[serde(bound(deserialize = "T: Deserialize<'de> + Default"))]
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

impl TemplateSpec {
    /// Create a new TemplateSpec with no extensions (for reactions that don't need custom fields).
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
    /// Create a new TemplateSpec with a custom extension.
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
    /// Create a default TemplateSpec with empty template and default extension.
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

/// Configuration for query-specific template-based output.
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
/// use drasi_reaction_common::{QueryConfig, TemplateSpec};
///
/// let config: QueryConfig = QueryConfig {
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
/// use drasi_reaction_common::{QueryConfig, TemplateSpec};
///
/// // Only specify the added operation, others will be None
/// let config: QueryConfig = QueryConfig {
///     added: Some(TemplateSpec::new("[ADD] {{after.id}}")),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(bound(deserialize = "T: Deserialize<'de> + Default"))]
pub struct QueryConfig<T = ()>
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

impl<T: Default> Default for QueryConfig<T> {
    fn default() -> Self {
        Self {
            added: None,
            updated: None,
            deleted: None,
        }
    }
}

impl<T: Default> QueryConfig<T> {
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

/// Resolve presentation routing without substituting a query UUID for its name.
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

/// Template routing configuration for reactions.
///
/// Provides a way to configure templates at two levels:
/// 1. **Default template**: Applied to every output unless overridden
/// 2. **Per-output templates**: Override the default for specific output
///    aliases (or their last dotted segment)
///
/// The trait only exposes the configuration. Every sink chooses a template
/// with `drasi_template_common::routing::select` and checks route keys with
/// `drasi_template_common::routing::validate_routes`, so one rule applies
/// everywhere.
///
/// # Type Parameter
///
/// - `T` - Optional extension type for reaction-specific fields. Use `()` (default) if no extensions needed.
///
/// # Example
///
/// ```rust
/// use std::collections::HashMap;
/// use drasi_reaction_common::{TemplateRouting, QueryConfig, TemplateSpec};
///
/// #[derive(Debug, Clone)]
/// struct MyReactionConfig {
///     routes: HashMap<String, QueryConfig>,
///     default_template: Option<QueryConfig>,
/// }
///
/// impl TemplateRouting for MyReactionConfig {
///     fn routes(&self) -> &HashMap<String, QueryConfig> {
///         &self.routes
///     }
///
///     fn default_template(&self) -> Option<&QueryConfig> {
///         self.default_template.as_ref()
///     }
/// }
/// ```
pub trait TemplateRouting<T = ()>
where
    T: Default,
{
    /// Get the query-specific template routes
    fn routes(&self) -> &HashMap<String, QueryConfig<T>>;

    /// Get the default template configuration
    fn default_template(&self) -> Option<&QueryConfig<T>>;
}

/// Operation type for query results
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationType {
    /// Add operation (new row)
    Add,
    /// Update operation (modified row)
    Update,
    /// Delete operation (removed row)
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
    /// Convert to string representation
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
        let config: QueryConfig = QueryConfig {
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
        let deserialized: QueryConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config, deserialized);
    }

    #[test]
    fn spec_selects_the_operation() {
        let config: QueryConfig = QueryConfig {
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
