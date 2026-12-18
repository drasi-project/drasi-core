// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider credentials across an activation. The source connects first
//! with the credentials the Host pushes at Start; each later connection of
//! the activation (a reconnect, a schema read, a paired snapshot or
//! catch-up) asks the bound identity again through the on-demand credential
//! service, unless the credentials in use are a token whose known expiry is
//! still more than [`RENEW_BEFORE`] away.

use crate::component::ConnectorFactory;
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_mssql_common::{
    capture::{session::CdcSession, CdcConnector, CdcSettings},
    client::Authentication,
};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::{
    credential_property, CredentialError, CredentialRequest, CredentialService, Credentials,
};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long before a token's known expiry the source asks for a new one.
pub(crate) const RENEW_BEFORE: Duration = Duration::from_secs(300);

/// The authentication of the current activation, shared with the schema
/// reader and the paired bootstrap providers.
pub(crate) type ActivationAuthentication = Arc<Mutex<Option<Authentication>>>;

/// The bound identity's on-demand credentials: the Host's
/// [`CredentialService`] in production.
#[async_trait]
pub trait CredentialRenewal: Send + Sync {
    /// Asks the bound identity for credentials for `request`.
    async fn renew(&self, request: CredentialRequest) -> Result<Credentials, CredentialError>;
}

#[async_trait]
impl CredentialRenewal for CredentialService {
    async fn renew(&self, request: CredentialRequest) -> Result<Credentials, CredentialError> {
        self.request(request).await
    }
}

/// The request a renewal sends: the endpoint, as at activation.
pub(crate) fn renewal_request(settings: &CdcSettings) -> CredentialRequest {
    CredentialRequest::new()
        .with("hostname", &settings.host)
        .with(credential_property::PORT, settings.port.to_string())
}

/// The authentication provider credentials give. A token is a Microsoft
/// Entra ID access token; a certificate is refused.
pub(crate) fn provider_authentication(credentials: Credentials) -> Result<Authentication> {
    credentials.validate()?;
    match credentials {
        Credentials::UsernamePassword { username, password } => {
            ensure!(
                !username.is_empty() && !password.is_empty(),
                "the identity provider returned an empty SQL login or password"
            );
            Ok(Authentication::Sql {
                user: username,
                password: password.into(),
            })
        }
        Credentials::Token { token, .. } => {
            ensure!(
                !token.is_empty(),
                "the identity provider returned an empty access token"
            );
            Ok(Authentication::AccessToken {
                token: token.into(),
            })
        }
        Credentials::Certificate { .. } => {
            anyhow::bail!("SQL Server components do not support certificate credentials")
        }
    }
}

/// The Unix millisecond from which a connection asks for new credentials
/// instead of reusing `credentials`: [`RENEW_BEFORE`] ahead of a token's
/// known expiry, otherwise at once (the next connection).
pub(crate) fn renew_at_ms(credentials: &Credentials) -> u64 {
    match credentials {
        Credentials::Token {
            expires_at_ms: Some(expires),
            ..
        } => expires.saturating_sub(u64::try_from(RENEW_BEFORE.as_millis()).unwrap_or(u64::MAX)),
        _ => 0,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Whether `error` is a credential request that may succeed if retried
/// (busy or unavailable), so a reconnect may cure it.
pub(crate) fn is_retryable_renewal(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<CredentialError>()
            .is_some_and(CredentialError::is_retryable)
    })
}

/// An identity-bound activation's credentials, renewed through the bound
/// identity when they are due. Every later connection of the activation asks
/// it: the source's reconnections, its schema reader, and its paired
/// bootstrap providers' snapshots and catch-ups.
pub(crate) struct ActivationIdentity {
    renewal: Arc<dyn CredentialRenewal>,
    authentication: ActivationAuthentication,
    /// When the credentials in use are due ([`renew_at_ms`]).
    renew_at_ms: tokio::sync::Mutex<u64>,
    /// Incremented by each renewal, so a connector built for older
    /// credentials is replaced.
    generation: AtomicU64,
}

impl ActivationIdentity {
    /// The identity of an activation whose credentials are in
    /// `authentication`, due at `renew_at_ms`.
    pub(crate) fn new(
        renewal: Arc<dyn CredentialRenewal>,
        authentication: ActivationAuthentication,
        renew_at_ms: u64,
    ) -> Self {
        Self {
            renewal,
            authentication,
            renew_at_ms: tokio::sync::Mutex::new(renew_at_ms),
            generation: AtomicU64::new(0),
        }
    }

    /// The authentication to connect to `settings`' endpoint with, renewed
    /// first when it is due and published for the source's other
    /// connections, with the renewal generation it belongs to.
    pub(crate) async fn current(&self, settings: &CdcSettings) -> Result<(Authentication, u64)> {
        let mut renew_at = self.renew_at_ms.lock().await;
        if now_ms() >= *renew_at {
            let credentials = self
                .renewal
                .renew(renewal_request(settings))
                .await
                .context("SQL Server could not renew its credentials through its identity")?;
            let next = renew_at_ms(&credentials);
            let authentication = provider_authentication(credentials)?;
            *self.authentication.lock_checked("SQL Server credential")? = Some(authentication);
            *renew_at = next;
            self.generation.fetch_add(1, Ordering::AcqRel);
            log::debug!("SQL Server source renewed its credentials through its identity");
        }
        let authentication = self
            .authentication
            .lock_checked("SQL Server credential")?
            .clone()
            .context("SQL Server activation credentials are missing")?;
        Ok((authentication, self.generation.load(Ordering::Acquire)))
    }
}

struct Current {
    connector: Arc<dyn CdcConnector>,
    generation: u64,
}

/// The connector of an activation authenticated by its identity: before it
/// connects it takes the identity's current credentials, renewed when due,
/// and replaces its connector when they changed.
pub(crate) struct RenewingConnector {
    settings: CdcSettings,
    connectors: ConnectorFactory,
    identity: Arc<ActivationIdentity>,
    current: tokio::sync::Mutex<Current>,
}

impl RenewingConnector {
    /// Wraps `connector`, which connects with the identity's credentials of
    /// the first generation.
    pub(crate) fn new(
        settings: CdcSettings,
        connectors: ConnectorFactory,
        identity: Arc<ActivationIdentity>,
        connector: Arc<dyn CdcConnector>,
    ) -> Self {
        Self {
            settings,
            connectors,
            identity,
            current: tokio::sync::Mutex::new(Current {
                connector,
                generation: 0,
            }),
        }
    }
}

#[async_trait]
impl CdcConnector for RenewingConnector {
    async fn connect(&self) -> Result<Box<dyn CdcSession>> {
        let mut current = self.current.lock().await;
        let (authentication, generation) = self.identity.current(&self.settings).await?;
        if generation != current.generation {
            current.connector = (self.connectors)(&self.settings, &authentication);
            current.generation = generation;
        }
        current.connector.connect().await
    }
}
