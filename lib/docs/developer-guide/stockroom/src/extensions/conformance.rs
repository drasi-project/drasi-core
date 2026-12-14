// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin SDK's conformance kit run against Stockroom's reorder notifier,
//! secret store and identity provider.

use super::notifier::ReorderNotifierFactory;
use drasi_plugin_sdk::contracts::{
    ComponentId, FingerprintChange, GraphChangeCodec, InputBinding, InputEnvelope, OutputEndpoint,
    PortId, StreamId,
};
use drasi_plugin_sdk::testing::{
    identity_conformance, secret_store_conformance, ReactionConformance, ReactionProbe,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use serde_json::{json, Value};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc};

const NOTIFIER: &str = "5f0c3a52-8f4e-4d55-9a36-0c1b6f6f9e01";
const QUERY: &str = "0969ddd4-9a26-8507-bfc5-8ab5e11e24be";

// ANCHOR: conformance-probe
/// Builds the notifier's input and watches, or breaks, its order file.
struct SupplierFile {
    path: PathBuf,
}

#[async_trait::async_trait]
impl ReactionProbe for SupplierFile {
    /// One low-stock result row, as the query publishes it.
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from("bolts")));
        properties.insert("quantity", ElementValue::Integer(3));
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(QUERY, "bolts"),
                labels: Arc::from([Arc::from("Result")]),
                effective_from: sequence,
            },
            properties,
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope: GraphChangeCodec::encode_changes(
                &[SourceChange::Insert { element }],
                stream()?,
                sequence,
                None,
            )?,
        })
    }

    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> anyhow::Result<()> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        anyhow::ensure!(text.lines().count() >= count, "the file holds {text:?}");
        Ok(())
    }

    /// A read-only file is the unavailable supplier of Chapter 21.
    async fn set_available(&self, available: bool) -> anyhow::Result<bool> {
        if !self.path.exists() {
            std::fs::write(&self.path, "")?;
        }
        let mode = if available { 0o644 } else { 0o444 };
        std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(mode))?;
        Ok(true)
    }
}
// ANCHOR_END: conformance-probe

fn stream() -> anyhow::Result<StreamId> {
    Ok(StreamId::try_new(format!("{QUERY}/out"))?)
}

fn suite() -> anyhow::Result<ReactionConformance<'static>> {
    let input = InputBinding {
        input_port: PortId::input(),
        output: OutputEndpoint::new(ComponentId::try_new(QUERY)?, PortId::output()),
        stream: stream()?,
    };
    ReactionConformance::new(&ReorderNotifierFactory, NOTIFIER, vec![input])
}

fn supplier(directory: &tempfile::TempDir) -> (SupplierFile, Value) {
    let path = directory.path().join("reorders.txt");
    let configuration = json!({"path": path});
    (SupplierFile { path }, configuration)
}

// ANCHOR: conformance-suite
#[tokio::test(flavor = "current_thread")]
async fn notifier_lifecycle_current_thread() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    suite()?.lifecycle(configuration, &probe).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notifier_lifecycle_multi_thread() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    suite()?.lifecycle(configuration, &probe).await
}

#[tokio::test(flavor = "current_thread")]
async fn notifier_retries_and_disposes() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    let suite = suite()?;
    suite
        .retry_after_failure(configuration.clone(), &probe)
        .await?;
    suite.dispose_matrix(configuration.clone()).await?;
    suite.configuration_round_trip(&[
        configuration.clone(),
        json!({"path": "orders.txt", "onPermanentFailure": "skip"}),
    ])?;
    // Both settings only rebuild the notifier: it keeps no state.
    suite.change_matrix(
        &configuration,
        &[
            (
                json!({"path": "other.txt"}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"path": "", "x": 1}), None),
        ],
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_file_passes_secret_store_conformance() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("secrets.env");
    std::fs::write(&path, "inventory-password=stockroom-secret\n")?;
    secret_store_conformance(
        super::plugin()?,
        super::secrets::SECRETS_FILE,
        json!({"path": path}),
        &[("inventory-password", Some("stockroom-secret")), ("absent", None)],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warehouse_identity_passes_identity_conformance() -> anyhow::Result<()> {
    let request = drasi_plugin_sdk::CredentialRequest::new().with("hostname", "warehouse.internal");
    let credentials = identity_conformance(
        super::plugin()?,
        super::identity::WAREHOUSE_IDENTITY,
        json!({"token": "stockroom-token"}),
        request,
    )
    .await?;
    let (username, _token) = credentials.try_into_auth_pair()?;
    anyhow::ensure!(username == "stockroom", "unexpected user {username}");
    Ok(())
}
// ANCHOR_END: conformance-suite
