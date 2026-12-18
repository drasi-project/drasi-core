// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! RBAC preflight: proves list **and** watch access to one target before a
//! component reports Running.
//!
//! List and watch are separate RBAC verbs, and a watch stream reports its
//! HTTP failure only when first read, so both are checked explicitly: a
//! one-item list, then a watch request whose response status is inspected
//! without reading the (untrusted, possibly endless) body.

use kube::api::{Api, DynamicObject};
use kube::Client;

use crate::config::Selection;
use crate::errors::ApiFailure;
use crate::targets::{self, Target};

/// Server-side bound of the preflight watch; the stream is dropped as soon as
/// its status is known.
const PREFLIGHT_WATCH_SECONDS: u32 = 1;

pub async fn check(
    client: &Client,
    selection: &Selection,
    target: &Target,
) -> Result<(), ApiFailure> {
    let api: Api<DynamicObject> = target.api(client.clone());
    let list_context = format!("list {}", target.describe());
    let list = api
        .list(&targets::list_params(selection, 1))
        .await
        .map_err(|error| ApiFailure::from_kube(&list_context, error))?;
    let version = list.metadata.resource_version.unwrap_or_default();
    let watch_context = format!("watch {}", target.describe());
    let request = kube::core::Request::new(api.resource_url())
        .watch(
            &targets::watch_params(selection, PREFLIGHT_WATCH_SECONDS),
            &version,
        )
        .map_err(|error| ApiFailure::from_kube(&watch_context, kube::Error::BuildRequest(error)))?;
    let response = client
        .send(request.map(kube::client::Body::from))
        .await
        .map_err(|error| ApiFailure::from_kube(&watch_context, error))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let reason = status.canonical_reason().unwrap_or("Unknown status");
    let failure = kube::core::Status::failure(&format!("watch request failed: {status}"), reason)
        .with_code(status.as_u16());
    Err(ApiFailure::from_kube(
        &watch_context,
        kube::Error::Api(Box::new(failure)),
    ))
}
