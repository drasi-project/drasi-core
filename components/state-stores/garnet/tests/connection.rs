// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reaching the server: credentials given as their own settings, and a
//! connection the server drops in the middle of a commit.

use std::sync::Arc;

use drasi_core::{
    graph::{IndexBundle, StateStore},
    interface::IndexError,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    ComponentId,
};
use drasi_plugin_sdk::{
    ProviderCreateRequest, ProviderScope, StateStoreFactory, StateStoreRequest,
};
use drasi_state_store_garnet::provider::{
    GarnetStateStoreFactory, CONFIGURATION_VERSION, GARNET_KIND,
};
use serde_json::{json, Value};
use shared_tests::redis_helpers::setup_redis;

const GRAPH: &str = "connection-graph";

fn owner() -> ComponentId {
    ComponentId::try_new("6f7cf3a4-1c7d-4f0e-9d4b-6a2a5c3b9e10").expect("owner fixture UUID")
}

async fn store(configuration: Value) -> anyhow::Result<Arc<dyn StateStore>> {
    let request = StateStoreRequest {
        request: ProviderCreateRequest {
            implementation: drasi_plugin_sdk::implementation(GARNET_KIND),
            configuration_version: CONFIGURATION_VERSION,
            configuration,
            scope: ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "indexes".into(),
            },
        },
        storage_root: None,
    };
    GarnetStateStoreFactory.validate(&request)?;
    GarnetStateStoreFactory.create(&request).await
}

fn element(id: &str) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([Arc::from("Node")]),
            effective_from: 1,
        },
        properties: ElementPropertyMap::default(),
    }
}

async fn write(bundle: &IndexBundle, id: &str) -> Result<(), IndexError> {
    let indexes = bundle.indexes();
    indexes.session_control.begin().await?;
    indexes
        .element_index
        .set_element(&element(id), &vec![0])
        .await?;
    indexes.session_control.commit().await
}

async fn holds(bundle: &IndexBundle, id: &str) -> Result<bool, IndexError> {
    let indexes = bundle.indexes();
    indexes.session_control.begin().await?;
    let found = indexes
        .element_index
        .get_element(&ElementReference::new("source", id))
        .await;
    indexes.session_control.rollback()?;
    Ok(found?.is_some())
}

async fn close(bundle: IndexBundle) -> anyhow::Result<()> {
    if let Some(cleanup) = bundle.cleanup() {
        cleanup.shutdown().await?;
    }
    Ok(())
}

async fn admin(url: &str) -> anyhow::Result<redis::aio::MultiplexedConnection> {
    Ok(redis::Client::open(url)?
        .get_multiplexed_async_connection()
        .await?)
}

/// `username` and `password` reach the server, and a wrong password is a
/// permanent failure whose message does not repeat it.
#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn credentials_authenticate_and_a_wrong_password_is_permanent() -> anyhow::Result<()> {
    let redis = setup_redis().await;
    let result = async {
        let mut admin = admin(redis.url()).await?;
        redis::cmd("ACL")
            .arg(
                &[
                    "SETUSER",
                    "drasi",
                    "on",
                    ">right-password",
                    "~*",
                    "&*",
                    "+@all",
                ][..],
            )
            .query_async::<()>(&mut admin)
            .await?;
        let accepted = store(json!({
            "connectionString": redis.url(),
            "username": "drasi",
            "password": "right-password",
        }))
        .await?;
        let bundle = accepted.create_indexes(GRAPH, &owner()).await?;
        write(&bundle, "one").await?;
        anyhow::ensure!(
            holds(&bundle, "one").await?,
            "the user's write is read back"
        );
        close(bundle).await?;

        let refused = store(json!({
            "connectionString": redis.url(),
            "username": "drasi",
            "password": "wrong-password",
        }))
        .await?;
        let error = refused
            .create_indexes(GRAPH, &owner())
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("a wrong password is refused"))?;
        anyhow::ensure!(
            matches!(error, IndexError::Other(_)),
            "a wrong password is permanent, not retried: {error}"
        );
        anyhow::ensure!(
            !error.to_string().contains("wrong-password"),
            "the failure does not repeat the password: {error}"
        );
        Ok(())
    }
    .await;
    redis.cleanup().await;
    result
}

/// The server drops the bundle's connection between a commit's staged
/// writes and its `EXEC`. The commit fails as `ConnectionFailed`, which the
/// graph retries by building the owner's bundle again; the new bundle
/// reconnects, keeps what was committed before, and commits again.
#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn a_dropped_connection_is_transient_and_a_new_bundle_recovers() -> anyhow::Result<()> {
    let redis = setup_redis().await;
    let result = async {
        let mut admin = admin(redis.url()).await?;
        let store = store(json!({
            "connectionString": redis.url(),
            "durability": "processRestart",
        }))
        .await?;
        let bundle = store.create_indexes(GRAPH, &owner()).await?;
        write(&bundle, "before").await?;

        let indexes = bundle.indexes();
        indexes.session_control.begin().await?;
        indexes
            .element_index
            .set_element(&element("during"), &vec![0])
            .await?;
        let killed: i64 = redis::cmd("CLIENT")
            .arg(&["KILL", "TYPE", "normal", "SKIPME", "yes"][..])
            .query_async(&mut admin)
            .await?;
        anyhow::ensure!(killed >= 1, "the bundle's connection is dropped");
        let error = indexes
            .session_control
            .commit()
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("a commit over a dropped connection fails"))?;
        anyhow::ensure!(
            matches!(error, IndexError::ConnectionFailed(_)),
            "a dropped connection is transient: {error}"
        );
        close(bundle).await?;

        let bundle = store.create_indexes(GRAPH, &owner()).await?;
        anyhow::ensure!(
            holds(&bundle, "before").await?,
            "what was committed before the drop is kept"
        );
        anyhow::ensure!(
            !holds(&bundle, "during").await?,
            "the failed commit wrote nothing"
        );
        write(&bundle, "during").await?;
        anyhow::ensure!(
            holds(&bundle, "during").await?,
            "the retried commit succeeds"
        );
        close(bundle).await
    }
    .await;
    redis.cleanup().await;
    result
}
