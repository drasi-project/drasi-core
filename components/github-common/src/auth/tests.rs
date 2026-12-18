// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    rest::GitHubClient,
    testing::{app_key, FakeGitHub, APP_ID},
};

async fn app(fake: &FakeGitHub) -> Arc<GitHubApp> {
    let key = app_key();
    fake.with_app(&key);
    Arc::new(
        GitHubApp::new(
            &APP_ID.to_string(),
            &key,
            GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        )
        .unwrap(),
    )
}

fn repository(name: &str) -> TokenScope {
    TokenScope::Repository(RepositoryName::parse(name).unwrap())
}

#[tokio::test]
async fn an_app_finds_each_installation_and_reuses_its_token() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.add_repository("acme/gadgets");
    fake.add_repository("other/tools");
    let acme = fake.install("acme", None);
    let other = fake.install("other", Some(&["other/tools"]));
    let app = app(&fake).await;
    assert_eq!(
        app.installation(&repository("acme/widgets")).await.unwrap(),
        acme
    );
    assert_eq!(
        app.installation(&repository("other/tools")).await.unwrap(),
        other
    );
    assert_eq!(
        app.installation(&TokenScope::Owner("acme".into()))
            .await
            .unwrap(),
        acme
    );

    let client = GitHubClient::new(
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        app.clone(),
    )
    .unwrap();
    for name in ["acme/widgets", "acme/gadgets", "acme/widgets"] {
        let read = client
            .get(&repository(name), &format!("repos/{name}"))
            .await
            .unwrap();
        assert_eq!(read["full_name"], name);
    }
    // One token per installation, reused while valid.
    assert_eq!(fake.count("POST", "access_tokens"), 1);
    client
        .get(&repository("other/tools"), "repos/other/tools")
        .await
        .unwrap();
    assert_eq!(fake.count("POST", "access_tokens"), 2);

    // A token of one installation can't read another's repositories.
    let acme_token = app.token(&repository("acme/widgets")).await.unwrap();
    let crossed = crate::rest::send(
        &crate::rest::http_client(client.options()).unwrap(),
        client.options(),
        Method::GET,
        client.url("repos/other/tools").unwrap(),
        acme_token.secret(),
        None,
    )
    .await
    .unwrap_err();
    assert!(crossed.is_unauthorized());
}

#[tokio::test]
async fn tokens_near_expiry_are_replaced_and_refused_ones_are_retried_once() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.install("acme", None);
    let app = app(&fake).await;
    let client = GitHubClient::new(
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        app.clone(),
    )
    .unwrap();
    // A token that expires within the refresh margin is replaced at once.
    fake.set_token_lifetime(60);
    client
        .get(&repository("acme/widgets"), "repos/acme/widgets")
        .await
        .unwrap();
    client
        .get(&repository("acme/widgets"), "repos/acme/widgets")
        .await
        .unwrap();
    assert_eq!(fake.count("POST", "access_tokens"), 2);

    fake.set_token_lifetime(3600);
    client
        .get(&repository("acme/widgets"), "repos/acme/widgets")
        .await
        .unwrap();
    let issued = fake.count("POST", "access_tokens");
    // GitHub revokes the token: the 401 takes a new one, once.
    fake.revoke_tokens();
    client
        .get(&repository("acme/widgets"), "repos/acme/widgets")
        .await
        .unwrap();
    assert_eq!(fake.count("POST", "access_tokens"), issued + 1);
}

#[tokio::test]
async fn a_refused_token_can_retry_while_another_request_is_renewing_it() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.install("acme", None);
    let app = app(&fake).await;
    let scope = repository("acme/widgets");
    let old = app.token(&scope).await.unwrap();
    assert!(app.invalidate(&scope, &old));
    let release = fake.hold("POST", "access_tokens");
    let renewal = tokio::spawn({
        let (app, scope) = (app.clone(), scope.clone());
        async move { app.token(&scope).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while fake.count("POST", "access_tokens") < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // The renewal owns the token slot until its held response is released.
    assert!(app.invalidate(&scope, &old));
    release.notify_one();
    let replacement = renewal.await.unwrap().unwrap();
    assert_ne!(replacement, old);
    assert_eq!(app.token(&scope).await.unwrap(), replacement);
    assert_eq!(fake.count("POST", "access_tokens"), 2);
    // A late refusal of the old token must not discard its replacement.
    assert!(app.invalidate(&scope, &old));
    assert_eq!(app.token(&scope).await.unwrap(), replacement);
    assert_eq!(fake.count("POST", "access_tokens"), 2);
}

#[tokio::test]
async fn app_jwt_requests_cannot_leave_the_configured_origin_or_base_path() {
    let fake = FakeGitHub::start().await;
    let other = FakeGitHub::start().await;
    let app = app(&fake).await;
    app.app_get("app").await.unwrap();
    for path in [
        format!("{}app", other.api_url()),
        format!("//{}app", other.api_url().trim_start_matches("http://")),
    ] {
        let error = app.app_get(&path).await.unwrap_err();
        assert_eq!(error.status, None, "{path}: {error}");
        assert!(!error.transient);
    }
    assert!(other.requests().is_empty());
    let base = GitHubApp::new(
        &APP_ID.to_string(),
        &app_key(),
        GitHubClientOptions::for_api(&format!("{}api/v3/", fake.api_url())).unwrap(),
    )
    .unwrap();
    let before = fake.requests().len();
    for path in ["../../../app", &format!("{}app", fake.api_url())] {
        assert_eq!(base.app_get(path).await.unwrap_err().status, None);
    }
    assert_eq!(fake.requests().len(), before);
}

#[tokio::test]
async fn the_app_jwt_is_signed_and_a_fixed_token_cannot_act_as_the_app() {
    let fake = FakeGitHub::start().await;
    let app = app(&fake).await;
    let jwt = app.token(&TokenScope::App).await.unwrap();
    assert_eq!(jwt.secret().split('.').count(), 3);
    assert!(jwt.valid_for(Duration::from_secs(60)));
    assert!(!jwt.valid_for(Duration::from_secs(600)));
    // The fake checks the signature, issuer and lifetime.
    let client = GitHubClient::new(
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        app.clone(),
    )
    .unwrap();
    client
        .get(&TokenScope::App, "app/hook/deliveries")
        .await
        .unwrap();
    let wrong = GitHubApp::new(
        "999",
        &app_key(),
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
    )
    .unwrap();
    let refused = GitHubClient::new(
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        Arc::new(wrong),
    )
    .unwrap()
    .get(&TokenScope::App, "app/hook/deliveries")
    .await
    .unwrap_err();
    assert!(refused.is_unauthorized());

    let fixed = StaticToken::new("pat");
    assert!(fixed.token(&TokenScope::App).await.is_err());
    assert_eq!(
        fixed.token(&repository("a/b")).await.unwrap().secret(),
        "pat"
    );
}

#[test]
fn keys_must_be_rsa_pem_and_tokens_never_print() {
    let options = GitHubClientOptions::default();
    assert!(GitHubApp::new("1", "not a key", options.clone()).is_err());
    assert!(GitHubApp::new("", &app_key(), options.clone()).is_err());
    let app = GitHubApp::new("Iv1.client-id", &app_key(), options).unwrap();
    assert_eq!(app.issuer, Value::from("Iv1.client-id"));
    GitHubApp::check_private_key(&app_key()).unwrap();
    for refused in [
        "not a key".to_owned(),
        "-----BEGIN PRIVATE KEY-----\nbm90IGEga2V5\n-----END PRIVATE KEY-----\n".to_owned(),
    ] {
        let error = GitHubApp::check_private_key(&refused).unwrap_err();
        assert!(!format!("{error:#}").contains("bm90"), "{error:#}");
    }
    let token = AccessToken::new("ghs_secret", None);
    assert!(!format!("{token:?}").contains("ghs_secret"));
    assert!(token.valid_for(Duration::from_secs(86_400)));
}

/// A GET of `path` with `token`, as a component would read with it.
async fn read(fake: &FakeGitHub, token: &AccessToken, path: &str) -> Result<Value, GitHubError> {
    let options = GitHubClientOptions::for_api(&fake.api_url()).unwrap();
    crate::rest::send(
        &crate::rest::http_client(&options).unwrap(),
        &options,
        Method::GET,
        options.api_url.join(path).unwrap(),
        token.secret(),
        None,
    )
    .await
    .map(|response| response.body)
}

fn name(full_name: &str) -> RepositoryName {
    RepositoryName::parse(full_name).unwrap()
}

#[tokio::test]
async fn restricted_tokens_reach_only_their_repositories_and_are_kept_by_reach() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.add_repository("acme/gadgets");
    fake.add_repository("other/tools");
    let acme = fake.install("acme", None);
    fake.install("other", None);
    let app = app(&fake).await;

    let widgets = app
        .reaching_token(acme, &TokenReach::repository(&name("acme/widgets")))
        .await
        .unwrap();
    assert_eq!(
        fake.token_repositories(widgets.secret()),
        Some(vec!["acme/widgets".to_owned()])
    );
    read(&fake, &widgets, "repos/acme/widgets").await.unwrap();
    // GitHub answers a repository the token doesn't reach as missing.
    let hidden = read(&fake, &widgets, "repos/acme/gadgets")
        .await
        .unwrap_err();
    assert_eq!(hidden.status, Some(404));

    let both = TokenReach::Repositories(vec![name("acme/gadgets"), name("ACME/Widgets")]);
    let pair = app.reaching_token(acme, &both).await.unwrap();
    read(&fake, &pair, "repos/acme/widgets").await.unwrap();
    read(&fake, &pair, "repos/acme/gadgets").await.unwrap();
    let whole = app.installation_token(acme).await.unwrap();
    assert_eq!(fake.token_repositories(whole.secret()), None);
    assert_eq!(fake.count("POST", "access_tokens"), 3);

    // Each reach keeps its own token, whatever order or case names it.
    let again = TokenReach::Repositories(vec![name("acme/widgets"), name("acme/gadgets")]);
    assert_eq!(app.reaching_token(acme, &again).await.unwrap(), pair);
    assert_eq!(
        app.reaching_token(acme, &TokenReach::repository(&name("acme/widgets")))
            .await
            .unwrap(),
        widgets
    );
    assert_eq!(app.installation_token(acme).await.unwrap(), whole);
    assert_eq!(fake.count("POST", "access_tokens"), 3);

    // A repository outside the installation is refused, and an empty
    // reach never reaches GitHub.
    let outside = app
        .reaching_token(acme, &TokenReach::repository(&name("acme/unknown")))
        .await
        .unwrap_err();
    assert_eq!(outside.status, Some(422));
    let empty = app
        .reaching_token(acme, &TokenReach::Repositories(Vec::new()))
        .await
        .unwrap_err();
    assert_eq!(empty.status, None);
    assert!(!empty.transient);
    assert_eq!(fake.count("POST", "access_tokens"), 4);
}

#[tokio::test]
async fn a_reinstalled_app_is_found_again_once() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let first = fake.install("acme", None);
    // Tokens near expiry are renewed at every request, so each one asks
    // GitHub for a token.
    fake.set_token_lifetime(60);
    let app = app(&fake).await;
    let scope = repository("acme/widgets");
    let reach = TokenReach::repository(&name("acme/widgets"));
    let token = app.scoped_token(&scope, &reach).await.unwrap();
    assert!(token
        .secret()
        .starts_with(&format!("ghs_installation_{first}_")));
    let lookups = || fake.count("GET", "acme/widgets/installation");
    assert_eq!((lookups(), fake.count("POST", "access_tokens")), (1, 1));

    // Reinstalled: the cached installation is gone (404), so it is found
    // again, once.
    fake.uninstall(first);
    let second = fake.install("acme", None);
    let token = app.scoped_token(&scope, &reach).await.unwrap();
    assert!(token
        .secret()
        .starts_with(&format!("ghs_installation_{second}_")));
    assert_eq!((lookups(), fake.count("POST", "access_tokens")), (2, 3));

    // Uninstalled: one more lookup finds nothing, and the failure names no
    // owner.
    fake.uninstall(second);
    let missing = app.scoped_token(&scope, &reach).await.unwrap_err();
    assert_eq!(missing.status, Some(404));
    assert!(!missing.message.contains("acme"), "{}", missing.message);
    assert_eq!((lookups(), fake.count("POST", "access_tokens")), (3, 4));
    // An installation that was never cached is not looked up twice.
    let again = app.scoped_token(&scope, &reach).await.unwrap_err();
    assert_eq!(again.status, Some(404));
    assert_eq!((lookups(), fake.count("POST", "access_tokens")), (4, 4));
}

#[tokio::test]
async fn tokens_without_an_expiry_are_not_kept_and_forget_drops_everything() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let acme = fake.install("acme", None);
    let app = app(&fake).await;
    for _ in 0..2 {
        fake.answer_next("POST", "access_tokens", 201, r#"{"token": "ghs_forever"}"#);
        let token = app.installation_token(acme).await.unwrap();
        assert_eq!(token.secret(), "ghs_forever");
        assert_eq!(token.expires_at(), None);
    }
    assert_eq!(fake.count("POST", "access_tokens"), 2);

    let scope = repository("acme/widgets");
    let kept = app.token(&scope).await.unwrap();
    assert_eq!(app.token(&scope).await.unwrap(), kept);
    assert_eq!(
        (
            fake.count("GET", "/installation"),
            fake.count("POST", "access_tokens")
        ),
        (1, 3)
    );
    app.forget();
    assert_ne!(app.token(&scope).await.unwrap(), kept);
    assert_eq!(
        (
            fake.count("GET", "/installation"),
            fake.count("POST", "access_tokens")
        ),
        (2, 4)
    );
}

#[tokio::test]
async fn the_app_reads_its_installations_with_its_jwt() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("Acme/widgets");
    let acme = fake.install("acme", Some(&["acme/widgets"]));
    let app = app(&fake).await;
    let installation = app
        .app_get(&format!("app/installations/{acme}"))
        .await
        .unwrap();
    assert_eq!(installation["id"], acme);
    assert_eq!(installation["account"]["login"], "Acme");
    assert_eq!(installation["app_id"], APP_ID);
    assert_eq!(installation["repository_selection"], "selected");
    let unknown = app.app_get("app/installations/1").await.unwrap_err();
    assert_eq!(unknown.status, Some(404));
    assert_eq!(app.app_get("app").await.unwrap()["id"], APP_ID);
}

/// An identity provider that counts its requests and answers each with a
/// token expiring at `expires_at_ms`, or fails with `failure`.
struct Counting {
    asked: std::sync::atomic::AtomicUsize,
    expires_at_ms: Option<u64>,
    failure: Option<drasi_plugin_sdk::ProviderError>,
}

#[async_trait]
impl drasi_plugin_sdk::IdentityProvider for Counting {
    async fn get_credentials(
        &self,
        _: &drasi_plugin_sdk::CredentialRequest,
    ) -> Result<drasi_plugin_sdk::Credentials, drasi_plugin_sdk::ProviderError> {
        let asked = self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(drasi_plugin_sdk::Credentials::Token {
                username: "x-access-token".into(),
                token: format!("token-{asked}"),
                expires_at_ms: self.expires_at_ms,
            }),
        }
    }
}

fn host_credentials(provider: Arc<Counting>) -> HostCredentials {
    let service = drasi_plugin_sdk::testing::identity_credential_service(provider).unwrap();
    HostCredentials::new(
        service,
        &url::Url::parse("https://api.github.com/").unwrap(),
    )
}

#[tokio::test]
async fn host_credentials_keep_tokens_by_expiry_and_failures_by_class() {
    let in_an_hour = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 3_600_000;
    let scope = repository("acme/widgets");
    for (expires_at_ms, asked) in [(Some(in_an_hour), 1), (None, 3)] {
        let provider = Arc::new(Counting {
            asked: Default::default(),
            expires_at_ms,
            failure: None,
        });
        let credentials = host_credentials(provider.clone());
        for _ in 0..3 {
            credentials.token(&scope).await.unwrap();
        }
        assert_eq!(
            provider.asked.load(std::sync::atomic::Ordering::SeqCst),
            asked,
            "expiry {expires_at_ms:?}"
        );
    }
    for (failure, transient) in [
        (drasi_plugin_sdk::ProviderError::unavailable("later"), true),
        (drasi_plugin_sdk::ProviderError::denied("never"), false),
    ] {
        let credentials = host_credentials(Arc::new(Counting {
            asked: Default::default(),
            expires_at_ms: None,
            failure: Some(failure),
        }));
        let error = credentials.token(&scope).await.unwrap_err();
        assert_eq!(error.transient, transient, "{error}");
    }
}
