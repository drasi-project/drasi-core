// Copyright 2026 The Drasi Authors.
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

//! Template configuration of the HTTP reaction.
//!
//! The HTTP reaction layers its fields (URL, method, headers) on top of the
//! shared template primitives in [`drasi_reaction_common::templates`]. The
//! `template` field inherited from [`TemplateSpec`] is the HTTP request body;
//! `url`, `method`, and `headers` come from the flattened [`HttpCallExt`].

use anyhow::Context;
use reqwest::{
    header::{HeaderName, HeaderValue},
    Method, Url,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use drasi_reaction_common::{OperationType, RouteTemplates, TemplateSpec};

/// HTTP-specific extension flattened next to the shared [`TemplateSpec`]'s
/// `template` (request body) field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpCallExt {
    /// URL path (appended to the base URL) or absolute URL.
    /// Supports Handlebars template syntax.
    #[serde(default)]
    pub url: String,

    /// HTTP method: GET, POST, PUT, DELETE, PATCH (case-insensitive).
    /// Defaults to POST when empty.
    #[serde(default)]
    pub method: String,

    /// Additional HTTP headers as key-value pairs.
    /// Header values support Handlebars templates.
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

/// Spec for a single HTTP call: a body template plus URL, method, headers.
pub type HttpCallSpec = TemplateSpec<HttpCallExt>;

/// One route: a separate [`HttpCallSpec`] for each operation.
pub type HttpRoute = RouteTemplates<HttpCallExt>;

/// The HTTP reaction's `outputTemplates`: per-output routes and a default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HttpRouting {
    /// Fallback template used when no per-output route matches. When neither
    /// this nor a matching `routes` entry exists, the reaction handles the change
    /// as configured by its `unroutedChanges`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_template: Option<HttpRoute>,

    /// Per-output route overrides keyed by output alias or its last dotted
    /// segment.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub routes: HashMap<String, HttpRoute>,
}

/// Checks the static parts of a call spec: the method, the header names and
/// every untemplated header value. The templates themselves are compiled by
/// the reaction with `drasi-template-common`, the same engine that renders them.
fn validate_call_spec(spec: &HttpCallSpec) -> anyhow::Result<()> {
    parse_http_method(&spec.extension.method).context("HTTP method")?;
    let mut names = std::collections::BTreeSet::new();
    for (key, value) in &spec.extension.headers {
        let name = HeaderName::from_bytes(key.as_bytes())
            .with_context(|| format!("invalid HTTP header name '{key}'"))?;
        anyhow::ensure!(
            names.insert(name.as_str().to_owned()),
            "duplicate HTTP template header name ignoring case"
        );
        if !value.contains("{{") {
            HeaderValue::from_str(value)
                .with_context(|| format!("invalid static value for HTTP header '{key}'"))?;
        }
    }
    Ok(())
}

/// Checks the static parts of every call spec in a route.
fn validate_route(qc: &HttpRoute) -> anyhow::Result<()> {
    if let Some(spec) = &qc.added {
        validate_call_spec(spec).context("'added' template")?;
    }
    if let Some(spec) = &qc.updated {
        validate_call_spec(spec).context("'updated' template")?;
    }
    if let Some(spec) = &qc.deleted {
        validate_call_spec(spec).context("'deleted' template")?;
    }
    Ok(())
}

impl HttpRouting {
    /// Checks the static parts of every template: each HTTP method, header
    /// name and untemplated header value. Route keys are checked against the
    /// reaction's outputs with `drasi_template_common::routing::validate_routes`,
    /// and template syntax by compiling every template with
    /// `drasi-template-common`, the engine that renders them.
    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(default) = &self.default_template {
            validate_route(default).context("default template")?;
        }
        for (key, qc) in &self.routes {
            validate_route(qc).with_context(|| format!("route '{key}'"))?;
        }
        Ok(())
    }
}

/// Checks the rule for an HTTP base URL: http or https, with a host, and
/// without a query string or fragment.
///
/// # Errors
///
/// Returns an error naming the rule `base_url` breaks.
pub fn validate_base_url(base_url: &str) -> anyhow::Result<()> {
    let url = Url::parse(base_url).context("invalid URL")?;
    match url.scheme() {
        "http" | "https" => {}
        scheme => anyhow::bail!("unsupported URL scheme '{scheme}'; expected http or https"),
    }
    if url.host_str().is_none() {
        anyhow::bail!("URL must include a host");
    }
    if url.query().is_some() || url.fragment().is_some() {
        anyhow::bail!("URL must not include a query string or fragment");
    }
    Ok(())
}

/// Checks the rule for an HTTP `batchEndpoint`: an absolute, untemplated path.
///
/// # Errors
///
/// Returns an error naming the rule `endpoint` breaks.
pub fn validate_batch_endpoint(endpoint: &str) -> anyhow::Result<()> {
    if endpoint.is_empty() {
        anyhow::bail!("must not be empty");
    }
    if !endpoint.starts_with('/') || endpoint.starts_with("//") {
        anyhow::bail!("must be an absolute path beginning with a single '/'");
    }
    if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        anyhow::bail!("must be a path, not an absolute URL");
    }
    if endpoint.contains("{{") {
        anyhow::bail!("does not support Handlebars templates");
    }
    Ok(())
}

/// Parses a configured HTTP method, case-insensitively; empty is `POST`.
///
/// # Errors
///
/// Returns an error for a method other than GET, POST, PUT, PATCH or
/// DELETE.
pub fn parse_http_method(method: &str) -> anyhow::Result<Method> {
    match method.trim().to_ascii_uppercase().as_str() {
        "" | "POST" => Ok(Method::POST),
        "GET" => Ok(Method::GET),
        "PUT" => Ok(Method::PUT),
        "DELETE" => Ok(Method::DELETE),
        "PATCH" => Ok(Method::PATCH),
        other => anyhow::bail!(
            "unsupported HTTP method '{other}'; expected GET, POST, PUT, PATCH, or DELETE"
        ),
    }
}

/// Resolves a rendered template URL: an absolute URL must have the base
/// URL's scheme, host and port; a path is appended to the base URL.
///
/// # Errors
///
/// Returns an error for an absolute URL on another origin or an invalid
/// URL.
pub fn resolve_http_url(base_url: &str, rendered_url: &str) -> anyhow::Result<String> {
    if rendered_url.starts_with("http://") || rendered_url.starts_with("https://") {
        let base = Url::parse(base_url).context("invalid baseUrl")?;
        let resolved = Url::parse(rendered_url).context("invalid rendered URL")?;
        if base.scheme() != resolved.scheme()
            || base.host_str() != resolved.host_str()
            || base.port_or_known_default() != resolved.port_or_known_default()
        {
            anyhow::bail!(
                "rendered URL '{rendered_url}' must match baseUrl scheme, host, and port"
            );
        }
        Ok(rendered_url.to_string())
    } else {
        Ok(format!("{base_url}{rendered_url}"))
    }
}
