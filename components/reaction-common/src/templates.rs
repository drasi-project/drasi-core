// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The route template configuration the templating reactions share: one
//! template per operation group, with a reaction's own extension fields.
//! Templates are compiled and rendered by `drasi-template-common`.

use serde::{Deserialize, Serialize};

/// One operation's template, with a reaction's extension fields beside it.
///
/// `T` is the reaction's extension (`()` when it has none), flattened next to
/// `template`. The template is Handlebars source rendered by
/// `drasi-template-common` against the change context
/// (`drasi_template_common::change_context`): `operation`, `identity`,
/// `element`, `before`, `after`, `removedProperties`, `effectiveFrom`,
/// `output`, `sequence` and `timestamp`, each present only when the change
/// carries it (see `components/reactions/REACTION-INPUT.md`).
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
    /// The Handlebars template. Empty means the reaction's own default
    /// (no call, or its default payload).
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

/// The templates of one route (one output alias, or the default route), one
/// per operation group: `added` (ADD), `updated` (REPLACE and PATCH) and
/// `deleted` (DELETE). `T` is the reaction's extension of each template.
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
    /// The template of an ADD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<TemplateSpec<T>>,

    /// The template of a REPLACE or PATCH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<TemplateSpec<T>>,

    /// The template of a DELETE.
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

/// The operation group a template route is chosen by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationType {
    /// An ADD.
    Add,
    /// A REPLACE or PATCH.
    Update,
    /// A DELETE.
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
