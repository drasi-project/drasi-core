// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use anyhow::{Context, Result};
use drasi_kubernetes_common::{ConnectionConfig, SharedClientProvider};
use drasi_plugin_sdk::contracts::{ClassifiedError, FailureKind};
use drasi_plugin_sdk::{credential_property, CredentialRequest, CredentialService, Credentials};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Mutex;

struct Current {
    credentials: Option<Credentials>,
    first: bool,
}

/// Activation-only identity. Neither credentials nor expiry enter configuration.
pub(super) struct ActivationClient {
    provider: SharedClientProvider,
    connection: ConnectionConfig,
    current: Mutex<Current>,
    renewal: Option<CredentialService>,
    renew_at_ms: AtomicU64,
    unknown_expiry: std::sync::atomic::AtomicBool,
    identity_bound: bool,
}

fn now_ms() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default()
}

impl ActivationClient {
    pub(super) fn new(
        provider: SharedClientProvider,
        connection: ConnectionConfig,
        credentials: Option<Credentials>,
        renewal: Option<CredentialService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            identity_bound: credentials.is_some(),
            provider,
            connection,
            current: Mutex::new(Current {
                credentials,
                first: true,
            }),
            renewal,
            renew_at_ms: AtomicU64::new(u64::MAX),
            unknown_expiry: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(super) async fn connect(&self) -> Result<kube::Client> {
        let mut current = self.current.lock().await;
        if current.credentials.is_some()
            && !current.first
            && now_ms() >= self.renew_at_ms.load(Ordering::Acquire)
        {
            let (hostname, port) = self.connection.endpoint()?;
            let service = self
                .renewal
                .as_ref()
                .context("Kubernetes identity renewal requires the bound credential service")?;
            current.credentials = Some(
                service
                    .request(
                        CredentialRequest::new()
                            .with("hostname", hostname)
                            .with(credential_property::PORT, port.to_string()),
                    )
                    .await?,
            );
        }
        if let Some(credentials) = &current.credentials {
            let renew_at = validate(credentials)
                .map_err(|error| ClassifiedError::new(FailureKind::Authentication, error))?;
            self.unknown_expiry.store(
                !matches!(
                    credentials,
                    Credentials::Token {
                        expires_at_ms: Some(_),
                        ..
                    }
                ),
                Ordering::Release,
            );
            self.renew_at_ms.store(renew_at, Ordering::Release);
        }
        let client = self
            .provider
            .client(&self.connection, current.credentials.clone())
            .await?;
        current.first = false;
        Ok(client)
    }

    pub(super) fn renewal_delay(&self) -> Duration {
        let at = self.renew_at_ms.load(Ordering::Acquire);
        // Unknown-expiry credentials are refreshed on the next connection,
        // and periodically while a watch remains open.
        if at == u64::MAX {
            Duration::from_secs(86400)
        } else if self.unknown_expiry.load(Ordering::Acquire) {
            Duration::from_secs(300)
        } else {
            Duration::from_millis(at.saturating_sub(now_ms()).clamp(1, 86_400_000))
        }
    }

    pub(super) fn identity_bound(&self) -> bool {
        self.identity_bound
    }
}

fn validate(credentials: &Credentials) -> Result<u64> {
    credentials.validate()?;
    match credentials {
        Credentials::Token {
            token,
            expires_at_ms,
            ..
        } => {
            anyhow::ensure!(
                !token.is_empty(),
                "Kubernetes identity returned an empty token"
            );
            if let Some(expires) = expires_at_ms {
                let now = now_ms();
                anyhow::ensure!(
                    *expires > now,
                    "Kubernetes identity returned an expired token"
                );
                Ok(expires - 30_000.min((expires - now) / 2))
            } else {
                Ok(0)
            }
        }
        Credentials::Certificate { .. } => Ok(0),
        Credentials::UsernamePassword { .. } => {
            anyhow::bail!("Kubernetes identity requires token or certificate credentials")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use drasi_kubernetes_common::testing::MockApi;
    use drasi_plugin_sdk::contracts::sync::MutexExt;
    use drasi_plugin_sdk::testing::identity_credential_service;
    use drasi_plugin_sdk::{IdentityProvider, ProviderError};
    use std::sync::Mutex as StdMutex;

    struct Identity(StdMutex<Vec<CredentialRequest>>);
    #[async_trait]
    impl IdentityProvider for Identity {
        async fn get_credentials(
            &self,
            request: &CredentialRequest,
        ) -> Result<Credentials, ProviderError> {
            self.0.lock_recover().push(request.clone());
            Ok(token("renewed", Some(now_ms() + 600_000)))
        }
    }

    fn token(value: &str, expires_at_ms: Option<u64>) -> Credentials {
        Credentials::Token {
            username: String::new(),
            token: value.into(),
            expires_at_ms,
        }
    }

    #[tokio::test]
    async fn activation_uses_start_credentials_and_renews_only_when_due() -> Result<()> {
        let api = MockApi::start().await;
        let identity = Arc::new(Identity(StdMutex::default()));
        let renewal = identity_credential_service(identity.clone())?;
        let client = ActivationClient::new(
            Arc::new(api.client("apps")),
            ConnectionConfig {
                server: Some("https://cluster.example:6443".into()),
                ..Default::default()
            },
            Some(token("start", Some(now_ms() + 600_000))),
            Some(renewal),
        );
        client.connect().await?;
        client.connect().await?;
        assert!(identity.0.lock_recover().is_empty());
        client.renew_at_ms.store(0, Ordering::Release);
        client.connect().await?;
        let requests = identity.0.lock_recover();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].get("hostname"), Some("cluster.example"));
        assert_eq!(requests[0].get("port"), Some("6443"));
        Ok(())
    }

    #[tokio::test]
    async fn unknown_expiry_renews_on_reconnect_and_invalid_credentials_fail() -> Result<()> {
        let api = MockApi::start().await;
        let identity = Arc::new(Identity(StdMutex::default()));
        let client = ActivationClient::new(
            Arc::new(api.client("apps")),
            ConnectionConfig {
                server: Some("https://cluster.example".into()),
                ..Default::default()
            },
            Some(token("start", None)),
            Some(identity_credential_service(identity.clone())?),
        );
        client.connect().await?;
        assert_eq!(client.renewal_delay(), Duration::from_secs(300));
        client.connect().await?;
        assert_eq!(identity.0.lock_recover().len(), 1);
        assert!(validate(&token("expired", Some(now_ms().saturating_sub(1)))).is_err());
        assert!(validate(&token("", None)).is_err());
        assert!(validate(&Credentials::UsernamePassword {
            username: "u".into(),
            password: "p".into()
        })
        .is_err());
        Ok(())
    }
}
