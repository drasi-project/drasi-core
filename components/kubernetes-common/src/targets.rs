// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Configured resources resolved through API discovery into the concrete
//! list/watch targets a component reads.
//!
//! Discovery supplies the plural resource name, the scope (namespaced or
//! cluster-scoped) and the supported verbs, so any listable and watchable type
//! works, including custom resources. A cluster-scoped resource is one
//! cluster-wide target. A namespaced resource is one target per namespace in
//! scope, or one cluster-wide target with `allNamespaces`.

use kube::api::{Api, ApiResource, DynamicObject, ListParams, WatchParams};
use kube::core::GroupVersionKind;
use kube::discovery::Scope;
use kube::runtime::watcher;
use kube::Client;

use crate::config::{NamespaceScope, Selection};
use crate::errors::ApiFailure;

/// One list/watch endpoint: a resource type in one namespace or the whole
/// cluster.
#[derive(Debug, Clone)]
pub struct Target {
    pub kind: String,
    pub api_version: String,
    pub resource: ApiResource,
    /// `None` reads every namespace (or a cluster-scoped resource).
    pub namespace: Option<String>,
}

impl Target {
    /// Stable identity of the target across activations: its kind and
    /// namespace. The API version is not part of it, so changing a kind's
    /// version re-homes its objects instead of deleting and re-creating them.
    pub fn key(&self) -> String {
        format!("{}/{}", self.kind, self.namespace.as_deref().unwrap_or("*"))
    }

    pub fn api(&self, client: Client) -> Api<DynamicObject> {
        match &self.namespace {
            Some(namespace) => Api::namespaced_with(client, namespace, &self.resource),
            None => Api::all_with(client, &self.resource),
        }
    }

    /// Human-readable target for messages: `v1 Pod in namespace apps`.
    pub fn describe(&self) -> String {
        match &self.namespace {
            Some(namespace) => format!(
                "{} {} in namespace {namespace}",
                self.api_version, self.kind
            ),
            None => format!("{} {} in all namespaces", self.api_version, self.kind),
        }
    }
}

/// Resolves every configured resource through discovery. Without configured
/// namespaces, namespaced resources are read from the client's default
/// namespace: the Worker Pod's own namespace in a cluster.
pub async fn resolve(client: &Client, selection: &Selection) -> Result<Vec<Target>, ApiFailure> {
    let mut targets = Vec::new();
    for resource in &selection.resources {
        let context = format!("discover {} {}", resource.api_version, resource.kind);
        let (group, version) = resource
            .group_version()
            .map_err(|error| ApiFailure::unusable(&context, error.to_string()))?;
        let gvk = GroupVersionKind::gvk(group, version, &resource.kind);
        let (api_resource, capabilities) = kube::discovery::pinned_kind(client, &gvk)
            .await
            .map_err(|error| ApiFailure::from_kube(&context, error))?;
        for verb in ["list", "watch"] {
            if !capabilities
                .operations
                .iter()
                .any(|operation| operation == verb)
            {
                return Err(ApiFailure::unusable(
                    &context,
                    format!("the resource does not support {verb}"),
                ));
            }
        }
        let namespaces = match (capabilities.scope, selection.scope()) {
            (Scope::Cluster, _) | (Scope::Namespaced, NamespaceScope::All) => vec![None],
            (Scope::Namespaced, NamespaceScope::Own) => {
                vec![Some(client.default_namespace().to_owned())]
            }
            (Scope::Namespaced, NamespaceScope::Listed(namespaces)) => {
                namespaces.into_iter().map(Some).collect()
            }
        };
        targets.extend(namespaces.into_iter().map(|namespace| Target {
            kind: resource.kind.clone(),
            api_version: resource.api_version.clone(),
            resource: api_resource.clone(),
            namespace,
        }));
    }
    Ok(targets)
}

/// Paged list parameters with the configured selectors.
pub fn list_params(selection: &Selection, limit: u32) -> ListParams {
    let mut params = ListParams::default().limit(limit);
    if let Some(selector) = &selection.label_selector {
        params = params.labels(selector);
    }
    if let Some(selector) = &selection.field_selector {
        params = params.fields(selector);
    }
    params
}

/// Watch parameters with the configured selectors.
pub fn watch_params(selection: &Selection, timeout_seconds: u32) -> WatchParams {
    let mut params = WatchParams::default().timeout(timeout_seconds);
    if let Some(selector) = &selection.label_selector {
        params = params.labels(selector);
    }
    if let Some(selector) = &selection.field_selector {
        params = params.fields(selector);
    }
    params
}

/// The live watcher configuration with the configured selectors.
pub fn watcher_config(selection: &Selection) -> watcher::Config {
    let mut config = watcher::Config::default();
    if let Some(selector) = &selection.label_selector {
        config = config.labels(selector);
    }
    if let Some(selector) = &selection.field_selector {
        config = config.fields(selector);
    }
    config
}
