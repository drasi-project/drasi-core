// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::config::GitHubAppIdentityProviderConfig;
use crate::provider::GitHubAppIdentityProvider;
use async_trait::async_trait;
use drasi_github_common::{
    reader::Reader,
    rest::MAX_RESPONSE_BYTES,
    testing::{app_key, FakeGitHub, Fault, FaultKind, Phase, User, APP_ID},
    AccessToken, GitHubClient, GitHubClientOptions, GitHubError, RepositoryName, TokenProvider,
    TokenScope,
};
use drasi_plugin_sdk::contracts::{Capability, Claim, ConfigurationRefusal, KindCapabilities};
use drasi_plugin_sdk::testing::{identity_conformance, ProviderUnderTest};
use drasi_plugin_sdk::{
    CredentialRequest, Credentials, ProviderError, ProviderErrorReason, ProviderScope,
};
use serde_json::{json, Value};
use ProviderErrorReason::{Denied, Invalid, NotFound, Unavailable};

/// The text GitHub's answers carry in these tests.
const GITHUB_TEXT: &str = "github-said-this-exactly";

/// Text no provider message may carry: GitHub's, the fake's own answers,
/// the REST client's, a key's or a token's.
fn assert_clean(message: &str) {
    for text in [
        GITHUB_TEXT,
        "Bad credentials",
        "Not Found",
        "injected failure",
        "There is at least one repository",
        "unreadable response",
        "BEGIN",
        "ghs_",
    ] {
        assert!(!message.contains(text), "{message}");
    }
}

/// `acme` and `other` have the App installed on all their repositories;
/// `nobody` has not installed it.
async fn fake() -> FakeGitHub {
    let fake = FakeGitHub::start().await;
    for repository in ["acme/widgets", "acme/gadgets", "other/tools", "nobody/repo"] {
        fake.add_repository(repository);
    }
    fake.install("acme", None);
    fake.install("other", None);
    fake.with_app(&app_key());
    fake
}

fn config(fake: &FakeGitHub, extra: Value) -> Value {
    let mut config = json!({
        "appId": APP_ID.to_string(),
        "privateKey": app_key(),
        "apiUrl": fake.api_url(),
    });
    for (key, value) in extra.as_object().unwrap() {
        config[key] = value.clone();
    }
    config
}

fn host(fake: &FakeGitHub) -> String {
    url::Url::parse(&fake.api_url())
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned()
}

/// A provider of `config(fake, extra)` through the exported ABI, opened.
async fn opened(fake: &FakeGitHub, extra: Value) -> ProviderUnderTest {
    let provider =
        ProviderUnderTest::create(plugin().unwrap(), GITHUB_APP_KIND, config(fake, extra)).unwrap();
    provider.open().await.unwrap();
    provider
}

/// A provider of `config(fake, extra)` called directly, not through the ABI,
/// so a test can shorten its calls or ask again after `close`.
fn direct(fake: &FakeGitHub, extra: Value, timeout: Duration) -> GitHubAppIdentityProvider {
    let config = GitHubAppIdentityProviderConfig::from_value(&config(fake, extra)).unwrap();
    GitHubAppIdentityProvider::new(config, timeout).unwrap()
}

fn resource(resource: &str) -> CredentialRequest {
    CredentialRequest::new().with("resource", resource)
}

fn token(credentials: Credentials) -> String {
    credentials.try_into_auth_pair().unwrap().1
}

fn name(full_name: &str) -> RepositoryName {
    RepositoryName::parse(full_name).unwrap()
}

/// `status` with GitHub's text as its message.
fn answered(status: u16) -> FaultKind {
    FaultKind::Status {
        status,
        message: Some(GITHUB_TEXT.into()),
        headers: Vec::new(),
    }
}

/// The provider's failure of `request`: it crosses the ABI with its reason,
/// only `unavailable` is retryable, and its message is clean.
async fn refused(provider: &ProviderUnderTest, request: &CredentialRequest) -> ProviderError {
    let failure = provider
        .credentials(request)
        .await
        .expect_err("the request is refused");
    let error = ProviderError::from_failure(&failure).expect("a provider reason");
    assert_eq!(failure.retryable, error.reason == Unavailable, "{error}");
    assert_clean(&error.message);
    error
}

/// The provider's failure to open, checked as [`refused`] checks one.
async fn refused_open(provider: &ProviderUnderTest) -> ProviderError {
    let failure = provider.open().await.expect_err("the open is refused");
    let error = ProviderError::from_failure(&failure).expect("a provider reason");
    assert_eq!(failure.retryable, error.reason == Unavailable, "{error}");
    assert_clean(&error.message);
    error
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_pass_identity_conformance() -> anyhow::Result<()> {
    let fake = fake().await;
    // The Host's activation properties, and one the provider doesn't use.
    let request = resource("acme/widgets")
        .with("hostname", host(&fake))
        .with("port", "443")
        .with("tenant", "ignored");
    let Credentials::Token {
        username,
        token,
        expires_at_ms,
    } = identity_conformance(
        plugin()?,
        GITHUB_APP_KIND,
        config(&fake, json!({})),
        request,
    )
    .await?
    else {
        panic!("an installation token");
    };
    assert_eq!(username, TOKEN_USERNAME);
    assert!(token.starts_with("ghs_installation_"));
    assert!(expires_at_ms.is_some());

    let Credentials::Token {
        token,
        expires_at_ms,
        ..
    } = identity_conformance(
        plugin()?,
        GITHUB_APP_KIND,
        config(&fake, json!({"appJwt": true})),
        CredentialRequest::new().with("scope", "app"),
    )
    .await?
    else {
        panic!("the App's JWT");
    };
    assert_eq!(token.split('.').count(), 3);
    assert!(expires_at_ms.is_some());
    Ok(())
}

/// Tokens from a provider under test for a [`Reader`]: each scope is asked
/// for as a component's `HostCredentials` asks (`resource`, or `scope: app`),
/// unless the reader is pinned to one `resource`.
struct Asking {
    provider: std::sync::Mutex<ProviderUnderTest>,
    hostname: String,
    pinned: Option<&'static str>,
}

#[async_trait]
impl TokenProvider for Asking {
    async fn token(&self, scope: &TokenScope) -> Result<AccessToken, GitHubError> {
        let request = CredentialRequest::new().with("hostname", &self.hostname);
        let request = match (self.pinned, scope) {
            (Some(pinned), _) => request.with("resource", pinned),
            (None, TokenScope::Repository(repository)) => {
                request.with("resource", repository.full_name())
            }
            (None, TokenScope::Owner(owner)) => request.with("resource", owner.clone()),
            (None, TokenScope::App) => request.with("scope", "app"),
        };
        // The provider under test is `Send` but not `Sync`: it answers on
        // this thread, so the future holds no reference to it.
        let credentials = tokio::task::block_in_place(|| {
            let provider = self.provider.lock().unwrap();
            tokio::runtime::Handle::current().block_on(provider.credentials(&request))
        })
        .map_err(|failure| GitHubError::refused(failure.message))?;
        Ok(AccessToken::new(token(credentials), None))
    }
}

async fn reader(fake: &FakeGitHub, extra: Value, pinned: Option<&'static str>) -> Reader {
    let tokens = Asking {
        provider: std::sync::Mutex::new(opened(fake, extra).await),
        hostname: host(fake),
        pinned,
    };
    Reader::new(
        GitHubClient::new(
            GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
            Arc::new(tokens),
        )
        .unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_token_reads_its_repository_and_an_owner_token_the_owners(
) -> anyhow::Result<()> {
    let fake = fake().await;
    let author = User::new(7, "octocat");
    let issue = fake.open_issue("acme/gadgets", "The bug", &author);
    let pull = fake.open_pull_request("acme/widgets", "The fix", &author, "fix", &"1".repeat(40));
    let number = pull["number"].as_u64().unwrap();
    fake.link_issue(
        "acme/widgets",
        number,
        "acme/gadgets",
        issue["number"].as_u64().unwrap(),
    );
    let served = json!({"repositories": ["acme/widgets", "acme/gadgets"]});

    // A repository's token reaches that repository only; GitHub hides the
    // others.
    let widgets = reader(&fake, served.clone(), Some("acme/widgets")).await;
    let repository = widgets.repository(&name("acme/widgets")).await?.unwrap();
    assert!(widgets.repository(&name("acme/gadgets")).await?.is_none());
    // An owner's token reaches each of the owner's configured repositories.
    let acme = reader(&fake, served.clone(), Some("acme")).await;
    for full_name in ["acme/widgets", "acme/gadgets"] {
        assert!(acme.repository(&name(full_name)).await?.is_some());
    }

    // The reader follows a link with the owner's token, so the pull
    // request's closing reference to the other repository's issue is
    // found; with the repository's own token it is left out.
    let linked = reader(&fake, served, None).await;
    let closing = linked.closing_issues(&repository, number).await?.unwrap();
    assert_eq!(closing.issues, vec![issue["id"].as_u64().unwrap()]);
    let closing = widgets.closing_issues(&repository, number).await?.unwrap();
    assert!(closing.issues.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_token_is_kept_for_what_it_reaches() -> anyhow::Result<()> {
    let fake = fake().await;
    let provider = opened(
        &fake,
        json!({"repositories": ["acme/widgets", "acme/gadgets", "other/*"]}),
    )
    .await;
    let widgets = token(provider.credentials(&resource("acme/widgets")).await?);
    assert_eq!(
        fake.token_repositories(&widgets),
        Some(vec!["acme/widgets".to_owned()])
    );
    let acme = token(provider.credentials(&resource("acme")).await?);
    assert_eq!(
        fake.token_repositories(&acme),
        Some(vec!["acme/gadgets".to_owned(), "acme/widgets".to_owned()])
    );
    // `other/*` serves every repository of `other`: its owner's token is the
    // whole installation's.
    let other = token(provider.credentials(&resource("other")).await?);
    assert_eq!(fake.token_repositories(&other), None);
    assert_eq!(fake.count("POST", "access_tokens"), 3);
    // Asked again, in any case, each request gets its own kept token.
    assert_eq!(
        token(provider.credentials(&resource("ACME/Widgets")).await?),
        widgets
    );
    assert_eq!(token(provider.credentials(&resource("Acme")).await?), acme);
    assert_eq!(fake.count("POST", "access_tokens"), 3);
    assert_ne!(
        token(provider.credentials(&resource("acme/gadgets")).await?),
        acme
    );
    assert_eq!(fake.count("POST", "access_tokens"), 4);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destinations_it_does_not_serve_are_refused_without_asking_github() -> anyhow::Result<()> {
    let fake = fake().await;
    let provider = opened(&fake, json!({"repositories": ["acme/widgets", "other/*"]})).await;
    let asked = fake.requests().len();
    for (request, reason) in [
        (resource("acme/gadgets"), Denied),
        (resource("nobody"), Denied),
        (
            resource("acme/widgets").with("hostname", "evil.example.com"),
            Denied,
        ),
        (CredentialRequest::new().with("scope", "app"), Denied),
        (CredentialRequest::new().with("scope", "admin"), Denied),
        (resource("acme/widgets").with("scope", "admin"), Denied),
        (CredentialRequest::new(), Invalid),
        (resource("bad name!/x"), Invalid),
        (resource("acme/*"), Invalid),
    ] {
        let error = refused(&provider, &request).await;
        assert_eq!(error.reason, reason, "{request:?}: {error}");
        for value in ["gadgets", "nobody", "evil", "admin", "bad name"] {
            assert!(!error.message.contains(value), "{error}");
        }
    }
    assert_eq!(
        fake.requests().len(),
        asked,
        "a refused request asks GitHub nothing"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_installation_requires_an_explicit_resource() -> anyhow::Result<()> {
    let fake = fake().await;
    let acme = fake.installation_of("acme/widgets").unwrap();
    for repositories in [json!(["acme/widgets"]), json!(["acme/*"])] {
        let provider = opened(
            &fake,
            json!({"installationId": acme, "repositories": repositories}),
        )
        .await;
        let asked = fake.requests().len();
        for request in [
            CredentialRequest::new(),
            CredentialRequest::new()
                .with("hostname", host(&fake))
                .with("port", "443"),
        ] {
            assert_eq!(refused(&provider, &request).await.reason, Invalid);
        }
        assert_eq!(fake.requests().len(), asked);

        let widgets = token(provider.credentials(&resource("acme/widgets")).await?);
        assert_eq!(
            fake.token_repositories(&widgets),
            Some(vec!["acme/widgets".to_owned()])
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_configured_installation_serves_only_its_account() -> anyhow::Result<()> {
    let fake = fake().await;
    let acme = fake.installation_of("acme/widgets").unwrap();
    let provider = opened(&fake, json!({"installationId": acme})).await;
    let whole = token(provider.credentials(&CredentialRequest::new()).await?);
    assert!(whole.starts_with(&format!("ghs_installation_{acme}_")));
    assert_eq!(fake.token_repositories(&whole), None);
    let widgets = token(provider.credentials(&resource("acme/widgets")).await?);
    assert_eq!(
        fake.token_repositories(&widgets),
        Some(vec!["acme/widgets".to_owned()])
    );
    // Another account's repository or owner is denied, not given a token of
    // the configured installation.
    for request in [resource("other/tools"), resource("other")] {
        assert_eq!(refused(&provider, &request).await.reason, Denied);
    }
    // Nothing is looked up: the account was read once, by `open`.
    assert_eq!(fake.count("GET", "/installation"), 1);
    assert_eq!(fake.count("GET", &format!("app/installations/{acme}")), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_keep_their_reason_and_carry_no_github_text() -> anyhow::Result<()> {
    let fake = fake().await;
    let fault = |method: &str, path: &str, kind: FaultKind| {
        fake.fault(Fault::new(method, path, Phase::Before, kind))
    };
    let html = format!("<html><body>{GITHUB_TEXT}</body></html>");
    let cases: Vec<(&str, Box<dyn Fn()>, ProviderErrorReason, Option<&str>)> = vec![
        (
            "a 5xx",
            Box::new(|| fault("POST", "access_tokens", answered(503))),
            Unavailable,
            Some("503"),
        ),
        (
            "a 429",
            Box::new(|| fault("POST", "access_tokens", answered(429))),
            Unavailable,
            Some("429"),
        ),
        (
            "an exhausted rate limit",
            Box::new(|| {
                fault(
                    "POST",
                    "access_tokens",
                    FaultKind::Status {
                        status: 403,
                        message: Some(GITHUB_TEXT.into()),
                        headers: vec![("x-ratelimit-remaining".into(), "0".into())],
                    },
                )
            }),
            Unavailable,
            Some("403"),
        ),
        (
            "a lost connection",
            Box::new(|| fault("POST", "access_tokens", FaultKind::Disconnect)),
            Unavailable,
            None,
        ),
        (
            "a proxy's page",
            Box::new(|| fake.answer_next("POST", "access_tokens", 502, html.clone())),
            Unavailable,
            Some("502"),
        ),
        (
            "a refusal",
            Box::new(|| fault("POST", "access_tokens", answered(403))),
            Denied,
            Some("403"),
        ),
        (
            "a refused JWT",
            Box::new(|| fault("POST", "access_tokens", answered(401))),
            Denied,
            Some("401"),
        ),
        (
            "no installation",
            Box::new(|| fault("GET", "widgets/installation", answered(404))),
            NotFound,
            Some("404"),
        ),
        (
            "a 422",
            Box::new(|| fault("POST", "access_tokens", answered(422))),
            Invalid,
            Some("422"),
        ),
        (
            "a 400",
            Box::new(|| fault("POST", "access_tokens", answered(400))),
            Invalid,
            Some("400"),
        ),
        (
            "no token",
            Box::new(|| {
                fake.answer_next(
                    "POST",
                    "access_tokens",
                    201,
                    json!({"expires_at": "2030-01-01T00:00:00Z", "message": GITHUB_TEXT})
                        .to_string(),
                )
            }),
            Invalid,
            None,
        ),
        (
            "no installation ID",
            Box::new(|| {
                fake.answer_next(
                    "GET",
                    "widgets/installation",
                    200,
                    json!({"account": {"login": GITHUB_TEXT}}).to_string(),
                )
            }),
            Invalid,
            None,
        ),
        (
            "an unreadable success",
            Box::new(|| fake.answer_next("POST", "access_tokens", 201, html.clone())),
            Invalid,
            Some("201"),
        ),
        (
            "a body over the size limit",
            Box::new(|| {
                fake.answer_next(
                    "POST",
                    "access_tokens",
                    201,
                    vec![b' '; MAX_RESPONSE_BYTES + 1],
                )
            }),
            Invalid,
            Some("201"),
        ),
    ];
    for (case, inject, reason, status) in cases {
        let provider = opened(&fake, json!({})).await;
        inject();
        let error = refused(&provider, &resource("acme/widgets")).await;
        assert_eq!(error.reason, reason, "{case}: {error}");
        if let Some(status) = status {
            assert!(error.message.contains(status), "{case}: {error}");
        }
    }
    // A repository whose owner never installed the App is not found.
    let provider = opened(&fake, json!({})).await;
    let error = refused(&provider, &resource("nobody/repo")).await;
    assert_eq!(error.reason, NotFound, "{error}");
    assert!(!error.message.contains("nobody"), "{error}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_github_fails_unavailable_with_the_providers_message() -> anyhow::Result<()> {
    let fake = fake().await;
    let provider = direct(&fake, json!({}), Duration::from_millis(300));
    fake.fault(Fault::new(
        "POST",
        "access_tokens",
        Phase::Before,
        FaultKind::Delay { delay_ms: 5_000 },
    ));
    let began = std::time::Instant::now();
    let error = provider
        .get_credentials(&resource("acme/widgets"))
        .await
        .unwrap_err();
    assert!(began.elapsed() < Duration::from_secs(3));
    assert_eq!(error.reason, Unavailable, "{error}");
    assert!(error.message.contains("in time"), "{error}");
    assert_clean(&error.message);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_refusals_keep_their_reason_and_name_no_value() -> anyhow::Result<()> {
    let fake = fake().await;
    let create = |extra: Value| {
        ProviderUnderTest::create(plugin().unwrap(), GITHUB_APP_KIND, config(&fake, extra)).unwrap()
    };
    // GitHub refuses the JWT of a wrong appId (or key).
    let error = refused_open(&create(json!({"appId": "98765"}))).await;
    assert_eq!(error.reason, Denied, "{error}");
    assert!(!error.message.contains("98765"), "{error}");
    // The App has no installation with the configured ID.
    let error = refused_open(&create(json!({"installationId": 87654}))).await;
    assert_eq!(error.reason, NotFound, "{error}");
    assert!(!error.message.contains("87654"), "{error}");
    // GitHub refuses the installation's check.
    let acme = fake.installation_of("acme/widgets").unwrap();
    fake.fault(Fault::new(
        "GET",
        &format!("app/installations/{acme}"),
        Phase::Before,
        answered(403),
    ));
    let error = refused_open(&create(json!({"installationId": acme}))).await;
    assert_eq!(error.reason, Denied, "{error}");
    assert!(!error.message.contains(&acme.to_string()), "{error}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_requires_the_app_and_installation_to_be_available() -> anyhow::Result<()> {
    let fake = fake().await;
    let acme = fake.installation_of("acme/widgets").unwrap();
    for path in ["app".to_owned(), format!("app/installations/{acme}")] {
        fake.fault(Fault::new("GET", &path, Phase::Before, answered(503)));
        let provider = ProviderUnderTest::create(
            plugin()?,
            GITHUB_APP_KIND,
            config(&fake, json!({"installationId": acme, "appJwt": true})),
        )?;
        assert_eq!(refused_open(&provider).await.reason, Unavailable);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_refuses_installation_answers_without_an_account() -> anyhow::Result<()> {
    let fake = fake().await;
    let acme = fake.installation_of("acme/widgets").unwrap();
    for answer in [
        json!({}),
        json!({"account": {"login": ""}}),
        json!({"account": {"login": {"message": GITHUB_TEXT}}}),
    ] {
        fake.answer_next(
            "GET",
            &format!("app/installations/{acme}"),
            200,
            answer.to_string(),
        );
        let provider = ProviderUnderTest::create(
            plugin()?,
            GITHUB_APP_KIND,
            config(&fake, json!({"installationId": acme})),
        )?;
        assert_eq!(refused_open(&provider).await.reason, Invalid);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_drops_every_cache() -> anyhow::Result<()> {
    let fake = fake().await;
    let issued = || fake.count("POST", "access_tokens");
    let looked_up = || fake.count("GET", "widgets/installation");
    let provider = direct(&fake, json!({}), CALL_TIMEOUT);
    provider.open().await?;
    let first = token(provider.get_credentials(&resource("acme/widgets")).await?);
    assert_eq!(
        token(provider.get_credentials(&resource("acme/widgets")).await?),
        first
    );
    assert_eq!((looked_up(), issued()), (1, 1));
    provider.close().await?;
    // The Host sends nothing after `close`; asked directly, the provider
    // finds the installation and issues a token again.
    assert_ne!(
        token(provider.get_credentials(&resource("acme/widgets")).await?),
        first
    );
    assert_eq!((looked_up(), issued()), (2, 2));

    // The configured installation's account is read again too.
    let acme = fake.installation_of("acme/widgets").unwrap();
    let checked = || fake.count("GET", &format!("app/installations/{acme}"));
    let provider = direct(&fake, json!({"installationId": acme}), CALL_TIMEOUT);
    provider.open().await?;
    token(provider.get_credentials(&resource("acme/widgets")).await?);
    assert_eq!(checked(), 1);
    provider.close().await?;
    token(provider.get_credentials(&resource("acme/widgets")).await?);
    assert_eq!(checked(), 2);
    Ok(())
}

#[test]
fn unsupported_configurations_are_refused_at_their_setting() -> anyhow::Result<()> {
    let required = json!({"appId": "1", "privateKey": app_key()});
    let scope = ProviderScope {
        instance: "test".into(),
        graph: None,
        resource: "provider".into(),
    };
    let metadata = GitHubAppIdentityProviderFactory.metadata();
    for (setting, value, quoted) in [
        ("appId", json!("  "), None),
        ("appId", json!(4242), Some("4242")),
        ("privateKey", json!("not a key"), Some("not a key")),
        (
            "privateKey",
            json!("-----BEGIN RSA PRIVATE KEY-----\nc2VjcmV0LWtleQ==\n-----END RSA PRIVATE KEY-----\n"),
            Some("c2VjcmV0LWtleQ"),
        ),
        ("apiUrl", json!("ftp://hidden.example/"), Some("hidden.example")),
        ("apiUrl", json!("https://user:pass@hidden.example/"), Some("hidden.example")),
        ("installationId", json!(0), None),
        ("installationId", json!("4242"), Some("4242")),
        ("repositories", json!(["acme/widgets", "not a repo!"]), Some("not a repo")),
        ("repositories", json!("acme/widgets"), Some("acme/widgets")),
        ("appJwt", json!("sometimes"), Some("sometimes")),
        ("privateKeyPath", json!("/keys/app.pem"), Some("/keys/app.pem")),
    ] {
        let mut configuration = required.clone();
        configuration[setting] = value;
        let error = GitHubAppIdentityProviderConfig::from_value(&configuration).unwrap_err();
        assert_eq!(
            ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
            Some(setting),
            "{error:#}"
        );
        if let Some(quoted) = quoted {
            assert!(!format!("{error:#}").contains(quoted), "{error:#}");
        }
        let request = ProviderCreateRequest {
            implementation: metadata.implementation.clone(),
            configuration_version: CONFIGURATION_VERSION,
            configuration,
            scope: scope.clone(),
        };
        let error = GitHubAppIdentityProviderFactory
            .validate(&request)
            .unwrap_err();
        assert_eq!(
            ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
            Some(setting)
        );
    }
    let error = GitHubAppIdentityProviderConfig::from_value(&json!("hidden")).unwrap_err();
    let refusal = ConfigurationRefusal::of(&error).unwrap();
    assert_eq!(refusal.field, None);
    assert!(!refusal.message.contains("hidden"));
    assert!(ProviderUnderTest::create(
        plugin()?,
        GITHUB_APP_KIND,
        json!({"appId": "1", "privateKey": "not a key"})
    )
    .is_err());

    let parsed = GitHubAppIdentityProviderConfig::from_value(&required)?;
    assert!(!format!("{parsed:?}").contains("PRIVATE KEY"));
    Ok(())
}

/// The parser's defaults are the published ones.
#[test]
fn published_defaults_are_the_parsers() -> anyhow::Result<()> {
    let metadata = GitHubAppIdentityProviderFactory.metadata();
    let required = json!({"appId": "1", "privateKey": app_key()});
    let mut defaults = required.clone();
    for (key, details) in &metadata.details.fields {
        if let Some(default) = &details.default {
            defaults[key] = default.clone();
        }
    }
    assert_ne!(defaults, required, "the schema publishes defaults");
    assert_eq!(
        GitHubAppIdentityProviderConfig::from_value(&defaults)?,
        GitHubAppIdentityProviderConfig::from_value(&required)?
    );
    Ok(())
}

#[test]
fn every_setting_rebuilds_the_provider() {
    use drasi_plugin_sdk::contracts::FingerprintChange;
    let metadata = GitHubAppIdentityProviderFactory.metadata();
    let base = json!({
        "appId": "1", "apiUrl": "https://api.github.com/", "installationId": 2,
        "repositories": ["a/b"], "appJwt": false,
    });
    let before = metadata.fingerprints(&base, &[]);
    for (field, value) in [
        ("appId", json!("3")),
        ("apiUrl", json!("https://ghes.example.com/api/v3/")),
        ("installationId", json!(4)),
        ("repositories", json!(["a/*"])),
        ("appJwt", json!(true)),
    ] {
        let mut changed = base.clone();
        changed[field] = value;
        assert_eq!(
            metadata.fingerprints(&changed, &[]).change_from(&before),
            FingerprintChange::Runtime,
            "{field}"
        );
    }
}

/// Every provider obtains credentials, and its kind's lists are valid at
/// the kind's sites.
#[test]
fn every_provider_provides_identity() -> anyhow::Result<()> {
    let definition = plugin()?;
    let metadata = definition
        .provider_metadata()
        .iter()
        .find(|metadata| metadata.implementation.name.as_ref() == GITHUB_APP_KIND)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("the plugin publishes the GitHub App identity provider"))?;
    assert_eq!(metadata.role, ResourceRole::IdentityProvider);
    assert_eq!(
        metadata.kind_capabilities,
        KindCapabilities::new().with_provides(Claim::component(Capability::Identity))
    );
    metadata
        .kind_capabilities
        .validate(&metadata.kind_sites())?;
    drasi_plugin_sdk::config::ensure_camel_case(&metadata.configuration)?;
    Ok(())
}
