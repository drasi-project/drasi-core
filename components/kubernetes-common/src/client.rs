// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Explicit Kubernetes connection selection. Local kubeconfig and mounted
//! ServiceAccount credentials remain under kube-client's refresh policy.

use anyhow::{Context, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ChangeClass, ConfigurationRefusal, SecretString};
use drasi_plugin_sdk::Credentials;
use kube::config::{KubeConfigOptions, Kubeconfig};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// How the Kubernetes client obtains its cluster and authentication settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionMode {
    /// kube-client inference, including ServiceAccount and local kubeconfig.
    #[default]
    Default,
    /// Mounted ServiceAccount only; never falls back to local kubeconfig.
    InCluster,
    /// Explicit local kubeconfig selection.
    Kubeconfig,
}

/// Shared source and snapshot connection settings. Secret content is redacted.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ConnectionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig_content: Option<SecretString>,
    /// An explicit cluster URL, also the pure activation-identity endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

impl ConnectionConfig {
    /// Checks configuration-only rules without reading files or credentials.
    pub fn validate(&self) -> Result<()> {
        ConfigurationRefusal::ensure(
            self.mode == Some(ConnectionMode::Kubeconfig)
                || (self.kubeconfig_path.is_none()
                    && self.context.is_none()
                    && self.kubeconfig_content.is_none()),
            "connection.mode",
            "kubeconfigPath, context and kubeconfigContent require kubeconfig mode",
        )?;
        ConfigurationRefusal::ensure(
            !(self.kubeconfig_path.is_some() && self.kubeconfig_content.is_some()),
            "connection.kubeconfigContent",
            "choose kubeconfigPath or kubeconfigContent, not both",
        )?;
        for (setting, value) in [
            ("connection.kubeconfigPath", &self.kubeconfig_path),
            ("connection.context", &self.context),
        ] {
            ConfigurationRefusal::ensure(
                value.as_ref().is_none_or(|value| !value.trim().is_empty()),
                setting,
                "must not be empty",
            )?;
        }
        if self.server.is_some() {
            self.endpoint()?;
        }
        Ok(())
    }

    /// Returns an explicitly configured HTTP endpoint without external I/O.
    pub fn endpoint(&self) -> Result<(String, u16)> {
        let server = self.server.as_deref().ok_or_else(|| {
            ConfigurationRefusal::at(
                "connection.server",
                "an explicit API server URL is required with an identity binding",
            )
        })?;
        let uri: http::Uri = server.parse().map_err(|_| {
            ConfigurationRefusal::at("connection.server", "must be an absolute HTTP(S) URL")
        })?;
        ConfigurationRefusal::ensure(
            matches!(uri.scheme_str(), Some("https" | "http"))
                && uri.host().is_some()
                && uri
                    .authority()
                    .is_some_and(|authority| !authority.as_str().contains('@'))
                && uri.path_and_query().is_none_or(|path| path.as_str() == "/"),
            "connection.server",
            "must be an absolute HTTP(S) URL without user info, path or query",
        )?;
        Ok((
            uri.host()
                .context("validated server host is missing")?
                .to_owned(),
            uri.port_u16()
                .unwrap_or(if uri.scheme_str() == Some("https") {
                    443
                } else {
                    80
                }),
        ))
    }
}

/// Connection schema shared by both Kubernetes plugins.
pub fn definition() -> Field {
    Field::object(
        "connection",
        false,
        "Kubernetes cluster selection; defaults to kube-client inference.",
        Schema::new([
            Field::new("mode", ValueType::String, false, "default infers client configuration; inCluster uses only the mounted ServiceAccount; kubeconfig selects a local configuration.")
                .allowed(["default", "inCluster", "kubeconfig"].map(serde_json::Value::from))
                .default_description("default"),
            Field::new("kubeconfigPath", ValueType::String, false, "Local kubeconfig path; kubeconfig mode only."),
            Field::new("context", ValueType::String, false, "Kubeconfig context; kubeconfig mode only."),
            Field::new("kubeconfigContent", ValueType::String, false, "Kubeconfig YAML from a secret reference; kubeconfig mode only.").secret(),
            Field::new("server", ValueType::String, false, "Explicit API server URL, overriding the selected cluster URL; required with identity binding."),
        ]),
    ).change(ChangeClass::State)
}

/// Creates clients only during Start or snapshot reads, never construction.
#[async_trait]
pub trait ClientProvider: Send + Sync + 'static {
    async fn client(
        &self,
        connection: &ConnectionConfig,
        credentials: Option<Credentials>,
    ) -> Result<kube::Client>;
}

pub type SharedClientProvider = Arc<dyn ClientProvider>;

/// Ordinary kube-client connectivity, without a Worker dependency.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultClientProvider;

fn identity_authentication(credentials: Credentials) -> Result<kube::config::AuthInfo> {
    credentials.validate()?;
    let mut auth = kube::config::AuthInfo::default();
    match credentials {
        Credentials::Token { token, .. } => {
            anyhow::ensure!(
                !token.is_empty(),
                "Kubernetes identity returned an empty token"
            );
            auth.token = Some(secrecy::SecretString::from(token));
        }
        Credentials::Certificate {
            cert_pem, key_pem, ..
        } => {
            auth.client_certificate_data = Some(STANDARD.encode(cert_pem));
            auth.client_key_data = Some(secrecy::SecretString::from(STANDARD.encode(key_pem)));
        }
        Credentials::UsernamePassword { .. } => {
            anyhow::bail!("Kubernetes identity requires token or certificate credentials");
        }
    }
    Ok(auth)
}

#[async_trait]
impl ClientProvider for DefaultClientProvider {
    async fn client(
        &self,
        connection: &ConnectionConfig,
        credentials: Option<Credentials>,
    ) -> Result<kube::Client> {
        connection.validate()?;
        let options = KubeConfigOptions {
            context: connection.context.clone(),
            ..Default::default()
        };
        let mut config = match connection.mode.unwrap_or_default() {
            ConnectionMode::Default if credentials.is_some() && connection.server.is_some() => {
                kube::Config::new(
                    connection
                        .server
                        .as_deref()
                        .context("identity server missing")?
                        .parse()?,
                )
            }
            ConnectionMode::Default => kube::Config::infer().await?,
            ConnectionMode::InCluster => kube::Config::incluster()?,
            ConnectionMode::Kubeconfig => {
                if let Some(content) = &connection.kubeconfig_content {
                    let kubeconfig = Kubeconfig::from_yaml(content.expose())
                        .context("invalid secret kubeconfigContent")?;
                    kube::Config::from_custom_kubeconfig(kubeconfig, &options).await?
                } else if let Some(path) = &connection.kubeconfig_path {
                    let kubeconfig = Kubeconfig::read_from(path)?;
                    kube::Config::from_custom_kubeconfig(kubeconfig, &options).await?
                } else {
                    kube::Config::from_kubeconfig(&options).await?
                }
            }
        };
        if let Some(server) = &connection.server {
            config.cluster_url = server.parse()?;
        }
        if let Some(credentials) = credentials {
            // A bound identity is the only auth authority for this activation.
            config.auth_info = identity_authentication(credentials)?;
        }
        Ok(kube::Client::try_from(config)?)
    }
}

/// Hosts and fake-API tests may supply an already configured client.
#[async_trait]
impl ClientProvider for kube::Client {
    async fn client(&self, _: &ConnectionConfig, _: Option<Credentials>) -> Result<kube::Client> {
        Ok(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connection_selection_is_explicit_and_secret_debug_is_redacted() -> Result<()> {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "mode": "kubeconfig", "context": "dev",
            "kubeconfigContent": "DO-NOT-PRINT", "server": "https://cluster.example:6443"
        }))?;
        config.validate()?;
        assert_eq!(config.endpoint()?, ("cluster.example".into(), 6443));
        assert!(!format!("{config:?}").contains("DO-NOT-PRINT"));
        let bad = ConnectionConfig {
            mode: Some(ConnectionMode::InCluster),
            ..config
        };
        assert!(bad.validate().is_err());
        for server in [
            "file:///tmp/kube",
            "https://user:pass@cluster",
            "https://cluster/api",
            "https://cluster?token=secret",
        ] {
            assert!(ConnectionConfig {
                server: Some(server.into()),
                ..Default::default()
            }
            .validate()
            .is_err());
        }
        Ok(())
    }

    #[test]
    fn identity_certificates_use_kubeconfig_base64_encoding() -> Result<()> {
        use secrecy::ExposeSecret;
        let auth = identity_authentication(Credentials::Certificate {
            cert_pem: "CERTIFICATE PEM".into(),
            key_pem: "PRIVATE KEY PEM".into(),
            username: None,
        })?;
        assert_eq!(
            STANDARD.decode(auth.client_certificate_data.context("certificate")?)?,
            b"CERTIFICATE PEM"
        );
        assert_eq!(
            STANDARD.decode(auth.client_key_data.context("key")?.expose_secret())?,
            b"PRIVATE KEY PEM"
        );
        assert!(auth.token.is_none());
        Ok(())
    }
}
