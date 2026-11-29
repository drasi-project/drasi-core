// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_lib::{
    computation::v1::{
        ConfigurationResolverResource, QueryIndexProviderResource, ResourceId, ResourceOwnership,
        ResourceRole, ResourceSpecification,
    },
    management::ManagementResourceResolver,
};
use std::path::{Path, PathBuf};

/// A library staged by `make build-test-plugins`.
fn staged(package: &str) -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                workspace.join(path)
            }
        })
        .unwrap_or_else(|| workspace.join("target"));
    std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"))
        .join(format!(
            "{}{}{}",
            std::env::consts::DLL_PREFIX,
            package.replace('-', "_"),
            std::env::consts::DLL_SUFFIX
        ))
}

fn specification(id: &str, role: ResourceRole) -> ResourceSpecification {
    ResourceSpecification {
        id: ResourceId::try_new(id).expect("valid fixture"),
        role,
        ownership: ResourceOwnership::Graph,
        binding: id.into(),
    }
}

#[test]
fn version_one_index_manifests_are_refused_with_a_clear_error() -> Result<()> {
    let manifest = serde_json::json!({
        "version": 1, "instance_id": "retired", "state_dir": "/private/retired",
        "indexes": {"local": {"kind": "rocksdb"}}
    });
    let config: HostConfig = serde_json::from_value(manifest)?;
    let error = config.validate().unwrap_err().to_string();
    assert!(error.contains("providers"), "{error}");
    let mut current = HostConfig::empty("current", "/private/current");
    current.validate()?;
    current.version = 1;
    assert!(current.validate().is_err());
    current.version = crate::config::MANIFEST_VERSION;
    current.providers.insert(
        drasi_host_sdk::management::ENVIRONMENT_RESOLVER.into(),
        drasi_host_sdk::management::ProviderSelector::new("drasi.file/secret-store", 1),
    );
    assert!(current.validate().is_err());
    Ok(())
}

/// A version 2 manifest's providers: a dynamically loaded file secret store,
/// a dynamically loaded identity provider whose username is a stored secret,
/// and statically linked RocksDB indexes under the state directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manifest_providers_resolve_secrets_credentials_and_indexes() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let secrets = directory.path().join("secrets.json");
    std::fs::write(&secrets, r#"{"token":"s3cret","user":"provider-user"}"#)?;
    let manifest = serde_json::json!({
        "version": 2, "instance_id": "providers", "state_dir": directory.path().join("state"),
        "providers": {
            "local": {"kind": "drasi.rocksdb/indexes", "configurationVersion": 1},
            "identity": {"kind": "drasi.test/identity", "configurationVersion": 1,
                "configuration": {
                    "credentials": {"Literal": "token"},
                    "username": {"Reference": {"resource": "secrets", "key": "secret:user", "secret": true}}
                }},
            "secrets": {"kind": "drasi.file/secret-store", "configurationVersion": 1,
                "configuration": {"path": {"Literal": secrets}}}
        }
    });
    let config: HostConfig = serde_json::from_value(manifest)?;
    config.validate()?;
    let mut plugins = PluginRegistry::new();
    for package in ["drasi-secret-store-file", "drasi-identity-test-fixture"] {
        plugins.register_computation_plugin(drasi_host_sdk::computation::load(staged(package))?)?;
    }
    let resources = provider_resources(
        &config,
        &mut plugins,
        drasi_core::middleware::MiddlewareTypeRegistry::new(),
    )
    .await?;

    let store = resources
        .resolve(
            "providers",
            "graph",
            &specification("store", ResourceRole::SecretStore),
            &serde_json::json!({"kind":"secretStore","provider":"secrets"}),
        )
        .await?;
    assert_eq!(
        store
            .get::<ConfigurationResolverResource>()?
            .0
            .resolve("secret:token")
            .await?,
        "s3cret"
    );
    let identity = resources
        .resolve(
            "providers",
            "graph",
            &specification("identity", ResourceRole::Identity),
            &serde_json::json!({"kind":"identity","provider":"identity"}),
        )
        .await?;
    let credentials = identity
        .get::<drasi_host_sdk::computation::IdentityResource>()?
        .request(drasi_plugin_sdk::CredentialRequest::new())
        .await?;
    assert_eq!(
        credentials.try_into_auth_pair()?,
        ("provider-user".into(), "test-token".into())
    );
    let indexes = resources
        .resolve(
            "providers",
            "graph",
            &specification("indexes", ResourceRole::IndexBackend),
            &serde_json::json!({"kind":"indexes","provider":"local"}),
        )
        .await?;
    assert!(!indexes.get::<QueryIndexProviderResource>()?.0.is_volatile());

    // A provider kind no allowlisted or linked plugin publishes fails startup.
    let mut unknown = HostConfig::empty("unknown", directory.path().join("unknown"));
    unknown.providers.insert(
        "missing".into(),
        drasi_host_sdk::management::ProviderSelector::new("drasi.missing/provider", 1),
    );
    assert!(provider_resources(
        &unknown,
        &mut PluginRegistry::new(),
        drasi_core::middleware::MiddlewareTypeRegistry::new(),
    )
    .await
    .is_err());
    Ok(())
}

/// A subscriber added to a durable bridge journal after its cut was sealed
/// holds the drain until it has processed the cut, from wherever its edge
/// starts; one that starts at the cut is drained already. Retiring a
/// subscriber releases it.
#[tokio::test(flavor = "current_thread")]
async fn bridge_drain_includes_subscribers_added_after_the_seal() -> Result<()> {
    use drasi_lib::computation::v1::{
        GraphChangeCodec, QosChannel, QosChannelDefinition, ResourceCleanup, RetentionPolicy,
        StreamId, SubscriptionStart,
    };
    let channel = QosChannel::volatile(QosChannelDefinition {
        stream: StreamId::try_new("bridge/in")?,
        capacity: std::num::NonZeroUsize::new(4).expect("capacity"),
        durable: false,
        retention: RetentionPolicy::Backpressure,
    })?;
    let resource = ResourceId::try_new("bridge-journal")?;
    let resources = BTreeMap::from([(resource.clone(), channel.resource())]);
    let bind = |subscriber: &str, start| {
        channel
            .definition()
            .pipe(resource.clone(), subscriber, start)
    };
    let mut first = bind("first", SubscriptionStart::Earliest)
        .bind(&resources)
        .await?;
    let mut receiver = first.pipe.take_receiver()?;
    for sequence in 1..=2 {
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new(
                        "bridge",
                        &sequence.to_string(),
                    ),
                    labels: std::sync::Arc::from([std::sync::Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: Default::default(),
            },
        };
        channel
            .publish(&GraphChangeCodec::encode_change(
                change,
                StreamId::try_new("bridge/in")?,
                sequence,
                None,
            )?)
            .await?;
    }
    let cut = 2;
    assert!(!journal_drained(&channel, cut).await?);
    for _ in 1..=cut {
        handle(receiver.as_mut()).await?;
    }
    assert!(journal_drained(&channel, cut).await?);

    // Subscribed after the seal: from the cut it owes nothing; from the
    // earliest retained input it holds the drain until it has read the cut.
    channel
        .subscribe("at-cut", SubscriptionStart::Latest)
        .await?;
    assert!(journal_drained(&channel, cut).await?);
    let mut late = bind("late", SubscriptionStart::Earliest)
        .bind(&resources)
        .await?;
    assert!(!journal_drained(&channel, cut).await?);
    let mut late_receiver = late.pipe.take_receiver()?;
    handle(late_receiver.as_mut()).await?;
    assert!(!journal_drained(&channel, cut).await?);
    handle(late_receiver.as_mut()).await?;
    assert!(journal_drained(&channel, cut).await?);

    channel
        .subscribe("stopped", SubscriptionStart::After(1))
        .await?;
    assert!(!journal_drained(&channel, cut).await?);
    channel.retire("stopped").await?;
    assert!(journal_drained(&channel, cut).await?);
    first.control.cancel();
    late.control.cancel();
    channel.shutdown().await?;
    Ok(())
}

async fn handle(receiver: &mut dyn drasi_lib::computation::v1::EnvelopeReceiver) -> Result<()> {
    receiver
        .receive()
        .await?
        .context("journal entry")?
        .into_parts()
        .2
        .context("acknowledgement")?
        .complete(drasi_lib::computation::v1::HandlingOutcome::Handled)
        .await?;
    Ok(())
}
