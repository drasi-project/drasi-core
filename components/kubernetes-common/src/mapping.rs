// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Kubernetes objects as graph elements.
//!
//! | Element | ID | Label | Notes |
//! | --- | --- | --- | --- |
//! | Object node | `<lowercase kind>:<metadata.uid>` | the kind (`Pod`) | properties below |
//! | Owner relation | `owns:<owner uid>:<owned uid>` | `OWNS` | `in` = owner node, `out` = owned node |
//!
//! Every node carries `name`, `namespace`, `uid`, `resourceVersion`,
//! `generation`, `creationTimestamp`, `deletionTimestamp`, `labels` and
//! `annotations`, plus kind-specific properties for `Pod`, `Deployment`,
//! `ReplicaSet`, `Node`, `Service`, `ConfigMap` and `Namespace`. Any other kind
//! carries its `spec` and `status` as JSON strings. An `OWNS` relation exists
//! only when `includeOwnerRelations` is set and the owner's kind is captured;
//! it carries `ownerKind` and `ownerApiVersion`.

use anyhow::{Context, Result};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use kube::api::DynamicObject;
use std::collections::BTreeSet;
use std::sync::Arc;

/// The label of owner relations.
pub const OWNS: &str = "OWNS";

/// The options that decide element shape.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MappingOptions {
    /// Captured kinds; only these can be owners.
    pub kinds: BTreeSet<String>,
    pub include_owner_relations: bool,
    pub exclude_annotations: BTreeSet<String>,
}

/// An owner reference that becomes an `OWNS` relation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner {
    pub uid: String,
    pub kind: String,
    pub api_version: String,
}

pub fn node_id(kind: &str, uid: &str) -> String {
    format!("{}:{uid}", kind.to_lowercase())
}

pub fn relation_id(owner_uid: &str, owned_uid: &str) -> String {
    format!("owns:{owner_uid}:{owned_uid}")
}

/// The object's `metadata.uid`, required of every mapped object.
pub fn uid(object: &DynamicObject) -> Result<&str> {
    object
        .metadata
        .uid
        .as_deref()
        .filter(|uid| !uid.is_empty())
        .context("Kubernetes object has no metadata.uid")
}

/// Maps objects of one source's selection into that source's namespace.
#[derive(Debug, Clone)]
pub struct Mapper {
    source: Arc<str>,
    options: MappingOptions,
}

impl Mapper {
    /// `source` is the element namespace: the source component's ID.
    pub fn new(source: &str, options: MappingOptions) -> Self {
        Self {
            source: Arc::from(source),
            options,
        }
    }

    pub fn options(&self) -> &MappingOptions {
        &self.options
    }

    fn reference(&self, id: &str) -> ElementReference {
        ElementReference {
            namespace: self.source.clone(),
            element_id: Arc::from(id),
        }
    }

    fn metadata(&self, id: &str, label: &str, at: u64) -> ElementMetadata {
        ElementMetadata {
            reference: self.reference(id),
            labels: Arc::from([Arc::<str>::from(label)]),
            effective_from: at,
        }
    }

    /// The object's node, observed at `at` (milliseconds).
    pub fn node(&self, kind: &str, object: &DynamicObject, at: u64) -> Result<Element> {
        let uid = uid(object)?;
        Ok(Element::Node {
            metadata: self.metadata(&node_id(kind, uid), kind, at),
            properties: crate::properties::node_properties(
                object,
                kind,
                &self.options.exclude_annotations,
            )?,
        })
    }

    /// The object's owners that become relations: none unless owner relations
    /// are enabled, and only owners of a captured kind.
    pub fn owners(&self, object: &DynamicObject) -> BTreeSet<Owner> {
        if !self.options.include_owner_relations {
            return BTreeSet::new();
        }
        object
            .metadata
            .owner_references
            .iter()
            .flatten()
            .filter(|owner| !owner.uid.is_empty() && self.options.kinds.contains(&owner.kind))
            .map(|owner| Owner {
                uid: owner.uid.clone(),
                kind: owner.kind.clone(),
                api_version: owner.api_version.clone(),
            })
            .collect()
    }

    /// The `OWNS` relation from `owner` to the owned object.
    pub fn relation(&self, owner: &Owner, owned_kind: &str, owned_uid: &str, at: u64) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert(
            "ownerKind",
            ElementValue::String(Arc::from(owner.kind.as_str())),
        );
        properties.insert(
            "ownerApiVersion",
            ElementValue::String(Arc::from(owner.api_version.as_str())),
        );
        Element::Relation {
            metadata: self.metadata(&relation_id(&owner.uid, owned_uid), OWNS, at),
            in_node: self.reference(&node_id(&owner.kind, &owner.uid)),
            out_node: self.reference(&node_id(owned_kind, owned_uid)),
            properties,
        }
    }

    pub fn delete_node(&self, kind: &str, uid: &str, at: u64) -> SourceChange {
        SourceChange::Delete {
            metadata: self.metadata(&node_id(kind, uid), kind, at),
        }
    }

    pub fn delete_relation(&self, owner_uid: &str, owned_uid: &str, at: u64) -> SourceChange {
        SourceChange::Delete {
            metadata: self.metadata(&relation_id(owner_uid, owned_uid), OWNS, at),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: serde_json::Value) -> DynamicObject {
        serde_json::from_value(value).expect("fixture object")
    }

    fn pod() -> DynamicObject {
        object(json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {
                "name": "web-0",
                "namespace": "apps",
                "uid": "pod-uid",
                "resourceVersion": "42",
                "generation": 3,
                "creationTimestamp": "2026-01-02T03:04:05Z",
                "labels": {"app": "web"},
                "annotations": {
                    "team": "blue",
                    "kubectl.kubernetes.io/last-applied-configuration": "{}"
                },
                "ownerReferences": [
                    {"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-1", "uid": "rs-uid"},
                    {"apiVersion": "example.com/v1", "kind": "Widget", "name": "w", "uid": "w-uid"}
                ]
            },
            "spec": {
                "nodeName": "node-a",
                "containers": [{
                    "name": "app",
                    "image": "nginx:1.27",
                    "imagePullPolicy": "IfNotPresent",
                    "ports": [{"containerPort": 80}],
                    "resources": {"requests": {"cpu": "100m"}, "limits": {"memory": "128Mi"}},
                    "env": [{"name": "SECRET", "value": "not-mapped"}]
                }],
                "initContainers": [{"name": "init", "image": "busybox"}]
            },
            "status": {
                "phase": "Running",
                "hostIP": "10.0.0.1",
                "podIP": "10.1.0.5",
                "startTime": "2026-01-02T03:04:06Z",
                "containerStatuses": [{
                    "name": "app",
                    "ready": true,
                    "restartCount": 2,
                    "image": "nginx:1.27",
                    "state": {"waiting": {"reason": "CrashLoopBackOff"}}
                }]
            }
        }))
    }

    fn options(include_owner_relations: bool) -> MappingOptions {
        crate::config::Selection {
            include_owner_relations,
            ..crate::config::Selection::new(vec![
                crate::ResourceSpec::new("v1", "Pod"),
                crate::ResourceSpec::new("apps/v1", "ReplicaSet"),
            ])
        }
        .mapping()
    }

    fn json_of(properties: &ElementPropertyMap, key: &str) -> serde_json::Value {
        serde_json::Value::from(
            properties
                .get(key)
                .unwrap_or_else(|| panic!("property {key}")),
        )
    }

    #[test]
    fn pod_maps_to_a_labelled_node_with_structured_properties() -> Result<()> {
        let mapper = Mapper::new("source-1", options(false));
        let Element::Node {
            metadata,
            properties,
        } = mapper.node("Pod", &pod(), 1_000)?
        else {
            panic!("node expected");
        };
        assert_eq!(metadata.reference.namespace.as_ref(), "source-1");
        assert_eq!(metadata.reference.element_id.as_ref(), "pod:pod-uid");
        assert_eq!(metadata.labels.as_ref(), [Arc::<str>::from("Pod")]);
        assert_eq!(metadata.effective_from, 1_000);
        assert_eq!(json_of(&properties, "name"), json!("web-0"));
        assert_eq!(json_of(&properties, "namespace"), json!("apps"));
        assert_eq!(json_of(&properties, "uid"), json!("pod-uid"));
        assert_eq!(json_of(&properties, "resourceVersion"), json!("42"));
        assert_eq!(json_of(&properties, "generation"), json!(3));
        assert_eq!(
            json_of(&properties, "creationTimestamp"),
            json!("2026-01-02T03:04:05Z")
        );
        assert_eq!(json_of(&properties, "deletionTimestamp"), json!(""));
        assert_eq!(json_of(&properties, "labels"), json!({"app": "web"}));
        assert_eq!(json_of(&properties, "annotations"), json!({"team": "blue"}));
        assert_eq!(json_of(&properties, "phase"), json!("Running"));
        assert_eq!(json_of(&properties, "nodeName"), json!("node-a"));
        assert_eq!(json_of(&properties, "hostIP"), json!("10.0.0.1"));
        assert_eq!(json_of(&properties, "podIP"), json!("10.1.0.5"));
        assert_eq!(json_of(&properties, "containerNames"), json!(["app"]));
        assert_eq!(
            json_of(&properties, "containerImages"),
            json!(["nginx:1.27"])
        );
        assert_eq!(json_of(&properties, "containerCount"), json!(1));
        assert_eq!(
            json_of(&properties, "containers"),
            json!([{
                "name": "app",
                "image": "nginx:1.27",
                "imagePullPolicy": "IfNotPresent",
                "ports": [{"containerPort": 80}],
                "resources": {"requests": {"cpu": "100m"}, "limits": {"memory": "128Mi"}}
            }])
        );
        assert_eq!(
            json_of(&properties, "initContainers"),
            json!([{"name": "init", "image": "busybox", "resources": {}}])
        );
        assert_eq!(
            json_of(&properties, "containerStatuses"),
            json!([{
                "name": "app", "ready": true, "restartCount": 2, "image": "nginx:1.27",
                "state": "waiting", "reason": "CrashLoopBackOff"
            }])
        );
        Ok(())
    }

    #[test]
    fn owner_relations_are_opt_in_and_limited_to_captured_kinds() {
        assert!(Mapper::new("s", options(false)).owners(&pod()).is_empty());
        let mapper = Mapper::new("s", options(true));
        let owners = mapper.owners(&pod());
        assert_eq!(
            owners.into_iter().collect::<Vec<_>>(),
            vec![Owner {
                uid: "rs-uid".into(),
                kind: "ReplicaSet".into(),
                api_version: "apps/v1".into()
            }]
        );
    }

    #[test]
    fn relation_points_from_owner_to_owned() {
        let mapper = Mapper::new("s", options(true));
        let owner = Owner {
            uid: "rs-uid".into(),
            kind: "ReplicaSet".into(),
            api_version: "apps/v1".into(),
        };
        let Element::Relation {
            metadata,
            in_node,
            out_node,
            properties,
        } = mapper.relation(&owner, "Pod", "pod-uid", 5)
        else {
            panic!("relation expected");
        };
        assert_eq!(
            metadata.reference.element_id.as_ref(),
            "owns:rs-uid:pod-uid"
        );
        assert_eq!(metadata.labels.as_ref(), [Arc::<str>::from(OWNS)]);
        assert_eq!(in_node.element_id.as_ref(), "replicaset:rs-uid");
        assert_eq!(out_node.element_id.as_ref(), "pod:pod-uid");
        assert_eq!(json_of(&properties, "ownerKind"), json!("ReplicaSet"));
        assert_eq!(json_of(&properties, "ownerApiVersion"), json!("apps/v1"));
    }

    #[test]
    fn deletes_carry_identity_and_label() {
        let mapper = Mapper::new("s", options(true));
        let SourceChange::Delete { metadata } = mapper.delete_node("Pod", "u", 9) else {
            panic!("delete expected");
        };
        assert_eq!(metadata.reference.element_id.as_ref(), "pod:u");
        assert_eq!(metadata.labels.as_ref(), [Arc::<str>::from("Pod")]);
        let SourceChange::Delete { metadata } = mapper.delete_relation("o", "u", 9) else {
            panic!("delete expected");
        };
        assert_eq!(metadata.reference.element_id.as_ref(), "owns:o:u");
        assert_eq!(metadata.labels.as_ref(), [Arc::<str>::from(OWNS)]);
    }

    #[test]
    fn kind_specific_properties() -> Result<()> {
        let mapper = Mapper::new("s", MappingOptions::default());
        let properties = |kind: &str, value: serde_json::Value| -> Result<ElementPropertyMap> {
            let mut object = object(value);
            object.metadata.uid = Some("u".into());
            match mapper.node(kind, &object, 1)? {
                Element::Node { properties, .. } => Ok(properties),
                Element::Relation { .. } => unreachable!(),
            }
        };
        let deployment = properties(
            "Deployment",
            json!({"metadata": {}, "spec": {"replicas": 3, "strategy": {"type": "RollingUpdate"},
                "template": {"spec": {"containers": [{"name": "a", "image": "i:1"}]}}},
                "status": {"readyReplicas": 2, "availableReplicas": 2, "updatedReplicas": 3}}),
        )?;
        assert_eq!(json_of(&deployment, "desiredReplicas"), json!(3));
        assert_eq!(json_of(&deployment, "readyReplicas"), json!(2));
        assert_eq!(json_of(&deployment, "strategy"), json!("RollingUpdate"));
        assert_eq!(json_of(&deployment, "containerImages"), json!(["i:1"]));
        let node = properties(
            "Node",
            json!({"metadata": {}, "spec": {"unschedulable": true},
                "status": {"nodeInfo": {"kubeletVersion": "v1.33.0", "architecture": "arm64"},
                    "allocatable": {"cpu": "4", "memory": "8Gi"},
                    "conditions": [{"type": "Ready", "status": "True"}]}}),
        )?;
        assert_eq!(json_of(&node, "ready"), json!(true));
        assert_eq!(json_of(&node, "unschedulable"), json!(true));
        assert_eq!(json_of(&node, "allocatableCpu"), json!("4"));
        assert_eq!(json_of(&node, "kubeletVersion"), json!("v1.33.0"));
        let service = properties(
            "Service",
            json!({"metadata": {}, "spec": {"type": "LoadBalancer", "clusterIP": "10.96.0.10",
                "ports": [{"port": 80}], "selector": {"app": "web"}},
                "status": {"loadBalancer": {"ingress": [{"ip": "1.2.3.4"}]}}}),
        )?;
        assert_eq!(json_of(&service, "serviceType"), json!("LoadBalancer"));
        assert_eq!(json_of(&service, "loadBalancerIP"), json!("1.2.3.4"));
        assert_eq!(json_of(&service, "selector"), json!({"app": "web"}));
        let config_map = properties(
            "ConfigMap",
            json!({"metadata": {}, "data": {"b": "2", "a": "1"}, "binaryData": {"bin": "AA=="}}),
        )?;
        assert_eq!(json_of(&config_map, "data"), json!({"a": "1", "b": "2"}));
        assert_eq!(json_of(&config_map, "dataKeys"), json!(["a", "b"]));
        assert_eq!(json_of(&config_map, "binaryDataKeys"), json!(["bin"]));
        let namespace = properties(
            "Namespace",
            json!({"metadata": {}, "status": {"phase": "Active"}}),
        )?;
        assert_eq!(json_of(&namespace, "phase"), json!("Active"));
        let widget = properties(
            "Widget",
            json!({"metadata": {}, "spec": {"size": 3}, "status": {"ready": true}}),
        )?;
        assert_eq!(json_of(&widget, "spec"), json!("{\"size\":3}"));
        assert_eq!(json_of(&widget, "status"), json!("{\"ready\":true}"));
        Ok(())
    }

    #[test]
    fn objects_without_uid_are_refused() {
        let mut object = pod();
        object.metadata.uid = None;
        assert!(Mapper::new("s", options(false))
            .node("Pod", &object, 1)
            .is_err());
    }
}
