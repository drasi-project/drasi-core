// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Node properties shared by the Kubernetes source and snapshot provider.
//! Timestamps are RFC 3339
//! UTC strings exactly as the API serves them (`2026-01-02T03:04:05Z`).

use drasi_plugin_sdk::types::models::{ElementPropertyMap, ElementValue};
use kube::api::DynamicObject;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub(crate) fn node_properties(
    object: &DynamicObject,
    kind: &str,
    exclude_annotations: &BTreeSet<String>,
) -> anyhow::Result<ElementPropertyMap> {
    let metadata = &object.metadata;
    let mut properties = ElementPropertyMap::new();
    let text = |value: Option<&String>| json!(value.cloned().unwrap_or_default());
    properties.insert("name", ElementValue::from(&text(metadata.name.as_ref())));
    properties.insert(
        "namespace",
        ElementValue::from(&text(metadata.namespace.as_ref())),
    );
    properties.insert("uid", ElementValue::from(&text(metadata.uid.as_ref())));
    properties.insert(
        "resourceVersion",
        ElementValue::from(&text(metadata.resource_version.as_ref())),
    );
    properties.insert(
        "generation",
        ElementValue::Integer(metadata.generation.unwrap_or_default()),
    );
    let timestamp = |value: Value| match value {
        Value::Null => json!(""),
        value => value,
    };
    properties.insert(
        "creationTimestamp",
        ElementValue::from(&timestamp(serde_json::to_value(
            &metadata.creation_timestamp,
        )?)),
    );
    properties.insert(
        "deletionTimestamp",
        ElementValue::from(&timestamp(serde_json::to_value(
            &metadata.deletion_timestamp,
        )?)),
    );
    let labels = metadata.labels.clone().unwrap_or_default();
    properties.insert("labels", ElementValue::from(&serde_json::to_value(labels)?));
    let mut annotations = metadata.annotations.clone().unwrap_or_default();
    annotations.retain(|key, _| !exclude_annotations.contains(key));
    properties.insert(
        "annotations",
        ElementValue::from(&serde_json::to_value(annotations)?),
    );
    add_kind_specific_properties(&mut properties, kind, &object.data);
    Ok(properties)
}

fn add_kind_specific_properties(properties: &mut ElementPropertyMap, kind: &str, data: &Value) {
    let spec = data.get("spec").unwrap_or(&Value::Null);
    let status = data.get("status").unwrap_or(&Value::Null);
    match kind {
        "Pod" => add_pod_properties(properties, spec, status),
        "Deployment" => add_deployment_properties(properties, spec, status),
        "ReplicaSet" => add_replicaset_properties(properties, spec, status),
        "Node" => add_node_properties(properties, spec, status),
        "Service" => add_service_properties(properties, spec, status),
        "ConfigMap" => add_configmap_properties(properties, data),
        "Namespace" => add_namespace_properties(properties, status),
        _ => {
            properties.insert("spec", ElementValue::from(&to_json_string(spec)));
            properties.insert("status", ElementValue::from(&to_json_string(status)));
        }
    }
}

fn add_pod_properties(properties: &mut ElementPropertyMap, spec: &Value, status: &Value) {
    add_string(properties, "phase", status.get("phase"));
    add_string(properties, "nodeName", spec.get("nodeName"));
    add_string(properties, "hostIP", status.get("hostIP"));
    add_string(properties, "podIP", status.get("podIP"));
    add_string(properties, "startTime", status.get("startTime"));

    let containers = container_list(spec.get("containers"));
    let names: Vec<Value> = containers
        .iter()
        .filter_map(|container| container.get("name").cloned())
        .collect();
    let images: Vec<Value> = containers
        .iter()
        .filter_map(|container| container.get("image").cloned())
        .collect();
    properties.insert(
        "containerCount",
        ElementValue::Integer(i64::try_from(containers.len()).unwrap_or(i64::MAX)),
    );
    properties.insert("containers", ElementValue::from(&Value::Array(containers)));
    properties.insert(
        "initContainers",
        ElementValue::from(&Value::Array(container_list(spec.get("initContainers")))),
    );
    properties.insert("containerNames", ElementValue::from(&Value::Array(names)));
    properties.insert("containerImages", ElementValue::from(&Value::Array(images)));
    let statuses = status
        .get("containerStatuses")
        .and_then(Value::as_array)
        .map(|statuses| container_statuses(statuses))
        .unwrap_or_default();
    properties.insert(
        "containerStatuses",
        ElementValue::from(&Value::Array(statuses)),
    );
}

fn template_containers(spec: &Value) -> Vec<Value> {
    spec.get("template")
        .and_then(|template| template.get("spec"))
        .and_then(|spec| spec.get("containers"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn field_of(containers: &[Value], field: &str) -> Value {
    Value::Array(
        containers
            .iter()
            .filter_map(|container| container.get(field).cloned())
            .collect(),
    )
}

fn add_deployment_properties(properties: &mut ElementPropertyMap, spec: &Value, status: &Value) {
    add_integer(properties, "desiredReplicas", spec.get("replicas"));
    add_integer(properties, "readyReplicas", status.get("readyReplicas"));
    add_integer(
        properties,
        "availableReplicas",
        status.get("availableReplicas"),
    );
    add_integer(properties, "updatedReplicas", status.get("updatedReplicas"));
    add_string(
        properties,
        "strategy",
        spec.get("strategy")
            .and_then(|strategy| strategy.get("type")),
    );
    let containers = template_containers(spec);
    properties.insert(
        "containerNames",
        ElementValue::from(&field_of(&containers, "name")),
    );
    properties.insert(
        "containerImages",
        ElementValue::from(&field_of(&containers, "image")),
    );
}

fn add_replicaset_properties(properties: &mut ElementPropertyMap, spec: &Value, status: &Value) {
    add_integer(properties, "desiredReplicas", spec.get("replicas"));
    add_integer(properties, "readyReplicas", status.get("readyReplicas"));
    add_integer(
        properties,
        "availableReplicas",
        status.get("availableReplicas"),
    );
    properties.insert(
        "containerImages",
        ElementValue::from(&field_of(&template_containers(spec), "image")),
    );
}

fn add_node_properties(properties: &mut ElementPropertyMap, spec: &Value, status: &Value) {
    let node_info = status.get("nodeInfo");
    let allocatable = status.get("allocatable");
    add_bool(properties, "unschedulable", spec.get("unschedulable"));
    add_string(properties, "podCIDR", spec.get("podCIDR"));
    add_string(
        properties,
        "kubeletVersion",
        node_info.and_then(|info| info.get("kubeletVersion")),
    );
    add_string(
        properties,
        "osImage",
        node_info.and_then(|info| info.get("osImage")),
    );
    add_string(
        properties,
        "architecture",
        node_info.and_then(|info| info.get("architecture")),
    );
    add_string(
        properties,
        "allocatableCpu",
        allocatable.and_then(|resources| resources.get("cpu")),
    );
    add_string(
        properties,
        "allocatableMemory",
        allocatable.and_then(|resources| resources.get("memory")),
    );
    let ready = status
        .get("conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().any(|condition| {
                condition.get("type").and_then(Value::as_str) == Some("Ready")
                    && condition.get("status").and_then(Value::as_str) == Some("True")
            })
        });
    properties.insert("ready", ElementValue::Bool(ready));
}

fn add_service_properties(properties: &mut ElementPropertyMap, spec: &Value, status: &Value) {
    add_string(properties, "serviceType", spec.get("type"));
    add_string(properties, "clusterIP", spec.get("clusterIP"));
    if let Some(ip) = status
        .get("loadBalancer")
        .and_then(|balancer| balancer.get("ingress"))
        .and_then(Value::as_array)
        .and_then(|ingress| ingress.first())
        .and_then(|first| first.get("ip"))
    {
        add_string(properties, "loadBalancerIP", Some(ip));
    }
    let ports = spec
        .get("ports")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    properties.insert("ports", ElementValue::from(&Value::Array(ports)));
    let selector = spec
        .get("selector")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    properties.insert("selector", ElementValue::from(&Value::Object(selector)));
}

fn sorted_keys(map: &Map<String, Value>) -> Value {
    let keys: BTreeSet<&String> = map.keys().collect();
    Value::Array(keys.into_iter().cloned().map(Value::String).collect())
}

fn add_configmap_properties(properties: &mut ElementPropertyMap, data: &Value) {
    let data_map = data
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let binary = data
        .get("binaryData")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    properties.insert("dataKeys", ElementValue::from(&sorted_keys(&data_map)));
    properties.insert("binaryDataKeys", ElementValue::from(&sorted_keys(&binary)));
    properties.insert("data", ElementValue::from(&Value::Object(data_map)));
}

fn add_namespace_properties(properties: &mut ElementPropertyMap, status: &Value) {
    add_string(properties, "phase", status.get("phase"));
}

/// The scheduling-relevant fields of each container; environment variables
/// and mounts are deliberately not mapped.
fn container_list(containers: Option<&Value>) -> Vec<Value> {
    containers
        .and_then(Value::as_array)
        .map(|containers| {
            containers
                .iter()
                .map(|container| {
                    let mut mapped = Map::new();
                    for field in ["name", "image", "imagePullPolicy", "ports"] {
                        if let Some(value) = container.get(field) {
                            mapped.insert(field.to_owned(), value.clone());
                        }
                    }
                    let mut resources = Map::new();
                    for field in ["requests", "limits"] {
                        if let Some(value) = container
                            .get("resources")
                            .and_then(|resources| resources.get(field))
                            .filter(|value| value.is_object())
                        {
                            resources.insert(field.to_owned(), value.clone());
                        }
                    }
                    mapped.insert("resources".to_owned(), Value::Object(resources));
                    Value::Object(mapped)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn container_statuses(statuses: &[Value]) -> Vec<Value> {
    statuses
        .iter()
        .map(|status| {
            let state = status
                .get("state")
                .and_then(Value::as_object)
                .and_then(|state| state.keys().next().cloned())
                .unwrap_or_default();
            let reason = status
                .get("state")
                .and_then(|state| state.get("waiting"))
                .and_then(|waiting| waiting.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            json!({
                "name": status.get("name").and_then(Value::as_str).unwrap_or_default(),
                "ready": status.get("ready").and_then(Value::as_bool).unwrap_or(false),
                "restartCount": status.get("restartCount").and_then(Value::as_i64).unwrap_or_default(),
                "image": status.get("image").and_then(Value::as_str).unwrap_or_default(),
                "state": state,
                "reason": reason,
            })
        })
        .collect()
}

fn to_json_string(value: &Value) -> Value {
    Value::String(serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned()))
}

fn add_string(properties: &mut ElementPropertyMap, key: &str, value: Option<&Value>) {
    let value = value.and_then(Value::as_str).unwrap_or_default();
    properties.insert(key, ElementValue::from(&json!(value)));
}

fn add_integer(properties: &mut ElementPropertyMap, key: &str, value: Option<&Value>) {
    properties.insert(
        key,
        ElementValue::Integer(value.and_then(Value::as_i64).unwrap_or_default()),
    );
}

fn add_bool(properties: &mut ElementPropertyMap, key: &str, value: Option<&Value>) {
    properties.insert(
        key,
        ElementValue::Bool(value.and_then(Value::as_bool).unwrap_or(false)),
    );
}
