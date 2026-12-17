// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Access tokens for GitHub requests. Every request names the scope it needs
//! a token for: a repository, an owner (to list its repositories) or the
//! GitHub App itself (its webhook's delivery log). Three providers answer:
//!
//! - [`StaticToken`]: one token for everything, such as a fine-grained
//!   personal access token, for development;
//! - [`GitHubApp`]: a GitHub App's installation tokens. It signs the App's
//!   JWT with its private key, finds the installation that serves each
//!   repository or owner, and caches each token it issues, by installation
//!   and by the repositories the token reaches ([`TokenReach`]), until
//!   shortly before it expires;
//! - [`HostCredentials`]: the Host's credential service, answered by an
//!   identity provider such as `drasi.identity-provider/github-app`, which uses [`GitHubApp`].

use crate::{
    repository::RepositoryName,
    rest::{self, GitHubClientOptions, GitHubError},
};
use async_trait::async_trait;
use base64::Engine as _;
use drasi_plugin_sdk::contracts::sync::MutexExt;
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What a token is requested for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenScope {
    /// Requests about one repository.
    Repository(RepositoryName),
    /// Requests about an owner (an organization or a user), such as listing
    /// its repositories.
    Owner(String),
    /// Requests as the GitHub App itself, such as reading its webhook's
    /// delivery log. Needs the App's JWT.
    App,
}

impl TokenScope {
    /// The scope of requests about `repository`.
    pub fn repository(repository: &RepositoryName) -> Self {
        Self::Repository(repository.clone())
    }

    /// The owner the scope is about, if any.
    pub fn owner(&self) -> Option<&str> {
        match self {
            Self::Repository(repository) => Some(repository.owner()),
            Self::Owner(owner) => Some(owner),
            Self::App => None,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Repository(repository) => format!("repository:{}", repository.key()),
            Self::Owner(owner) => format!("owner:{}", owner.to_ascii_lowercase()),
            Self::App => "app".into(),
        }
    }
}

/// A bearer token and, when known, when it expires. `Debug` never shows the
/// token.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken {
    token: String,
    expires_at: Option<SystemTime>,
}

impl AccessToken {
    /// A token that expires at `expires_at`, if it expires.
    pub fn new(token: impl Into<String>, expires_at: Option<SystemTime>) -> Self {
        Self {
            token: token.into(),
            expires_at,
        }
    }

    /// The token itself. Never log it.
    pub fn secret(&self) -> &str {
        &self.token
    }

    /// When the token expires, when known.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }

    /// The expiry as Unix milliseconds, when known.
    pub fn expires_at_ms(&self) -> Option<u64> {
        self.expires_at
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
    }

    /// Whether the token is still valid `margin` from now.
    pub fn valid_for(&self, margin: Duration) -> bool {
        self.expires_at.is_none_or(|expiry| {
            SystemTime::now()
                .checked_add(margin)
                .is_some_and(|deadline| deadline < expiry)
        })
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("token", &"[REDACTED]")
            .field("expires_at_ms", &self.expires_at_ms())
            .finish()
    }
}

/// Gives the token for each request's scope.
#[async_trait]
pub trait TokenProvider: Send + Sync + 'static {
    /// The token to use for a request in `scope`.
    ///
    /// # Errors
    ///
    /// Returns a [`GitHubError`]: transient when the issuer can't be reached
    /// now, a refusal when no token can be had for the scope.
    async fn token(&self, scope: &TokenScope) -> Result<AccessToken, GitHubError>;

    /// Forgets `token` after GitHub refused it (401). Returns whether asking
    /// again may give another token.
    fn invalidate(&self, _scope: &TokenScope, _token: &AccessToken) -> bool {
        false
    }
}

/// One token for every repository and owner, such as a fine-grained personal
/// access token. It cannot act as a GitHub App.
pub struct StaticToken(AccessToken);

impl StaticToken {
    /// A provider of `token`.
    pub fn new(token: impl Into<String>) -> Self {
        Self(AccessToken::new(token, None))
    }
}

#[async_trait]
impl TokenProvider for StaticToken {
    async fn token(&self, scope: &TokenScope) -> Result<AccessToken, GitHubError> {
        match scope {
            TokenScope::App => Err(GitHubError::refused(
                "a fixed token cannot act as a GitHub App; configure the App to read its delivery log",
            )),
            _ => Ok(self.0.clone()),
        }
    }
}

/// How long before an installation token expires it is replaced.
pub const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);
/// How long the App's JWT lives; GitHub accepts at most ten minutes.
const JWT_LIFETIME: Duration = Duration::from_secs(9 * 60);
/// How far the JWT is backdated, for clock drift.
const JWT_BACKDATE: Duration = Duration::from_secs(60);

/// The repositories an installation token reaches. GitHub restricts a token
/// to the repositories its request names
/// (`POST /app/installations/{id}/access_tokens` with `repositories`); a
/// request that names none gets a token for every repository the
/// installation covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenReach {
    /// Every repository the installation covers.
    Installation,
    /// Only these repositories, all of the installation's account. GitHub
    /// takes them by name, without their owner.
    Repositories(Vec<RepositoryName>),
}

impl TokenReach {
    /// Only `repository`.
    pub fn repository(repository: &RepositoryName) -> Self {
        Self::Repositories(vec![repository.clone()])
    }

    /// The repositories' case-insensitive keys, sorted and without
    /// duplicates; `None` for the whole installation.
    fn keys(&self) -> Option<Vec<String>> {
        match self {
            Self::Installation => None,
            Self::Repositories(repositories) => {
                let mut keys: Vec<String> = repositories.iter().map(RepositoryName::key).collect();
                keys.sort();
                keys.dedup();
                Some(keys)
            }
        }
    }

    /// The token request's body.
    fn body(&self) -> Value {
        match self {
            Self::Installation => json!({}),
            Self::Repositories(repositories) => {
                let mut seen = std::collections::HashSet::new();
                let names: Vec<&str> = repositories
                    .iter()
                    .filter(|repository| seen.insert(repository.key()))
                    .map(RepositoryName::name)
                    .collect();
                json!({ "repositories": names })
            }
        }
    }
}

/// Which cached token a request may reuse: its installation and what the
/// token reaches.
type TokenKey = (u64, Option<Vec<String>>);

/// One cached token. A request renews it while holding only this slot's
/// lock, so requests for other tokens never wait for it, and a renewal
/// that is cancelled leaves the slot as it was.
type TokenSlot = Arc<tokio::sync::Mutex<Option<AccessToken>>>;

/// A GitHub App, issuing installation tokens.
pub struct GitHubApp {
    issuer: Value,
    key: ring::signature::RsaKeyPair,
    random: ring::rand::SystemRandom,
    http: reqwest::Client,
    options: GitHubClientOptions,
    /// Installation IDs by scope, found once each.
    installations: Mutex<HashMap<String, u64>>,
    /// The tokens issued, by installation and reach.
    tokens: Mutex<HashMap<TokenKey, TokenSlot>>,
}

impl fmt::Debug for GitHubApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubApp")
            .field("app", &self.issuer)
            .finish_non_exhaustive()
    }
}

impl GitHubApp {
    /// The App with ID or client ID `app`, signing with `private_key_pem`
    /// (the PEM key GitHub generates, PKCS#1 or PKCS#8), on the API that
    /// `options` names.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty App ID, a key that is not an RSA
    /// private key of 2048 to 8192 bits, or an HTTP client that can't be
    /// built.
    pub fn new(
        app: &str,
        private_key_pem: &str,
        options: GitHubClientOptions,
    ) -> anyhow::Result<Self> {
        let app = app.trim();
        anyhow::ensure!(!app.is_empty(), "the GitHub App ID is empty");
        Ok(Self {
            // GitHub takes the App ID as a number, or the client ID as a string.
            issuer: app
                .parse::<u64>()
                .map_or_else(|_| Value::from(app), Value::from),
            key: rsa_key(private_key_pem)?,
            random: ring::rand::SystemRandom::new(),
            http: rest::http_client(&options)?,
            options,
            installations: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
        })
    }

    /// Checks that [`GitHubApp::new`] accepts `private_key_pem`: an RSA
    /// private key of 2048 to 8192 bits, PKCS#1 or PKCS#8 PEM. It builds
    /// nothing, so a configuration can be checked without a client.
    ///
    /// # Errors
    ///
    /// Returns an error, which never quotes the key, for anything else.
    pub fn check_private_key(private_key_pem: &str) -> anyhow::Result<()> {
        rsa_key(private_key_pem).map(drop)
    }

    /// The App's JWT, valid for nine minutes.
    ///
    /// # Errors
    ///
    /// Returns a refusal if signing fails.
    pub fn jwt(&self) -> Result<AccessToken, GitHubError> {
        let now = SystemTime::now();
        let seconds = |time: SystemTime| {
            time.duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or_default()
        };
        let encode = |value: &Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
        };
        let expires = now + JWT_LIFETIME;
        let message = format!(
            "{}.{}",
            encode(&json!({"alg": "RS256", "typ": "JWT"})),
            encode(&json!({
                "iat": seconds(now - JWT_BACKDATE),
                "exp": seconds(expires),
                "iss": self.issuer,
            }))
        );
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &ring::signature::RSA_PKCS1_SHA256,
                &self.random,
                message.as_bytes(),
                &mut signature,
            )
            .map_err(|_| GitHubError::refused("the GitHub App key could not sign"))?;
        Ok(AccessToken::new(
            format!(
                "{message}.{}",
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(signature)
            ),
            Some(expires),
        ))
    }

    /// `GET path` as the App itself, with its JWT: the App's own operations,
    /// such as `app` (the App) and `app/installations/{id}` (one of its
    /// installations).
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn app_get(&self, path: &str) -> Result<Value, GitHubError> {
        self.app_request(Method::GET, path, None).await
    }

    /// The ID of the installation that serves `scope`, found once.
    ///
    /// # Errors
    ///
    /// Returns a refusal when the App is not installed there, or the
    /// request's [`GitHubError`].
    pub async fn installation(&self, scope: &TokenScope) -> Result<u64, GitHubError> {
        self.find_installation(scope).await.map(|(id, _)| id)
    }

    /// The installation that serves `scope`, and whether it was cached.
    async fn find_installation(&self, scope: &TokenScope) -> Result<(u64, bool), GitHubError> {
        let key = scope.key();
        if let Some(id) = self.installations.lock_recover().get(&key) {
            return Ok((*id, true));
        }
        let paths = match scope {
            TokenScope::Repository(repository) => vec![format!(
                "repos/{}/{}/installation",
                repository.owner(),
                repository.name()
            )],
            TokenScope::Owner(owner) => vec![
                format!("orgs/{owner}/installation"),
                format!("users/{owner}/installation"),
            ],
            TokenScope::App => {
                return Err(GitHubError::refused(
                    "the App acts as itself, not as an installation",
                ))
            }
        };
        let mut last = None;
        for path in paths {
            match self.app_request(Method::GET, &path, None).await {
                Ok(installation) => {
                    let id = installation["id"]
                        .as_u64()
                        .ok_or_else(|| GitHubError::refused("the installation has no ID"))?;
                    self.installations.lock_recover().insert(key, id);
                    return Ok((id, false));
                }
                Err(error) if error.status == Some(404) => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        // The scope's owner or repository comes from a request: it stays out
        // of the message, which callers log.
        Err(GitHubError {
            message: "the GitHub App is not installed for the requested resource's owner".into(),
            ..last.unwrap_or_else(|| GitHubError::refused("no installation"))
        })
    }

    /// A token of installation `installation` for every repository it
    /// covers, reused until five minutes before it expires.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn installation_token(&self, installation: u64) -> Result<AccessToken, GitHubError> {
        self.reaching_token(installation, &TokenReach::Installation)
            .await
    }

    /// A token of installation `installation` that reaches what `reach`
    /// names, reused until five minutes before it expires. A token GitHub
    /// issues without an expiry is not reused, since it could not be
    /// renewed in time.
    ///
    /// # Errors
    ///
    /// Returns a refusal for a reach without repositories, or the request's
    /// [`GitHubError`].
    pub async fn reaching_token(
        &self,
        installation: u64,
        reach: &TokenReach,
    ) -> Result<AccessToken, GitHubError> {
        let keys = reach.keys();
        if keys.as_ref().is_some_and(Vec::is_empty) {
            return Err(GitHubError::refused(
                "a restricted installation token names at least one repository",
            ));
        }
        let slot = self
            .tokens
            .lock_recover()
            .entry((installation, keys))
            .or_default()
            .clone();
        let mut held = slot.lock().await;
        if let Some(token) = held
            .as_ref()
            .filter(|token| token.valid_for(TOKEN_REFRESH_MARGIN))
        {
            return Ok(token.clone());
        }
        let issued = self
            .app_request(
                Method::POST,
                &format!("app/installations/{installation}/access_tokens"),
                Some(&reach.body()),
            )
            .await?;
        let token = issued["token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| GitHubError::refused("GitHub issued no installation token"))?;
        let expires_at = issued["expires_at"]
            .as_str()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
            .and_then(|time| u64::try_from(time.timestamp_millis()).ok())
            .and_then(|millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis)));
        let token = AccessToken::new(token, expires_at);
        *held = token.expires_at().is_some().then(|| token.clone());
        Ok(token)
    }

    /// A token reaching what `reach` names, of the installation that serves
    /// `scope` ([`GitHubApp::installation`]). When GitHub no longer knows a
    /// cached installation (404: the App was uninstalled, or reinstalled
    /// under a new ID), that installation is forgotten and the scope's is
    /// found again, once.
    ///
    /// # Errors
    ///
    /// Returns a refusal when the App is not installed there, or the
    /// request's [`GitHubError`].
    pub async fn scoped_token(
        &self,
        scope: &TokenScope,
        reach: &TokenReach,
    ) -> Result<AccessToken, GitHubError> {
        let (installation, cached) = self.find_installation(scope).await?;
        match self.reaching_token(installation, reach).await {
            Err(error) if cached && error.status == Some(404) => {
                self.forget_installation(installation);
                let installation = self.installation(scope).await?;
                self.reaching_token(installation, reach).await
            }
            other => other,
        }
    }

    /// Forgets installation `installation`: the scopes it served and the
    /// tokens it issued.
    fn forget_installation(&self, installation: u64) {
        self.installations
            .lock_recover()
            .retain(|_, id| *id != installation);
        self.tokens
            .lock_recover()
            .retain(|(id, _), _| *id != installation);
    }

    /// Forgets every installation found and every token issued: the next
    /// request asks GitHub again. A renewal in flight keeps its token to
    /// itself.
    pub fn forget(&self) {
        self.installations.lock_recover().clear();
        self.tokens.lock_recover().clear();
    }

    async fn app_request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, GitHubError> {
        let url = self
            .options
            .api_url
            .join(path)
            .map_err(|error| GitHubError::refused(format!("invalid API path: {error}")))?;
        let jwt = self.jwt()?;
        Ok(
            rest::send(&self.http, &self.options, method, url, jwt.secret(), body)
                .await?
                .body,
        )
    }
}

#[async_trait]
impl TokenProvider for GitHubApp {
    /// The App's JWT for [`TokenScope::App`]; otherwise a token for every
    /// repository of the installation that serves the scope.
    async fn token(&self, scope: &TokenScope) -> Result<AccessToken, GitHubError> {
        match scope {
            TokenScope::App => self.jwt(),
            _ => self.scoped_token(scope, &TokenReach::Installation).await,
        }
    }

    fn invalidate(&self, scope: &TokenScope, token: &AccessToken) -> bool {
        if matches!(scope, TokenScope::App) {
            return false;
        }
        // Forget the refused token and the scope's installation, which may
        // have been replaced; the next request finds both again.
        let Some(id) = self.installations.lock_recover().remove(&scope.key()) else {
            return true;
        };
        let slot = self
            .tokens
            .lock_recover()
            .get(&(id, TokenReach::Installation.keys()))
            .cloned();
        match slot.map(|slot| {
            slot.try_lock().map(|mut held| {
                if held.as_ref() == Some(token) {
                    *held = None;
                }
            })
        }) {
            // Another request is renewing the token right now.
            Some(Err(_)) => false,
            _ => true,
        }
    }
}

/// Parses an RSA private key, PKCS#1 or PKCS#8 PEM.
fn rsa_key(pem: &str) -> anyhow::Result<ring::signature::RsaKeyPair> {
    use rustls_pki_types::{pem::PemObject, PrivateKeyDer};
    // The parse error is dropped on purpose: it can quote lines of the key.
    let key = PrivateKeyDer::from_pem_slice(pem.trim().as_bytes())
        .map_err(|_| anyhow::anyhow!("the GitHub App private key is not a PEM private key"))?;
    let pair = match &key {
        PrivateKeyDer::Pkcs1(der) => ring::signature::RsaKeyPair::from_der(der.secret_pkcs1_der()),
        PrivateKeyDer::Pkcs8(der) => {
            ring::signature::RsaKeyPair::from_pkcs8(der.secret_pkcs8_der())
        }
        _ => anyhow::bail!("the GitHub App private key is not an RSA key"),
    };
    pair.map_err(|error| {
        anyhow::Error::msg(error.to_string()).context("the GitHub App private key is refused")
    })
}

/// Tokens from the Host's credential service, which the component's bound
/// identity provider answers. Each request names its scope: `resource` is
/// `owner/name` or `owner`, `scope` is `app` for the App itself, and
/// `hostname` is the API's host, which the provider checks. Tokens are kept
/// until five minutes before they expire; one of unknown expiry is asked
/// for again at each use. A retryable failure of the request is transient,
/// any other a refusal.
pub struct HostCredentials {
    service: drasi_plugin_sdk::CredentialService,
    hostname: String,
    cache: Mutex<HashMap<String, AccessToken>>,
}

impl HostCredentials {
    /// Tokens from `service`, for the API at `api_url`.
    pub fn new(service: drasi_plugin_sdk::CredentialService, api_url: &url::Url) -> Self {
        Self {
            service,
            hostname: api_url.host_str().unwrap_or_default().to_owned(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// The credential request for `scope`.
    pub fn request(&self, scope: &TokenScope) -> drasi_plugin_sdk::CredentialRequest {
        let request = drasi_plugin_sdk::CredentialRequest::new().with("hostname", &self.hostname);
        match scope {
            TokenScope::Repository(repository) => request.with("resource", repository.full_name()),
            TokenScope::Owner(owner) => request.with("resource", owner.clone()),
            TokenScope::App => request.with("scope", "app"),
        }
    }
}

#[async_trait]
impl TokenProvider for HostCredentials {
    async fn token(&self, scope: &TokenScope) -> Result<AccessToken, GitHubError> {
        let key = scope.key();
        if let Some(token) = self
            .cache
            .lock_recover()
            .get(&key)
            .filter(|token| token.valid_for(TOKEN_REFRESH_MARGIN))
        {
            return Ok(token.clone());
        }
        let credentials = self
            .service
            .request(self.request(scope))
            .await
            .map_err(|error| GitHubError {
                status: None,
                transient: error.is_retryable(),
                retry_after: None,
                message: error.to_string(),
            })?;
        let token = match credentials {
            drasi_plugin_sdk::Credentials::Token {
                token,
                expires_at_ms,
                ..
            } => AccessToken::new(
                token,
                expires_at_ms
                    .and_then(|millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis))),
            ),
            other => {
                return Err(GitHubError::refused(format!(
                    "the identity provider returned {} credentials; GitHub needs a token",
                    other.kind()
                )))
            }
        };
        if token.expires_at_ms().is_some() {
            self.cache.lock_recover().insert(key, token.clone());
        }
        Ok(token)
    }

    fn invalidate(&self, scope: &TokenScope, token: &AccessToken) -> bool {
        let mut cache = self.cache.lock_recover();
        let key = scope.key();
        if cache.get(&key) == Some(token) {
            cache.remove(&key);
        }
        true
    }
}

/// A provider for a shared client, by reference.
pub type SharedTokens = Arc<dyn TokenProvider>;

#[cfg(test)]
mod tests;
