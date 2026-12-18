// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GitHub App identity provider's configuration and its published schema.

use drasi_github_common::{
    rest::{parse_api_url, DEFAULT_API_URL},
    GitHubApp, RepositorySelector,
};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal};
use serde_json::Value;
use std::fmt;
use url::Url;

/// Every setting the schema publishes.
const SETTINGS: [&str; 6] = [
    "appId",
    "privateKey",
    "apiUrl",
    "installationId",
    "repositories",
    "appJwt",
];

/// The published configuration. The provider keeps only caches, so every
/// field is `runtime`: a change builds it again.
pub(crate) fn definition() -> Schema {
    use ValueType::*;
    Schema::new([
        Field::new(
            "appId",
            String,
            true,
            "The GitHub App's ID, or its client ID. Write a numeric ID as a string.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "privateKey",
            String,
            true,
            "The App's private key: an RSA key in PEM, PKCS#1 as GitHub generates it, or PKCS#8.",
        )
        .secret()
        .change(ChangeClass::Runtime),
        Field::new(
            "apiUrl",
            String,
            false,
            "The REST API's base URL: https://api.github.com/, or https://<host>/api/v3/ for GitHub Enterprise Server. A request's hostname must be its host.",
        )
        .default(Value::from(DEFAULT_API_URL))
        .change(ChangeClass::Runtime),
        Field::new(
            "installationId",
            Integer,
            false,
            "Issue tokens of this installation only, instead of finding the installation of each requested repository or owner. A request naming another account's repository or owner is denied.",
        )
        .minimum(1)
        .change(ChangeClass::Runtime),
        Field::array(
            "repositories",
            false,
            "The repositories (owner/name, or owner/* for every repository of the owner) a request may name; others are denied. An owner's token reaches the owner's repositories listed here. When nonempty, every installation-token request must name a resource, even with installationId. Empty allows every repository the App is installed on.",
            Field::item(String, "owner/name or owner/*."),
        )
        .default(Value::Array(Vec::new()))
        .change(ChangeClass::Runtime),
        Field::new(
            "appJwt",
            Boolean,
            false,
            "Answer scope: app requests with the App's own JWT (valid for nine minutes), which reading the App's webhook delivery log needs. The JWT can act as the App everywhere it is installed.",
        )
        .default(Value::Bool(false))
        .change(ChangeClass::Runtime),
    ])
}

/// A provider's parsed configuration, with the published defaults.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GitHubAppIdentityProviderConfig {
    /// The App's ID, or its client ID.
    pub(crate) app_id: String,
    /// The App's private key, PEM.
    pub(crate) private_key: String,
    /// The REST API's base URL.
    pub(crate) api_url: Url,
    /// The one installation to issue tokens of.
    pub(crate) installation_id: Option<u64>,
    /// The repositories a request may name; empty serves every repository
    /// the App is installed on.
    pub(crate) repositories: Vec<RepositorySelector>,
    /// Whether `scope: app` requests get the App's JWT.
    pub(crate) app_jwt: bool,
}

impl fmt::Debug for GitHubAppIdentityProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubAppIdentityProviderConfig")
            .field("app_id", &self.app_id)
            .field("private_key", &"[REDACTED]")
            .field("api_url", &self.api_url.as_str())
            .field("installation_id", &self.installation_id)
            .field("repositories", &self.repositories)
            .field("app_jwt", &self.app_jwt)
            .finish()
    }
}

impl GitHubAppIdentityProviderConfig {
    /// Parses and checks a configuration, the private key included, without
    /// building a client: `validate` and `create` share it. A refusal names
    /// its setting and never quotes a value.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigurationRefusal`] naming the first refused setting.
    pub(crate) fn from_value(configuration: &Value) -> anyhow::Result<Self> {
        let settings = configuration
            .as_object()
            .ok_or_else(|| ConfigurationRefusal::new("the configuration must be an object"))?;
        if let Some(unknown) = settings
            .keys()
            .find(|key| !SETTINGS.contains(&key.as_str()))
        {
            return Err(ConfigurationRefusal::at(
                unknown.as_str(),
                "is not a setting of this identity provider",
            )
            .into());
        }
        let setting = |key: &str| settings.get(key).filter(|value| !value.is_null());
        let text = |key: &'static str| match setting(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .map(Some)
                .ok_or_else(|| ConfigurationRefusal::at(key, "must be a string")),
        };
        let app_id = text("appId")?
            .map(str::trim)
            .filter(|app_id| !app_id.is_empty())
            .ok_or_else(|| {
                ConfigurationRefusal::at("appId", "must name the GitHub App: its ID or client ID")
            })?;
        let private_key = text("privateKey")?
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                ConfigurationRefusal::at("privateKey", "must be the App's private key")
            })?;
        GitHubApp::check_private_key(private_key).map_err(|_| {
            ConfigurationRefusal::at(
                "privateKey",
                "must be an RSA private key of 2048 to 8192 bits in PEM, PKCS#1 or PKCS#8",
            )
        })?;
        let api_url = parse_api_url(text("apiUrl")?.unwrap_or(DEFAULT_API_URL)).map_err(|_| {
            ConfigurationRefusal::at(
                "apiUrl",
                "must be an http or https URL without credentials, a query or a fragment",
            )
        })?;
        let installation_id = setting("installationId")
            .map(|value| {
                value.as_u64().filter(|id| *id >= 1).ok_or_else(|| {
                    ConfigurationRefusal::at("installationId", "must be a positive integer")
                })
            })
            .transpose()?;
        let repositories = match setting("repositories") {
            None => Vec::new(),
            Some(Value::Array(entries)) => entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    entry
                        .as_str()
                        .and_then(|entry| RepositorySelector::parse(entry).ok())
                        .ok_or_else(|| {
                            ConfigurationRefusal::at(
                                "repositories",
                                format!("the entry at index {index} is not owner/name or owner/*"),
                            )
                        })
                })
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(ConfigurationRefusal::at(
                    "repositories",
                    "must be a list of owner/name or owner/* entries",
                )
                .into())
            }
        };
        let app_jwt = setting("appJwt")
            .map(|value| {
                value
                    .as_bool()
                    .ok_or_else(|| ConfigurationRefusal::at("appJwt", "must be true or false"))
            })
            .transpose()?
            .unwrap_or(false);
        Ok(Self {
            app_id: app_id.to_owned(),
            private_key: private_key.to_owned(),
            api_url,
            installation_id,
            repositories,
            app_jwt,
        })
    }

    /// The API's host, which a request's `hostname` must name.
    pub(crate) fn hostname(&self) -> &str {
        self.api_url.host_str().unwrap_or_default()
    }
}
