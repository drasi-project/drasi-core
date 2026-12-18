// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! The selection and mapping options shared by the source and the snapshot
//! provider.
//!
//! Both components parse these keys with [`Selection`] and publish them with
//! [`Selection::options`], so the two schemas cannot drift. A component's own
//! keys (the source's `stream`, the provider's `pageSize`) are separated with
//! [`split`] before the selection is parsed, and every unknown key is refused.

use anyhow::{bail, ensure, Context, Result};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::ElementIdentity;
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal, RefusesSetting};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

use crate::mapping::MappingOptions;

/// The element-identity scheme of the Kubernetes source and snapshot.
pub const ELEMENT_IDENTITY_SCHEME: &str = "drasi.kubernetes/objects-v1";

/// Annotations dropped from the `annotations` property unless configured
/// otherwise: both are large, churn often and carry no query value.
pub const DEFAULT_EXCLUDED_ANNOTATIONS: [&str; 2] = [
    "kubectl.kubernetes.io/last-applied-configuration",
    "control-plane.alpha.kubernetes.io/leader",
];

/// The configuration keys [`Selection`] owns.
pub const SELECTION_KEYS: [&str; 7] = [
    "resources",
    "namespaces",
    "allNamespaces",
    "labelSelector",
    "fieldSelector",
    "includeOwnerRelations",
    "excludeAnnotations",
];

const MAX_SELECTOR_BYTES: usize = 4096;

fn default_excluded_annotations() -> Vec<String> {
    DEFAULT_EXCLUDED_ANNOTATIONS
        .iter()
        .map(|annotation| (*annotation).to_owned())
        .collect()
}

/// One Kubernetes resource type, by `apiVersion` and `kind`, exactly as it
/// appears in a manifest (`v1`/`Pod`, `apps/v1`/`Deployment`,
/// `example.com/v1`/`Widget`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceSpec {
    pub api_version: String,
    pub kind: String,
}

impl ResourceSpec {
    pub fn new(api_version: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            api_version: api_version.into(),
            kind: kind.into(),
        }
    }

    /// The `(group, version)` pair; the core group is empty.
    pub fn group_version(&self) -> Result<(&str, &str)> {
        let (group, version) = match self.api_version.split_once('/') {
            Some((group, version)) => {
                ensure!(
                    is_dns_subdomain(group),
                    "apiVersion '{}' has an invalid API group",
                    self.api_version
                );
                (group, version)
            }
            None => ("", self.api_version.as_str()),
        };
        ensure!(
            is_dns_label(version) && version.starts_with(|c: char| c.is_ascii_lowercase()),
            "apiVersion '{}' has an invalid version",
            self.api_version
        );
        Ok((group, version))
    }

    fn validate(&self) -> Result<()> {
        self.group_version()?;
        ensure!(
            !self.kind.is_empty()
                && self.kind.len() <= 63
                && self.kind.starts_with(|c: char| c.is_ascii_alphabetic())
                && self.kind.chars().all(|c| c.is_ascii_alphanumeric()),
            "kind '{}' is not a valid Kubernetes kind",
            self.kind
        );
        Ok(())
    }
}

/// Which namespaces namespaced resources are read from. Cluster-scoped
/// resources ignore it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamespaceScope {
    /// The namespace of the Kubernetes client, usually the Pod's own
    /// namespace for in-cluster configuration.
    Own,
    /// Exactly these namespaces.
    Listed(Vec<String>),
    /// Every namespace (cluster-wide list and watch permissions).
    All,
}

/// What a Kubernetes source captures and how it maps objects to elements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Selection {
    pub resources: Vec<ResourceSpec>,
    #[serde(default)]
    pub namespaces: Vec<String>,
    #[serde(default)]
    pub all_namespaces: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_selector: Option<String>,
    #[serde(default)]
    pub include_owner_relations: bool,
    #[serde(default = "default_excluded_annotations")]
    pub exclude_annotations: Vec<String>,
}

impl Selection {
    /// A selection of `resources` with every other option at its default.
    pub fn new(resources: Vec<ResourceSpec>) -> Self {
        Self {
            resources,
            namespaces: Vec::new(),
            all_namespaces: false,
            label_selector: None,
            field_selector: None,
            include_owner_relations: false,
            exclude_annotations: default_excluded_annotations(),
        }
    }

    /// Parses and validates a selection-only object.
    pub fn from_map(map: Map<String, Value>) -> Result<Self> {
        let selection: Self = serde_json::from_value(Value::Object(map))
            .context("invalid Kubernetes selection configuration")?;
        selection.validate()?;
        Ok(selection)
    }

    /// Checks every rule that needs no API access.
    pub fn validate(&self) -> Result<()> {
        ConfigurationRefusal::ensure(
            !self.resources.is_empty(),
            "resources",
            "must name at least one apiVersion and kind",
        )?;
        let mut kinds = BTreeSet::new();
        for resource in &self.resources {
            resource.validate().at_setting("resources")?;
            // Element IDs are `<kind>:<uid>`: two versions of one kind would
            // emit the same object twice under one identity.
            ConfigurationRefusal::ensure(
                kinds.insert(resource.kind.to_lowercase()),
                "resources",
                "select each kind once with one apiVersion",
            )?;
        }
        ConfigurationRefusal::ensure(
            !self.all_namespaces || self.namespaces.is_empty(),
            "namespaces",
            "namespaces and allNamespaces are mutually exclusive",
        )?;
        let mut namespaces = BTreeSet::new();
        for namespace in &self.namespaces {
            ConfigurationRefusal::ensure(
                is_dns_label(namespace),
                "namespaces",
                format!("'{namespace}' is not a valid Kubernetes namespace name"),
            )?;
            ConfigurationRefusal::ensure(
                namespaces.insert(namespace.as_str()),
                "namespaces",
                format!("'{namespace}' is listed more than once"),
            )?;
        }
        for (name, selector) in [
            ("labelSelector", &self.label_selector),
            ("fieldSelector", &self.field_selector),
        ] {
            if let Some(selector) = selector {
                ConfigurationRefusal::ensure(
                    !selector.trim().is_empty() && selector.len() <= MAX_SELECTOR_BYTES,
                    name,
                    format!("must be a nonempty selector of at most {MAX_SELECTOR_BYTES} bytes"),
                )?;
            }
        }
        ConfigurationRefusal::ensure(
            self.exclude_annotations
                .iter()
                .all(|annotation| !annotation.is_empty()),
            "excludeAnnotations",
            "entries must be nonempty annotation keys",
        )?;
        Ok(())
    }

    pub fn scope(&self) -> NamespaceScope {
        if self.all_namespaces {
            NamespaceScope::All
        } else if self.namespaces.is_empty() {
            NamespaceScope::Own
        } else {
            NamespaceScope::Listed(self.namespaces.clone())
        }
    }

    /// The options that decide element shape, compared across activations so
    /// a changed mapping re-emits every object.
    pub fn mapping(&self) -> MappingOptions {
        MappingOptions {
            kinds: self
                .resources
                .iter()
                .map(|resource| resource.kind.clone())
                .collect(),
            include_owner_relations: self.include_owner_relations,
            exclude_annotations: self.exclude_annotations.iter().cloned().collect(),
        }
    }

    /// How elements from this selection are identified. A snapshot provider
    /// and the source it serves must declare equal identities, which the graph
    /// checks when the provider's edge binds: the same resources, namespaces,
    /// selectors and mapping produce the same elements.
    pub fn element_identity(&self) -> ElementIdentity {
        let mut resources = self.resources.clone();
        resources.sort();
        let namespaces = match self.scope() {
            NamespaceScope::Own => json!({ "own": true }),
            NamespaceScope::All => json!({ "all": true }),
            NamespaceScope::Listed(listed) => {
                json!({ "listed": listed.iter().collect::<BTreeSet<_>>() })
            }
        };
        let binding = json!({
            "resources": resources,
            "namespaces": namespaces,
            "labelSelector": self.label_selector,
            "fieldSelector": self.field_selector,
            "includeOwnerRelations": self.include_owner_relations,
            "excludeAnnotations": self.exclude_annotations.iter().collect::<BTreeSet<_>>(),
        });
        ElementIdentity {
            scheme: ELEMENT_IDENTITY_SCHEME.into(),
            binding: binding.to_string(),
        }
    }

    /// Also binds the nonsecret cluster selection. Inferred settings must be
    /// resolved in the same environment by the source and snapshot provider.
    /// Secret contents never enter declarations or compatibility identities.
    pub fn element_identity_for(&self, connection: &crate::ConnectionConfig) -> ElementIdentity {
        let selection = self.element_identity();
        ElementIdentity {
            scheme: selection.scheme,
            binding: json!({
                "selection": selection.binding,
                "connection": {
                    "mode": connection.mode.unwrap_or_default(),
                    "kubeconfigPath": connection.kubeconfig_path,
                    "context": connection.context,
                    "server": connection.server,
                },
            })
            .to_string(),
        }
    }

    /// The published description of every selection key, shared by the
    /// source and the snapshot provider. Defaults equal the serde defaults.
    pub fn options() -> Vec<Field> {
        vec![
            Field::new(
                "resources",
                ValueType::Array,
                true,
                "Resource types to capture, as [{\"apiVersion\": \"v1\", \"kind\": \"Pod\"}]. \
                 Any listable and watchable type works, including custom resources; each is \
                 resolved through API discovery when the component starts. Each kind may \
                 appear once. Every object becomes a node labelled with its kind.",
            )
            .items(
                Field::item(ValueType::Object, "A Kubernetes resource type.").members(Schema::new(
                    [
                        Field::new(
                            "apiVersion",
                            ValueType::String,
                            true,
                            "Kubernetes group/version, or v1 for the core API.",
                        ),
                        Field::new(
                            "kind",
                            ValueType::String,
                            true,
                            "Case-sensitive Kubernetes kind, including custom kinds.",
                        ),
                    ],
                )),
            )
            .change(ChangeClass::State),
            Field::new(
                "namespaces",
                ValueType::Array,
                false,
                "Namespaces read for namespaced resources. Empty reads only \
                 the client's default namespace. Cluster-scoped resources \
                 ignore it. Mutually exclusive with allNamespaces.",
            )
            .items(Field::item(ValueType::String, "A namespace name."))
            .default(json!([]))
            .change(ChangeClass::State),
            Field::new(
                "allNamespaces",
                ValueType::Boolean,
                false,
                "Read namespaced resources from every namespace. Requires cluster-wide list \
                 and watch permissions (a ClusterRole).",
            )
            .default(false)
            .change(ChangeClass::State),
            Field::new(
                "labelSelector",
                ValueType::String,
                false,
                "Kubernetes label selector applied to every list and watch, for example \
                 app=web,tier!=cache.",
            )
            .default_description("No label filter.")
            .change(ChangeClass::State),
            Field::new(
                "fieldSelector",
                ValueType::String,
                false,
                "Kubernetes field selector applied to every list and watch, for example \
                 status.phase=Running. Supported fields depend on the resource type.",
            )
            .default_description("No field filter.")
            .change(ChangeClass::State),
            Field::new(
                "includeOwnerRelations",
                ValueType::Boolean,
                false,
                "Emit an OWNS relation from each owner to the objects it owns (from \
                 metadata.ownerReferences), when the owner's kind is also captured.",
            )
            .default(false)
            .change(ChangeClass::State),
            Field::new(
                "excludeAnnotations",
                ValueType::Array,
                false,
                "Annotation keys omitted from the annotations property.",
            )
            .items(Field::item(ValueType::String, "An annotation key to omit."))
            .default(json!(DEFAULT_EXCLUDED_ANNOTATIONS))
            .change(ChangeClass::State),
        ]
    }
}

/// Splits a component configuration into the component's own keys and the
/// parsed [`Selection`]. A key that is neither is refused.
pub fn split(configuration: &Value, own: &[&str]) -> Result<(Map<String, Value>, Selection)> {
    let Some(object) = configuration.as_object() else {
        bail!("Kubernetes configuration must be an object");
    };
    let mut component = Map::new();
    let mut selection = Map::new();
    for (key, value) in object {
        if own.contains(&key.as_str()) {
            component.insert(key.clone(), value.clone());
        } else if SELECTION_KEYS.contains(&key.as_str()) {
            selection.insert(key.clone(), value.clone());
        } else {
            return Err(
                ConfigurationRefusal::at(key, "unknown Kubernetes configuration field").into(),
            );
        }
    }
    Ok((component, Selection::from_map(selection)?))
}

/// The inverse of [`split`]: the component's own keys and the selection as
/// one configuration object.
pub fn merge(component: Value, selection: &Selection) -> Result<Value> {
    let Value::Object(mut merged) = component else {
        bail!("component configuration must serialize to an object");
    };
    let Value::Object(selection) = serde_json::to_value(selection)? else {
        bail!("selection must serialize to an object");
    };
    merged.extend(selection);
    Ok(Value::Object(merged))
}

/// RFC 1123 label: what Kubernetes requires of namespace names.
pub fn is_dns_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

fn is_dns_subdomain(value: &str) -> bool {
    value.len() <= 253 && value.split('.').all(is_dns_label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pods() -> Value {
        json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}]})
    }

    fn parse(value: Value) -> Result<Selection> {
        split(&value, &[]).map(|(_, selection)| selection)
    }

    #[test]
    fn minimal_selection_uses_published_defaults() -> Result<()> {
        let selection = parse(pods())?;
        assert_eq!(
            selection,
            Selection::new(vec![ResourceSpec::new("v1", "Pod")])
        );
        assert_eq!(selection.scope(), NamespaceScope::Own);
        let options = Selection::options();
        let definition = Schema::new(options);
        let details = definition.details();
        let serialized = serde_json::to_value(&selection)?;
        for (name, field) in &details.fields {
            if let Some(default) = &field.default {
                assert_eq!(Some(default), serialized.get(name), "default of {name}");
            }
        }
        assert_eq!(
            details
                .fields
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            SELECTION_KEYS.into_iter().collect()
        );
        drasi_plugin_sdk::config::ensure_camel_case(&definition.published())?;
        Ok(())
    }

    #[test]
    fn invalid_selections_are_refused() {
        let cases = [
            json!({"resources": []}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod", "plural": "pods"}]}),
            json!({"resources": [{"apiVersion": "", "kind": "Pod"}]}),
            json!({"resources": [{"apiVersion": "apps/", "kind": "Deployment"}]}),
            json!({"resources": [{"apiVersion": "/v1", "kind": "Deployment"}]}),
            json!({"resources": [{"apiVersion": "Apps/v1", "kind": "Deployment"}]}),
            json!({"resources": [{"apiVersion": "v1", "kind": ""}]}),
            json!({"resources": [{"apiVersion": "v1", "kind": "my-kind"}]}),
            json!({"resources": [
                {"apiVersion": "autoscaling/v1", "kind": "HorizontalPodAutoscaler"},
                {"apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler"}
            ]}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "namespaces": ["a"], "allNamespaces": true}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "namespaces": ["Upper"]}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "namespaces": ["a", "a"]}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "labelSelector": " "}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "excludeAnnotations": [""]}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "kubeconfig": "x"}),
            json!({"resources": [{"apiVersion": "v1", "kind": "Pod"}], "label_selector": "a=b"}),
            json!([]),
        ];
        for case in cases {
            assert!(parse(case.clone()).is_err(), "{case} must be refused");
        }
    }

    #[test]
    fn split_and_merge_round_trip() -> Result<()> {
        let mut configuration = pods();
        configuration["stream"] = json!("pods");
        configuration["allNamespaces"] = json!(true);
        configuration["labelSelector"] = json!("app=web");
        let (own, selection) = split(&configuration, &["stream"])?;
        assert_eq!(own.get("stream"), Some(&json!("pods")));
        assert_eq!(selection.scope(), NamespaceScope::All);
        let merged = merge(Value::Object(own), &selection)?;
        let (_, again) = split(&merged, &["stream"])?;
        assert_eq!(again, selection);
        assert!(
            split(&configuration, &[]).is_err(),
            "stream is not a selection key"
        );
        Ok(())
    }

    #[test]
    fn element_identity_is_canonical_and_selection_sensitive() -> Result<()> {
        let a = parse(json!({
            "resources": [{"apiVersion": "v1", "kind": "Pod"}, {"apiVersion": "apps/v1", "kind": "Deployment"}],
            "namespaces": ["b", "a"],
        }))?;
        let b = parse(json!({
            "resources": [{"apiVersion": "apps/v1", "kind": "Deployment"}, {"apiVersion": "v1", "kind": "Pod"}],
            "namespaces": ["a", "b"],
        }))?;
        assert_eq!(a.element_identity(), b.element_identity());
        assert_eq!(a.element_identity().scheme, ELEMENT_IDENTITY_SCHEME);
        let mut c = b.clone();
        c.include_owner_relations = true;
        assert_ne!(a.element_identity(), c.element_identity());
        let mut d = b.clone();
        d.label_selector = Some("app=web".into());
        assert_ne!(a.element_identity(), d.element_identity());
        let mut e = b;
        e.namespaces.clear();
        assert_ne!(a.element_identity(), e.element_identity());
        Ok(())
    }

    #[test]
    fn group_versions_parse() -> Result<()> {
        assert_eq!(ResourceSpec::new("v1", "Pod").group_version()?, ("", "v1"));
        assert_eq!(
            ResourceSpec::new("networking.k8s.io/v1", "Ingress").group_version()?,
            ("networking.k8s.io", "v1")
        );
        assert_eq!(
            ResourceSpec::new("example.com/v1beta1", "Widget").group_version()?,
            ("example.com", "v1beta1")
        );
        Ok(())
    }

    #[test]
    fn connection_identity_binds_cluster_selection_but_never_secret_contents() -> Result<()> {
        let selection = parse(pods())?;
        let mut connection = crate::ConnectionConfig::default();
        let inferred = selection.element_identity_for(&connection);
        connection.mode = Some(crate::client::ConnectionMode::Default);
        assert_eq!(inferred, selection.element_identity_for(&connection));
        connection.server = Some("https://cluster.example".into());
        assert_ne!(inferred, selection.element_identity_for(&connection));
        connection.mode = Some(crate::client::ConnectionMode::Kubeconfig);
        connection.kubeconfig_content = Some("secret-one".into());
        let first = selection.element_identity_for(&connection);
        connection.kubeconfig_content = Some("secret-two".into());
        assert_eq!(first, selection.element_identity_for(&connection));
        assert!(!first.binding.contains("secret-"));
        Ok(())
    }
}
