// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider factories: declaration rules, the static-only index category and
//! the exported providers extension.

use super::super::*;
use crate::{
    config::Field,
    config::Schema,
    config::ValueType,
    metadata::{ProviderFactoryMetadata, ResourceRole},
    providers::identity::{
        CredentialRequest, Credentials, IdentityProvider, IdentityProviderFactory,
    },
    providers::secret_store::{SecretStore, SecretStoreFactory, SecretValue},
    providers::{ProviderCreateRequest, ProviderError, ProviderFactory},
};
use async_trait::async_trait;
use drasi_contracts::ImplementationIdentity;

fn configuration() -> Schema {
    Schema::new([Field::new(
        "prefix",
        ValueType::String,
        false,
        "Prefix of every resolved value.",
    )])
}

fn metadata(kind: &str, role: ResourceRole) -> ProviderFactoryMetadata {
    let mut metadata = ProviderFactoryMetadata::new(
        ImplementationIdentity::try_new(kind, "1").unwrap(),
        role,
        1,
        &configuration(),
    );
    metadata.max_concurrency = Some(2);
    metadata
}

struct Store {
    prefix: String,
}

#[async_trait]
impl SecretStore for Store {
    async fn get_secret(&self, name: &str) -> Result<SecretValue, ProviderError> {
        match name {
            "panic" => panic!("provider panic"),
            "missing" => Err(ProviderError::not_found(format!("{name} is not stored"))),
            "later" => Err(ProviderError::unavailable("backend is offline")),
            "io-workers" => SecretValue::new(
                tokio::runtime::Handle::current()
                    .metrics()
                    .num_workers()
                    .to_string(),
            ),
            _ => SecretValue::new(format!("{}{name}", self.prefix)),
        }
    }
}

struct StoreFactory(ProviderFactoryMetadata);
impl SecretStoreFactory for StoreFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        self.0.clone()
    }
    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        crate::contracts::ConfigurationRefusal::ensure(
            request.configuration["prefix"] != "forbidden-",
            "prefix",
            "prefix must not be forbidden-",
        )
    }
    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(Store {
            prefix: request.configuration["prefix"]
                .as_str()
                .unwrap_or("value-")
                .into(),
        }))
    }
}

struct Echo;
#[async_trait]
impl IdentityProvider for Echo {
    async fn get_credentials(
        &self,
        request: &CredentialRequest,
    ) -> Result<Credentials, ProviderError> {
        Ok(Credentials::Token {
            username: "user".into(),
            token: format!("token-for-{}", request.get("scope").unwrap_or("none")),
            expires_at_ms: None,
        })
    }
}

struct EchoFactory(ProviderFactoryMetadata);
impl IdentityProviderFactory for EchoFactory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        self.0.clone()
    }
    fn create(&self, _: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn IdentityProvider>> {
        Ok(Arc::new(Echo))
    }
}

fn store(kind: &str) -> ProviderFactory {
    ProviderFactory::SecretStore(Arc::new(StoreFactory(metadata(
        kind,
        ResourceRole::SecretStore,
    ))))
}

fn identity(kind: &str) -> ProviderFactory {
    ProviderFactory::IdentityProvider(Arc::new(EchoFactory(metadata(
        kind,
        ResourceRole::IdentityProvider,
    ))))
}

fn definition(providers: Vec<ProviderFactory>) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers("provider-tests", "1", providers)
}

#[test]
fn provider_declarations_are_validated_when_defined() -> anyhow::Result<()> {
    let defined = definition(vec![
        store("test.secret-store/store"),
        identity("test.identity-provider/identity"),
    ])?;
    assert!(!defined.is_empty());
    assert!(defined.provider_metadata().iter().all(|metadata| metadata
        .implementation
        .plugin
        .as_ref()
        == Some(&defined.metadata().plugin)));
    assert!(definition(Vec::new()).is_err());
    assert!(definition(vec![
        store("test.secret-store/store"),
        store("test.secret-store/store")
    ])
    .is_err());
    let invalid = |change: fn(&mut ProviderFactoryMetadata)| {
        let mut metadata = metadata("test.secret-store/store", ResourceRole::SecretStore);
        change(&mut metadata);
        definition(vec![ProviderFactory::SecretStore(Arc::new(StoreFactory(
            metadata,
        )))])
        .is_err()
    };
    assert!(invalid(|metadata| metadata.protocol_version = 9));
    assert!(invalid(|metadata| metadata.configuration_version = 0));
    assert!(invalid(|metadata| metadata.max_concurrency = Some(0)));
    assert!(invalid(|metadata| metadata.max_concurrency = Some(65)));
    assert!(invalid(|metadata| metadata.max_concurrency = None));
    // An identity provider's kind provides exactly `identity`.
    let mut wrong = metadata(
        "test.identity-provider/identity",
        ResourceRole::IdentityProvider,
    );
    wrong.kind_capabilities = crate::contracts::KindCapabilities::secret_store();
    assert!(definition(vec![ProviderFactory::IdentityProvider(Arc::new(
        EchoFactory(wrong)
    ))])
    .is_err());
    // A secret store's kind provides exactly `secrets`.
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::new()
    }));
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::identity_provider()
    }));
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::secret_store()
            .with_provides(crate::contracts::Claim::component(
                crate::contracts::Capability::Identity,
            ))
    }));
    assert!(invalid(|metadata| metadata.fingerprint_version = 0));
    // A provider has no ports or slots, and claims only at itself.
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::new().with_provides(
            crate::contracts::Claim::any_output(crate::contracts::Capability::Replay),
        )
    }));
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::new().with_may_require(
            crate::contracts::Claim::slot(crate::contracts::Capability::Persistence, "store"),
        )
    }));
    assert!(invalid(|metadata| {
        metadata.kind_capabilities = crate::contracts::KindCapabilities::new()
            .with_provides(crate::contracts::Claim::component(
                crate::contracts::Capability::Secrets,
            ))
            .with_may_provide(crate::contracts::Claim::component(
                crate::contracts::Capability::Secrets,
            ))
    }));
    assert!(invalid(
        |metadata| metadata.role = ResourceRole::IdentityProvider
    ));
    assert!(invalid(|metadata| {
        metadata.details.fields.clear();
    }));
    assert!(invalid(|metadata| {
        metadata.implementation.plugin = Some(PluginIdentity {
            id: "other".into(),
            version: "1".into(),
        })
    }));
    assert!(invalid(|metadata| {
        let field = metadata.configuration.fields.remove("prefix").unwrap();
        metadata
            .configuration
            .fields
            .insert("snake_case".into(), field);
        let details = metadata.details.fields.remove("prefix").unwrap();
        metadata.details.fields.insert("snake_case".into(), details);
    }));
    ExportedPlugin::new(definition(vec![store("test.secret-store/store")])?)?;
    Ok(())
}

/// A provider's fingerprints follow its schema's change marks, like a
/// component's: `state` (unmarked) moves both, `runtime` only the runtime
/// fingerprint, `live` neither, and a secret's value never moves either.
#[test]
fn provider_fingerprints_follow_the_change_marks() {
    use crate::contracts::{ChangeClass, FingerprintChange};
    use serde_json::json;
    let schema = Schema::new([
        Field::new("path", ValueType::String, false, "Where the data is."),
        Field::new("cacheBytes", ValueType::Integer, false, "Cache size.")
            .change(ChangeClass::Runtime),
        Field::new("note", ValueType::String, false, "Free text.").change(ChangeClass::Live),
        Field::new("password", ValueType::String, false, "A secret.").secret(),
    ]);
    let metadata = ProviderFactoryMetadata::new(
        ImplementationIdentity::try_new("test.state-store/store", "1").unwrap(),
        ResourceRole::StateStore,
        1,
        &schema,
    )
    .with_fingerprint_version(2);
    let base = json!({"path": "a", "cacheBytes": 1, "note": "x", "password": "p", "token": "t"});
    let unresolved = ["/token".to_owned()];
    let fingerprints =
        |configuration: &serde_json::Value| metadata.fingerprints(configuration, &unresolved);
    let before = fingerprints(&base);
    assert_eq!(before.version, 2);
    assert_eq!(fingerprints(&base), before);
    for (field, value, expected) in [
        ("path", json!("b"), FingerprintChange::State),
        ("cacheBytes", json!(2), FingerprintChange::Runtime),
        ("note", json!("y"), FingerprintChange::None),
        ("password", json!("q"), FingerprintChange::None),
        ("token", json!("u"), FingerprintChange::None),
    ] {
        let mut changed = base.clone();
        changed[field] = value;
        assert_eq!(
            fingerprints(&changed).change_from(&before),
            expected,
            "{field}"
        );
    }
    assert_eq!(
        metadata
            .clone()
            .with_fingerprint_version(3)
            .fingerprints(&base, &unresolved)
            .change_from(&before),
        FingerprintChange::State
    );
}

#[cfg(feature = "state-stores")]
#[test]
fn state_stores_are_static_only() -> anyhow::Result<()> {
    struct Indexes(ProviderFactoryMetadata);
    #[async_trait]
    impl crate::StateStoreFactory for Indexes {
        fn metadata(&self) -> ProviderFactoryMetadata {
            self.0.clone()
        }
        fn durability(
            &self,
            _: &serde_json::Value,
        ) -> anyhow::Result<drasi_core_types::interface::StorageDurability> {
            Ok(drasi_core_types::interface::StorageDurability::UNKNOWN)
        }
        async fn create(
            &self,
            _: &crate::StateStoreRequest,
        ) -> anyhow::Result<Arc<dyn drasi_core::graph::StateStore>> {
            Ok(Arc::new(drasi_core::graph::InMemoryStateStore))
        }
    }
    let mut declaration = metadata("test.state-store/indexes", ResourceRole::StateStore);
    // A state store is called in process and declares no request concurrency.
    assert!(
        definition(vec![ProviderFactory::StateStore(Arc::new(Indexes(
            declaration.clone()
        )))])
        .is_err()
    );
    declaration.max_concurrency = None;
    let indexes = || ProviderFactory::StateStore(Arc::new(Indexes(declaration.clone())));
    let error = ExportedPlugin::new(definition(vec![
        indexes(),
        store("test.secret-store/store"),
    ])?)
    .err()
    .expect("state stores cannot be exported");
    assert!(error.to_string().contains("static-only"));
    let mut mixed = definition(vec![indexes(), store("test.secret-store/store")])?;
    let split = mixed.split_state_stores();
    assert_eq!(split.len(), 1);
    assert_eq!(split[0].0.role, ResourceRole::StateStore);
    assert_eq!(mixed.provider_metadata().len(), 1);
    ExportedPlugin::new(mixed)?;
    let mut only = definition(vec![indexes()])?;
    only.split_state_stores();
    assert!(only.is_empty());
    Ok(())
}

fn credential_table() -> abi::identity::HostCredentials {
    unsafe extern "C" fn noop(_: *mut c_void) {}
    unsafe extern "C" fn request(
        _: *mut c_void,
        _: BorrowedBytes,
        _: *mut abi::OperationHandle,
    ) -> Status {
        transport::status_result(Err(Failure::closed()))
    }
    abi::identity::HostCredentials {
        header: Header::new::<abi::identity::HostCredentials>(),
        context: std::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
        retain: Some(noop),
        release: Some(noop),
        request: Some(request),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn on_demand_credentials_must_be_declared_and_report_host_failures() -> anyhow::Result<()> {
    let table = credential_table();
    let service = unsafe { crate::providers::identity::CredentialService::from_borrowed(&table)? };
    let bindings = ServiceBindings::none().with_credentials(service.clone());
    assert!(bindings
        .check(&crate::HostServices::default(), false)
        .is_err());
    bindings.check(
        &crate::HostServices {
            credentials: true,
            ..Default::default()
        },
        false,
    )?;
    let error = service
        .request(CredentialRequest::new().with("scope", "s"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, crate::CredentialErrorKind::Closed);
    let mut incomplete = credential_table();
    incomplete.request = None;
    assert!(
        unsafe { crate::providers::identity::CredentialService::from_borrowed(&incomplete) }
            .is_err()
    );
    Ok(())
}

#[test]
fn certificates_round_trip_through_the_start_context() -> anyhow::Result<()> {
    let credentials = Credentials::Certificate {
        cert_pem: "certificate".into(),
        key_pem: "key".into(),
        username: Some("user".into()),
    };
    let request =
        wire::LifecycleRequest::new("operation", ID, 1).with_credentials(credentials.clone());
    let decoded: wire::LifecycleRequest = wire::decode(&wire::encode(&request)?)?;
    assert_eq!(decoded.credentials, Some(credentials));
    assert!(!format!("{decoded:?}").contains("certificate\""));
    Ok(())
}

const ID: &str = "3a1c51a4-5d9d-4f1b-93a0-7a1e22f5d4c1";

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exported_providers_pass_conformance() -> anyhow::Result<()> {
    crate::testing::secret_store_conformance(
        definition(vec![store("test.secret-store/store")])?,
        "test.secret-store/store",
        serde_json::json!({"prefix": "value-"}),
        &[("db", Some("value-db")), ("missing", None)],
    )
    .await?;
    let credentials = crate::testing::identity_conformance(
        definition(vec![identity("test.identity-provider/identity")])?,
        "test.identity-provider/identity",
        serde_json::json!({}),
        CredentialRequest::new().with("scope", "read"),
    )
    .await?;
    assert_eq!(credentials.try_into_auth_pair()?.1, "token-for-read");
    Ok(())
}

#[cfg(feature = "test-support")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_failures_keep_their_reason_and_panics_damage_the_provider() -> anyhow::Result<()>
{
    use crate::providers::ProviderErrorReason;
    let provider = crate::testing::ProviderUnderTest::create(
        definition(vec![store("test.secret-store/store")])?,
        "test.secret-store/store",
        serde_json::json!({}),
    )?;
    assert!(crate::testing::ProviderUnderTest::create(
        definition(vec![store("test.secret-store/store")])?,
        "test.secret-store/store",
        serde_json::json!({"unknown": true}),
    )
    .is_err());
    // A refusal crosses the ABI structured, naming its setting.
    let refused = crate::testing::ProviderUnderTest::create(
        definition(vec![store("test.secret-store/store")])?,
        "test.secret-store/store",
        serde_json::json!({"prefix": "forbidden-"}),
    )
    .err()
    .expect("the factory refuses the prefix");
    assert_eq!(
        crate::contracts::ConfigurationRefusal::of(&refused)
            .and_then(|refusal| refusal.field.as_deref()),
        Some("prefix"),
        "{refused:#}"
    );
    let early = provider.secret("db").await.unwrap_err();
    assert_eq!(early.code, abi::status::PROTOCOL, "requests wait for OPEN");
    provider.open().await?;
    let later = provider.secret("later").await.unwrap_err();
    assert!(later.retryable);
    assert_eq!(
        ProviderError::from_failure(&later).map(|error| error.reason),
        Some(ProviderErrorReason::Unavailable)
    );
    let panicked = provider.secret("panic").await.unwrap_err();
    assert_eq!(panicked.code, abi::status::PANICKED);
    let after = provider.secret("db").await.unwrap_err();
    assert_eq!(after.code, abi::status::PANICKED);
    provider.close().await?;
    Ok(())
}

/// Two plugins in one SDK copy, as when they are linked statically, each run
/// their operations on their own runtime with their requested worker count.
#[cfg(feature = "test-support")]
#[tokio::test(flavor = "current_thread")]
async fn each_plugin_runs_its_operations_on_its_own_io_runtime() -> anyhow::Result<()> {
    let provider = |plugin: &str, workers: usize| -> anyhow::Result<_> {
        let definition = || {
            PluginDefinition::new_with_providers(
                plugin,
                "1",
                vec![store("test.secret-store/store")],
            )?
            .with_io_workers(std::num::NonZeroUsize::new(workers).unwrap())
        };
        assert_eq!(
            ExportedPlugin::new(definition()?)?.io_workers().get(),
            workers
        );
        crate::testing::ProviderUnderTest::create(
            definition()?,
            "test.secret-store/store",
            serde_json::json!({}),
        )
    };
    let three = provider("provider-io-three", 3)?;
    let two = provider("provider-io-two", 2)?;
    three.open().await?;
    two.open().await?;
    assert_eq!(three.secret("io-workers").await?.expose(), "3");
    assert_eq!(two.secret("io-workers").await?.expose(), "2");
    three.close().await?;
    two.close().await?;
    Ok(())
}

#[test]
fn io_worker_requests_are_bounded() -> anyhow::Result<()> {
    let definition = || definition(vec![store("test.secret-store/store")]);
    let workers = |count| std::num::NonZeroUsize::new(count).unwrap();
    assert!(definition()?
        .with_io_workers(workers(crate::io_runtime::MAX_IO_WORKERS + 1))
        .is_err());
    definition()?.with_io_workers(workers(crate::io_runtime::MAX_IO_WORKERS))?;
    Ok(())
}
