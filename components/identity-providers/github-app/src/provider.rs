// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GitHub App identity provider: checks each request's destination, then
//! answers it with an installation token of the App that reaches what the
//! request names, or with the App's JWT.

use crate::config::GitHubAppIdentityProviderConfig;
use crate::{GITHUB_APP_KIND, REQUEST_BUDGET, TOKEN_USERNAME};
use async_trait::async_trait;
use drasi_github_common::{
    auth::TokenReach, repository, AccessToken, GitHubApp, GitHubClientOptions, GitHubError,
    RepositoryName, RepositorySelector, TokenScope,
};
use drasi_plugin_sdk::{
    credential_property, CredentialRequest, Credentials, IdentityProvider, ProviderError,
    ProviderErrorReason,
};
use serde_json::Value;
use std::time::Duration;

/// The property the Host sends at activation with the endpoint's host; the
/// SDK has no constant for it.
const HOSTNAME: &str = "hostname";

/// How the REST client's message for a success it could not parse begins
/// (`drasi_github_common::rest`); the client counts it as transient, but
/// such an answer is unusable.
const UNREADABLE: &str = "unreadable response";

/// Issues a GitHub App's installation tokens, and its JWT when configured.
pub(crate) struct GitHubAppIdentityProvider {
    app: GitHubApp,
    config: GitHubAppIdentityProviderConfig,
    /// The provider's resource (`ProviderScope::resource`): it runs outside
    /// any component's telemetry scope, so its log records name it.
    resource: String,
    /// The configured installation's account (its login), from `open`'s
    /// check or else learned at the first request that needs it.
    account: tokio::sync::Mutex<Option<String>>,
}

/// What a request is given, once its destination is checked.
enum Grant {
    /// The App's own JWT.
    AppJwt,
    /// An installation token.
    Token(TokenGrant),
}

/// Which installation token a request is given.
enum TokenGrant {
    /// A token of the configured installation that reaches `reach`. The
    /// requested resource's `owner`, when it names one, must be the
    /// installation's account.
    Configured {
        installation: u64,
        owner: Option<String>,
        reach: TokenReach,
    },
    /// A token that reaches `reach`, of the installation that serves `scope`.
    Found {
        scope: TokenScope,
        reach: TokenReach,
    },
}

/// What a call to GitHub was for, as a failure's message names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    /// `GET /app`: whether GitHub accepts the App's JWT.
    App,
    /// `GET /app/installations/{id}`: the configured installation.
    Installation,
    /// Finding the requested resource's installation and issuing its token.
    Token,
}

impl Call {
    fn what(self) -> &'static str {
        match self {
            Self::App => "the App's check",
            Self::Installation => "the configured installation's check",
            Self::Token => "the installation token request",
        }
    }
}

impl GitHubAppIdentityProvider {
    /// A provider of `config` for resource `resource`, whose calls to GitHub
    /// each take at most `timeout`. Builds the HTTP client; no I/O.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be built.
    pub(crate) fn new(
        config: GitHubAppIdentityProviderConfig,
        resource: &str,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let options = GitHubClientOptions {
            api_url: config.api_url.clone(),
            timeout,
            ..GitHubClientOptions::default()
        };
        Ok(Self {
            app: GitHubApp::new(&config.app_id, &config.private_key, options)?,
            config,
            resource: resource.to_owned(),
            account: tokio::sync::Mutex::new(None),
        })
    }

    /// What `request` is given, or why it is refused. A refusal names the
    /// property, never its value.
    fn grant(&self, request: &CredentialRequest) -> Result<Grant, ProviderError> {
        if let Some(hostname) = request.get(HOSTNAME) {
            if !hostname.eq_ignore_ascii_case(self.config.hostname()) {
                return Err(ProviderError::denied(
                    "the request's hostname is not the host of this provider's apiUrl",
                ));
            }
        }
        match request.get(credential_property::SCOPE) {
            Some("app") if self.config.app_jwt => return Ok(Grant::AppJwt),
            Some("app") => {
                return Err(ProviderError::denied(
                    "this provider does not issue the App's JWT for scope app: appJwt is false",
                ))
            }
            Some(_) => {
                return Err(ProviderError::denied(
                    "the request's scope is not one this provider serves: it serves only app",
                ))
            }
            None => {}
        }
        let Some(resource) = request.get(credential_property::RESOURCE) else {
            return match self.config.installation_id {
                Some(installation) => Ok(Grant::Token(TokenGrant::Configured {
                    installation,
                    owner: None,
                    reach: TokenReach::Installation,
                })),
                None => Err(ProviderError::invalid(
                    "the request has no resource property: a repository (owner/name) or an owner",
                )),
            };
        };
        let not_a_resource = || {
            ProviderError::invalid(
                "the resource property is not a repository (owner/name) or an owner",
            )
        };
        let (scope, reach) = if resource.contains('/') {
            let repository = RepositoryName::parse(resource).map_err(|_| not_a_resource())?;
            if !self.config.repositories.is_empty()
                && !repository::serves(&self.config.repositories, &repository)
            {
                return Err(ProviderError::denied(
                    "the requested repository is not in this provider's repositories",
                ));
            }
            let reach = TokenReach::repository(&repository);
            (TokenScope::Repository(repository), reach)
        } else {
            let owner = RepositorySelector::parse(&format!("{resource}/*"))
                .map_err(|_| not_a_resource())?
                .owner()
                .to_owned();
            let reach = self.owner_reach(&owner)?;
            (TokenScope::Owner(owner), reach)
        };
        Ok(Grant::Token(match self.config.installation_id {
            Some(installation) => TokenGrant::Configured {
                installation,
                owner: scope.owner().map(str::to_owned),
                reach,
            },
            None => TokenGrant::Found { scope, reach },
        }))
    }

    /// What an owner's token reaches: the whole installation when
    /// `repositories` is empty or names `owner/*`, else the owner's
    /// repositories it names. An owner it names no repository of is denied.
    fn owner_reach(&self, owner: &str) -> Result<TokenReach, ProviderError> {
        if self.config.repositories.is_empty() {
            return Ok(TokenReach::Installation);
        }
        let mut named = Vec::new();
        for selector in &self.config.repositories {
            match selector {
                RepositorySelector::Owner(served) if served.eq_ignore_ascii_case(owner) => {
                    return Ok(TokenReach::Installation)
                }
                RepositorySelector::Repository(repository)
                    if repository.owner().eq_ignore_ascii_case(owner) =>
                {
                    named.push(repository.clone());
                }
                _ => {}
            }
        }
        if named.is_empty() {
            return Err(ProviderError::denied(
                "the requested owner has no repository in this provider's repositories",
            ));
        }
        Ok(TokenReach::Repositories(named))
    }

    /// The token `grant` names.
    async fn token(&self, grant: TokenGrant) -> Result<AccessToken, ProviderError> {
        match grant {
            TokenGrant::Found { scope, reach } => self.app.scoped_token(&scope, &reach).await,
            TokenGrant::Configured {
                installation,
                owner,
                reach,
            } => {
                if let Some(owner) = owner {
                    if !owner.eq_ignore_ascii_case(&self.account(installation).await?) {
                        return Err(ProviderError::denied(
                            "the requested resource's owner is not the configured installation's account",
                        ));
                    }
                }
                self.app.reaching_token(installation, &reach).await
            }
        }
        .map_err(|error| failure(&error, Call::Token))
    }

    /// The configured installation's account, asked of GitHub once.
    async fn account(&self, installation: u64) -> Result<String, ProviderError> {
        let mut account = self.account.lock().await;
        if let Some(login) = account.as_ref() {
            return Ok(login.clone());
        }
        let found = self
            .app
            .app_get(&format!("app/installations/{installation}"))
            .await
            .map_err(|error| failure(&error, Call::Installation))?;
        let login = account_login(&found).ok_or_else(|| {
            ProviderError::invalid(
                "GitHub's answer to the configured installation's check names no account",
            )
        })?;
        *account = Some(login.clone());
        Ok(login)
    }

    /// `answer` as `open` takes it: the value; `None`, after a warning, when
    /// GitHub cannot answer now (a request then fails `unavailable` until it
    /// does); or the failure.
    fn checked(
        &self,
        answer: Result<Value, GitHubError>,
        call: Call,
    ) -> Result<Option<Value>, ProviderError> {
        match answer {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                let failure = failure(&error, call);
                if failure.reason != ProviderErrorReason::Unavailable {
                    return Err(failure);
                }
                log::warn!(
                    "{GITHUB_APP_KIND} {}: {}; opened without it, and each request fails as unavailable until GitHub answers",
                    self.resource,
                    failure.message
                );
                Ok(None)
            }
        }
    }
}

/// The login of the account an installation `GET /app/installations/{id}`
/// answered belongs to.
fn account_login(installation: &Value) -> Option<String> {
    installation["account"]["login"]
        .as_str()
        .filter(|login| !login.is_empty())
        .map(str::to_owned)
}

/// A GitHub failure as the provider's: the reason its status and kind give,
/// and a message naming the call and the HTTP status, never GitHub's own
/// text. Only a failure a retry may fix is `unavailable`.
pub(crate) fn failure(error: &GitHubError, call: Call) -> ProviderError {
    let what = call.what();
    let status = error.status;
    let success = status.is_some_and(|status| (200..300).contains(&status));
    let unreadable = success && error.transient && error.message.starts_with(UNREADABLE);
    match status {
        // A success too large to read or not JSON.
        Some(status) if success && (unreadable || !error.transient) => {
            ProviderError::invalid(format!("GitHub's answer to {what} could not be used ({status})"))
        }
        Some(status) if success => ProviderError::unavailable(format!(
            "GitHub's answer to {what} was cut off ({status}); a retry may pass"
        )),
        None if error.transient => ProviderError::unavailable(format!(
            "GitHub could not be reached, or did not answer {what} in time; a retry may pass"
        )),
        Some(status) if error.transient || status >= 500 || status == 429 => {
            ProviderError::unavailable(format!(
                "GitHub answered {what} with {status}: it failed, or limits requests now; a retry may pass"
            ))
        }
        // An answer without what it promises: no token, no installation ID.
        None => ProviderError::invalid(format!("GitHub's answer to {what} could not be used")),
        Some(404) => ProviderError::not_found(match call {
            Call::App => "GitHub does not know the App (404); check appId and apiUrl",
            Call::Installation => {
                "GitHub has no installation of this App with the configured installationId (404)"
            }
            Call::Token => "GitHub has no installation of the App for the requested resource (404)",
        }),
        Some(401) => ProviderError::denied(format!(
            "GitHub refused the App's JWT for {what} (401); check appId and privateKey"
        )),
        Some(status @ (400 | 422)) => {
            ProviderError::invalid(format!("GitHub refused {what} as invalid ({status})"))
        }
        Some(status) => ProviderError::denied(format!("GitHub refused {what} ({status})")),
    }
}

#[async_trait]
impl IdentityProvider for GitHubAppIdentityProvider {
    /// Checks once that GitHub accepts the App's JWT (`GET /app`) and, with
    /// `installationId`, that the App has that installation
    /// (`GET /app/installations/{id}`). A refusal fails the provider with
    /// its reason: `denied` for a refused JWT (a wrong appId or key),
    /// `notFound` for a missing installation. GitHub being unreachable does
    /// not: requests report it as `unavailable`.
    async fn open(&self) -> anyhow::Result<()> {
        if self
            .checked(self.app.app_get("app").await, Call::App)?
            .is_none()
        {
            return Ok(());
        }
        if let Some(installation) = self.config.installation_id {
            let checked = self.checked(
                self.app
                    .app_get(&format!("app/installations/{installation}"))
                    .await,
                Call::Installation,
            )?;
            if let Some(login) = checked.as_ref().and_then(account_login) {
                *self.account.lock().await = Some(login);
            }
        }
        Ok(())
    }

    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> Result<Credentials, ProviderError> {
        let token = match self.grant(request)? {
            Grant::AppJwt => self
                .app
                .jwt()
                .map_err(|_| ProviderError::invalid("the App's JWT could not be signed"))?,
            Grant::Token(grant) => tokio::time::timeout(REQUEST_BUDGET, self.token(grant))
                .await
                .map_err(|_| {
                    ProviderError::unavailable(format!(
                        "GitHub did not issue the installation token within {} seconds; a retry may pass",
                        REQUEST_BUDGET.as_secs()
                    ))
                })??,
        };
        Ok(Credentials::Token {
            username: TOKEN_USERNAME.into(),
            token: token.secret().to_owned(),
            expires_at_ms: token.expires_at_ms(),
        })
    }

    /// Drops every cache: the installations found, the tokens issued and the
    /// configured installation's account.
    async fn close(&self) -> anyhow::Result<()> {
        self.app.forget();
        self.account.lock().await.take();
        Ok(())
    }
}
