// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Renewal of an identity-bound activation's credentials through the bound
//! identity's on-demand credentials, with the test identity provider: each
//! reconnection asks again unless the token in use is a token whose known
//! expiry is still far away, and only a retryable renewal failure reconnects.

use super::*;
use crate::credentials::{CredentialRenewal, RENEW_BEFORE};
use drasi_identity_provider_test_fixture::{TestIdentityProviderFactory, CONFIGURATION_VERSION};
use drasi_plugin_sdk::{
    CredentialError, CredentialErrorKind, CredentialRequest, IdentityProvider,
    IdentityProviderFactory, ProviderCreateRequest, ProviderErrorReason, ProviderScope,
};
use std::sync::Mutex as StdMutex;

/// The test identity provider, asked as the Host's credential service asks
/// it: a provider failure arrives as the credential error of its reason.
struct FixtureIdentity(Arc<dyn IdentityProvider>);

#[async_trait]
impl CredentialRenewal for FixtureIdentity {
    async fn renew(&self, request: CredentialRequest) -> Result<Credentials, CredentialError> {
        self.0
            .get_credentials(&request)
            .await
            .map_err(|error| CredentialError {
                kind: match error.reason {
                    ProviderErrorReason::NotFound => CredentialErrorKind::NotFound,
                    ProviderErrorReason::Denied => CredentialErrorKind::Denied,
                    ProviderErrorReason::Invalid => CredentialErrorKind::Invalid,
                    ProviderErrorReason::Unavailable => CredentialErrorKind::Unavailable,
                },
                message: error.message,
            })
    }
}

fn fixture_identity(configuration: serde_json::Value) -> Arc<dyn CredentialRenewal> {
    let factory = TestIdentityProviderFactory;
    let provider = factory
        .create(&ProviderCreateRequest {
            implementation: factory.metadata().implementation,
            configuration_version: CONFIGURATION_VERSION,
            configuration,
            scope: ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "identity".into(),
            },
        })
        .unwrap();
    Arc::new(FixtureIdentity(provider))
}

/// Fixed credentials, counting requests, for the cases the test provider
/// cannot express: a known expiry and a failure that later passes.
struct Scripted {
    replies: StdMutex<VecDeque<Result<Credentials, CredentialError>>>,
    requests: StdMutex<Vec<CredentialRequest>>,
}

impl Scripted {
    fn new(replies: impl IntoIterator<Item = Result<Credentials, CredentialError>>) -> Arc<Self> {
        Arc::new(Self {
            replies: StdMutex::new(replies.into_iter().collect()),
            requests: StdMutex::new(Vec::new()),
        })
    }
    fn requests(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

#[async_trait]
impl CredentialRenewal for Scripted {
    async fn renew(&self, request: CredentialRequest) -> Result<Credentials, CredentialError> {
        self.requests.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("a scripted credential reply")
    }
}

fn token(token: &str, expires_at_ms: Option<u64>) -> Credentials {
    Credentials::Token {
        username: String::new(),
        token: token.into(),
        expires_at_ms,
    }
}

fn unix_ms(from_now: Duration) -> u64 {
    u64::try_from(
        (std::time::SystemTime::now() + from_now)
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// An identity-bound source over the in-memory database whose connectors
/// record the authentication of every connection they make.
struct Bound {
    f: Fixture,
    used: Arc<StdMutex<Vec<Authentication>>>,
}

fn bound(renewal: Arc<dyn CredentialRenewal>) -> Bound {
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    let progress = progress();
    let used = Arc::new(StdMutex::new(Vec::new()));
    let connectors: ConnectorFactory = {
        let (db, used) = (db.clone(), used.clone());
        Arc::new(move |_, authentication: &Authentication| {
            let used = used.clone();
            let authentication = authentication.clone();
            Arc::new(Recording {
                db: db.clone(),
                used,
                authentication,
            }) as Arc<dyn CdcConnector>
        })
    };
    let source = MsSqlSource::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        config(json!({"user": "", "password": null, "host": "sql.test", "port": 1499})),
        SourceProgressView::new(progress.clone()),
        true,
        connectors,
    )
    .unwrap()
    .with_credential_renewal(renewal);
    Bound {
        f: Fixture {
            db,
            progress,
            source,
        },
        used,
    }
}

struct Recording {
    db: MemoryDatabase,
    used: Arc<StdMutex<Vec<Authentication>>>,
    authentication: Authentication,
}

#[async_trait]
impl CdcConnector for Recording {
    async fn connect(&self) -> Result<Box<dyn drasi_mssql_common::capture::CdcSession>> {
        self.used.lock().unwrap().push(self.authentication.clone());
        self.db.connect().await
    }
}

fn access_token(authentication: &Authentication) -> String {
    match authentication {
        Authentication::AccessToken { token } => token.expose().to_owned(),
        Authentication::Sql { .. } => panic!("expected an access token"),
    }
}

/// Starts with `credentials` pushed at activation and commits the origin.
async fn start_with(b: &mut Bound, credentials: Credentials) {
    let mut ctx = StartContext::new(scope(Some(STEP)), Some(credentials));
    step(b.f.source.start(&mut ctx)).await.unwrap();
    let origin = progress_cursor(&next(&mut b.f.source).await);
    commit(&b.f, Some(origin));
}

/// Fails the session's next query, so the worker reconnects, and reads the
/// change written after it.
async fn reconnect(b: &mut Bound, at: u64) {
    b.f.db.with(|s| s.failing_queries = 1);
    b.f.db.change(7, at, 1, 2, i64::try_from(at).unwrap(), 0);
    next(&mut b.f.source).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_reconnection_renews_a_token_of_unknown_expiry_through_the_identity() {
    let mut b = bound(fixture_identity(
        json!({"credentials": "token", "echoProperties": true}),
    ));
    start_with(&mut b, token("activation-token", None)).await;
    reconnect(&mut b, 11).await;
    reconnect(&mut b, 12).await;
    let used: Vec<String> = b.used.lock().unwrap().iter().map(access_token).collect();
    assert_eq!(used.len(), 3, "{used:?}");
    assert_eq!(
        used[0], "activation-token",
        "Start connects with the pushed token"
    );
    for (call, renewed) in used[1..].iter().enumerate() {
        let renewed: serde_json::Value = serde_json::from_str(renewed).unwrap();
        assert_eq!(renewed["call"], call + 1, "{renewed}");
        assert_eq!(
            renewed["properties"],
            json!({"hostname": "sql.test", "port": "1499"}),
            "a renewal asks for the source's endpoint, as at activation"
        );
    }
    // The paired providers and the schema reader use the renewed token.
    let settings = b.f.source.settings().unwrap();
    assert_eq!(
        access_token(&b.f.source.state.authentication(&settings).unwrap()),
        used[2]
    );
    step(b.f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_is_reused_until_its_known_expiry_is_near() {
    let renewal = Scripted::new([]);
    let mut b = bound(renewal.clone());
    let far = unix_ms(RENEW_BEFORE + Duration::from_secs(3600));
    start_with(&mut b, token("lasting", Some(far))).await;
    reconnect(&mut b, 11).await;
    assert_eq!(renewal.requests(), 0, "a lasting token is reused");
    step(b.f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();

    let lasting = unix_ms(Duration::from_secs(3600));
    let renewal = Scripted::new([Ok(token("renewed", Some(lasting)))]);
    let mut b = bound(renewal.clone());
    start_with(&mut b, token("expiring", Some(unix_ms(RENEW_BEFORE / 2)))).await;
    reconnect(&mut b, 11).await;
    reconnect(&mut b, 12).await;
    assert_eq!(renewal.requests(), 1, "renewed once, then reused");
    let used: Vec<String> = b.used.lock().unwrap().iter().map(access_token).collect();
    assert_eq!(used, ["expiring", "renewed", "renewed"]);
    step(b.f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unavailable_identity_is_retried_and_a_refusal_fails_as_authentication() {
    let unavailable = CredentialError {
        kind: CredentialErrorKind::Unavailable,
        message: "issuer unreachable".into(),
    };
    let renewal = Scripted::new([Err(unavailable), Ok(token("renewed", None))]);
    let mut b = bound(renewal.clone());
    start_with(&mut b, token("activation", None)).await;
    reconnect(&mut b, 11).await;
    assert_eq!(renewal.requests(), 2, "the reconnect retried the renewal");
    assert_eq!(
        access_token(b.used.lock().unwrap().last().unwrap()),
        "renewed"
    );
    step(b.f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();

    let mut b = bound(fixture_identity(
        json!({"credentials": "token", "failWith": "denied"}),
    ));
    start_with(&mut b, token("activation", None)).await;
    b.f.db.with(|s| s.failing_queries = 1);
    let error = step(b.f.source.next()).await.unwrap_err();
    assert_eq!(
        drasi_plugin_sdk::contracts::failure_kind(&error),
        Some(FailureKind::Authentication),
        "{error:#}"
    );
    step(b.f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// Without the on-demand service, and for literal credentials, a
/// reconnection reuses what the activation started with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn literal_credentials_are_never_renewed() {
    let renewal = Scripted::new([]);
    let mut f = fixture();
    f.source = MsSqlSource::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        config(json!({})),
        SourceProgressView::new(f.progress.clone()),
        false,
        connectors(&f.db),
    )
    .unwrap()
    .with_credential_renewal(renewal.clone());
    let _origin = start_streaming(&mut f).await;
    f.db.with(|s| s.failing_queries = 1);
    f.db.change(7, 11, 1, 2, 1, 0);
    next(&mut f.source).await;
    assert!(f.db.with(|s| s.connects) >= 2, "the session was replaced");
    assert_eq!(renewal.requests(), 0);
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// End to end through the production coordinator, with the on-demand
/// service bound as a Host binds it and answered by the test identity
/// provider: the coordinated source renews through it at each reconnection,
/// a returning subscriber's catch-up asks it again when it connects, and
/// after Stop a catch-up reuses the last credentials without asking.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_coordinated_source_and_its_catch_ups_renew_through_the_bound_identity() -> Result<()> {
    use drasi_plugin_sdk::contracts::{SourceCatchUp, SourceProgressSnapshot};
    use drasi_plugin_sdk::{
        ControlSender, PluginSourceBootstrapCoordinator, ServiceBindings,
        SourceBootstrapLiveProgress, SourceBootstrapProgress,
    };
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    let used = Arc::new(StdMutex::new(Vec::new()));
    let connectors: ConnectorFactory = {
        let (db, used) = (db.clone(), used.clone());
        Arc::new(move |_, authentication: &Authentication| {
            Arc::new(Recording {
                db: db.clone(),
                used: used.clone(),
                authentication: authentication.clone(),
            }) as Arc<dyn CdcConnector>
        })
    };
    let source_id = ComponentId::try_new(SOURCE_ID)?;
    let view = Arc::new(Progress {
        id: source_id.clone(),
        state: watch::channel(Arc::new(snapshot(true, None))).0,
    });
    let mut request = drasi_plugin_sdk::testing::create_request(
        &crate::MsSqlChangesFactory,
        &source_id,
        json!({
            "stream": "items/out", "database": "app", "host": "sql.test", "port": 1499,
            "pollIntervalMs": 5, "maxRows": 2, "reconnectBudgetMs": 5000
        }),
    );
    request.scope = Some(drasi_plugin_sdk::wire::Scope {
        instance_id: "instance".into(),
        graph_id: "graph".into(),
        generation: 1,
    });
    request.activation_credentials_bound = true;
    let coordinator = crate::coordinator::Coordinator::new(
        &request,
        MsSqlSourceConfig::from_value(&request.configuration)?,
        SourceBootstrapProgress::Single(SourceProgressView::new(view.clone())),
    )?
    .with_connectors(connectors);
    let provider = {
        let factory = TestIdentityProviderFactory;
        factory.create(&ProviderCreateRequest {
            implementation: factory.metadata().implementation,
            configuration_version: CONFIGURATION_VERSION,
            configuration: json!({"credentials": "token", "echoProperties": true}),
            scope: ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "identity".into(),
            },
        })?
    };
    let services = ServiceBindings::none().with_credentials(
        drasi_plugin_sdk::testing::identity_credential_service(provider)?,
    );
    let created = coordinator.create_source(
        &request,
        ControlSender::default(),
        SourceBootstrapLiveProgress::Single(SourceProgressView::new(view.clone())),
        services,
    )?;
    let drasi_plugin_sdk::Component::Source(mut source) = created.component else {
        anyhow::bail!("the coordinator did not create a source");
    };
    let call = |authentication: &Authentication| -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&access_token(authentication)).unwrap()["call"]
            .clone()
    };
    let commit = |cursor: Cursor| {
        view.state
            .send_replace(Arc::new(snapshot(true, Some(cursor))));
    };

    step(source.start(&mut StartContext::new(
        scope(Some(STEP)),
        Some(token("activation-token", None)),
    )))
    .await?;
    let origin = progress_cursor(&step(source.next()).await?.expect("an origin"));
    commit(origin);
    // A reconnection renews through the identity.
    db.with(|s| s.failing_queries = 1);
    db.change(7, 11, 1, 2, 11, 0);
    let first = step(source.next()).await?.expect("a change");
    assert_eq!(
        access_token(&used.lock().unwrap()[0]),
        "activation-token",
        "Start connects with the pushed token"
    );
    assert_eq!(call(&used.lock().unwrap()[1]), 1);

    // A returning subscriber's catch-up connects with credentials renewed
    // on its own request.
    let returning = ComponentId::try_new("c0bd2d4a-6b3c-5a0e-9f0f-3d3a0b1f2c11")?;
    let reader = |id: &ComponentId| {
        SourceProgressView::new(Arc::new(Progress {
            id: id.clone(),
            state: watch::channel(Arc::new(SourceProgressSnapshot {
                ready: true,
                ..Default::default()
            }))
            .0,
        }))
    };
    let saved = drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
        first.envelope.system().sequence(),
        first.envelope.system().source_position().cloned(),
    );
    let catch_up = |reader: SourceProgressView| {
        coordinator.open_catch_up(
            &returning,
            reader,
            None,
            &SourceCatchUp::new(source_id.clone(), &saved),
        )
    };
    let provider = catch_up(reader(&returning))?;
    step(provider.prepare(None)).await?;
    assert_eq!(
        call(used.lock().unwrap().last().unwrap()),
        2,
        "the catch-up asked the identity"
    );
    step(provider.stop()).await?;

    // The source's next reconnection asks again.
    db.with(|s| s.failing_queries = 1);
    db.change(7, 12, 1, 2, 12, 0);
    step(source.next()).await?.expect("a change");
    assert_eq!(call(used.lock().unwrap().last().unwrap()), 3);
    step(source.stop(&stop_ctx(StopMode::Drain, STEP))).await?;

    // The on-demand window closed with the activation: a catch-up now
    // reuses the last credentials.
    let provider = catch_up(reader(&returning))?;
    step(provider.prepare(None)).await?;
    assert_eq!(call(used.lock().unwrap().last().unwrap()), 3);
    step(provider.stop()).await?;
    Ok(())
}
