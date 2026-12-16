// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin SDK's conformance kit run against Stockroom's plugin: the
//! feed, the reorder notifier, the reorder-priority models, the warehouse
//! snapshot, the reorder summary, the secret store and the identity provider.

use super::feed::WarehouseFeedFactory;
use super::notifier::ReorderNotifierFactory;
use super::priority::ReorderPriorityFactory;
use super::snapshot::WarehouseSnapshotFactory;
use super::stored_priority::StoredPriorityFactory;
use super::summary::ReorderSummaryFactory;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentId, ConfigurationRefusal, FingerprintChange, GraphChangeCodec,
    IdentityGrade, InputBinding, InputEnvelope, OutputEndpoint, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::{DisposeReason, StateIntent, StopMode};
use drasi_plugin_sdk::testing::{
    assert_bootstrap_changes, assert_stateful_continuous_model_claims,
    assert_stateful_continuous_model_marks, claim_sets, contexts, create_request, create_source,
    identity_conformance, secret_store_conformance, KindDeclarations, ReactionConformance,
    ReactionProbe, SourceConformance,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{BootstrapFactory, Component, ControlSender, Factory, ServiceBindings};
use serde_json::{json, Value};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc, time::Duration};

const FEED: &str = "2d8f6b1e-5c3a-4e7f-9b20-6a1c4d8e3f57";
const NOTIFIER: &str = "5f0c3a52-8f4e-4d55-9a36-0c1b6f6f9e01";
const QUERY: &str = "0969ddd4-9a26-8507-bfc5-8ab5e11e24be";
const SUMMARY: &str = "8b3e0d7a-1f6c-4a29-b5e4-3c9d2f7a6e18";

// ANCHOR: feed-conformance
/// The source scenarios that need no probe. The lifecycle scenarios offer an
/// event from outside and expect a paused or stopped source to refuse it; the
/// Host pulls the feed, which has no interface to refuse an event at.
#[tokio::test(flavor = "current_thread")]
async fn feed_disposes_round_trips_and_classifies_changes() -> anyhow::Result<()> {
    let suite = SourceConformance::new(&WarehouseFeedFactory, FEED)?;
    let feed = json!({"stream": "inventory", "path": "inventory.json"});
    suite.dispose_matrix(feed.clone()).await?;
    // The matrix leaves out the reset of a kind that cannot rebuild its state:
    // a replacement that erases.
    let mut source = create_source(&WarehouseFeedFactory, suite.id(), feed.clone())?;
    source.initialize(&contexts::initialize()).await?;
    let reset = contexts::dispose(DisposeReason::Replacement, StateIntent::Erase, 1)?;
    source.dispose(&reset).await?;
    suite.configuration_round_trip(&[
        feed.clone(),
        json!({"stream": "inventory", "path": "east.json", "warehouse": "east", "pollIntervalMs": 50}),
    ])?;
    let with = |setting: Value| {
        let mut configuration = feed.clone();
        if let (Some(target), Value::Object(setting)) = (configuration.as_object_mut(), setting) {
            target.extend(setting);
        }
        configuration
    };
    suite.change_matrix(
        &feed,
        &[
            // The file and the warehouse decide what the feed publishes.
            (
                with(json!({"path": "east.json"})),
                Some(FingerprintChange::State),
            ),
            (
                with(json!({"warehouse": "east"})),
                Some(FingerprintChange::State),
            ),
            // The interval changes only how the feed runs.
            (
                with(json!({"pollIntervalMs": 50})),
                Some(FingerprintChange::Runtime),
            ),
            // The graph fills `stream`, which enters neither fingerprint.
            (
                with(json!({"stream": "other"})),
                Some(FingerprintChange::None),
            ),
            // An empty path is refused.
            (with(json!({"path": ""})), None),
        ],
    )
}
// ANCHOR_END: feed-conformance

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
// ANCHOR_END: conformance-suite

// ANCHOR: model-declarations
/// The volatile model's claims, a refusal and the class of a change, checked
/// as the SDK checks every declaration.
#[test]
fn reorder_priority_declares_a_volatile_output() {
    let declarations = KindDeclarations::new(&ReorderPriorityFactory);
    let model = json!({"stream": "reorders", "urgentPercent": 50});
    let volatile = Claim::output(
        Capability::OutputIdentity(IdentityGrade::Volatile),
        PortId::output(),
    );
    assert_eq!(
        claim_sets(&declarations.declare(model.clone(), &[])),
        ([volatile].into(), Default::default())
    );
    // Every reorder the model holds was prioritized with the threshold.
    let threshold = json!({"stream": "reorders", "urgentPercent": 20});
    assert_eq!(
        declarations.change(model, threshold, &[]),
        FingerprintChange::State
    );
    let refusal = declarations.refusal(json!({"stream": "reorders", "urgent": 20}), &[]);
    assert!(
        refusal.message.contains("unknown field `urgent`"),
        "{refusal}"
    );
}

/// The stateful runtime's model declares the claims of the storage profile
/// its configuration selects, and its shared settings carry the runtime's
/// change marks.
#[test]
fn stored_priority_declares_its_storage_profile() {
    let declarations = KindDeclarations::new(&StoredPriorityFactory);
    let model = json!({"stream": "reorders", "urgentPercent": 50});
    assert_stateful_continuous_model_claims(&declarations, &model);
    assert_stateful_continuous_model_marks(&declarations, &model, false);
    let refusal = declarations.refusal(json!({"stream": "reorders", "urgentPercent": 0}), &[]);
    assert_eq!(refusal.field.as_deref(), Some("urgentPercent"));
}
// ANCHOR_END: model-declarations

// ANCHOR: snapshot-changes
/// Both settings decide the starting state a subscriber gets, and an empty
/// path is refused when the provider is described.
#[test]
fn snapshot_provider_marks_its_settings() {
    assert_bootstrap_changes(
        &WarehouseSnapshotFactory,
        &json!({"path": "inventory.json"}),
        &[
            ("/path", json!("east.json"), FingerprintChange::State),
            ("/warehouse", json!("east"), FingerprintChange::State),
        ],
    );
    let error = WarehouseSnapshotFactory
        .describe(&json!({"path": ""}))
        .expect_err("an empty path is refused");
    let refusal = ConfigurationRefusal::of(&error).expect("a refusal");
    assert_eq!(refusal.field.as_deref(), Some("path"));
}
// ANCHOR_END: snapshot-changes

// ANCHOR: summary-lifecycle
/// The kit has no suite for services, so this test drives the summary's
/// hooks itself, with the kit's contexts.
#[tokio::test(flavor = "current_thread")]
async fn summary_runs_until_stopped_and_refuses_a_second_start() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("reorders.txt");
    let id = ComponentId::try_new(SUMMARY)?;
    let configuration = json!({"path": path, "intervalMs": 100});
    let request = create_request(&ReorderSummaryFactory, &id, configuration);
    let created = ReorderSummaryFactory.create(
        &request,
        ControlSender::default(),
        ServiceBindings::none(),
    )?;
    let Component::Service(mut summary) = created.component else {
        anyhow::bail!("the factory did not create a service");
    };
    summary.initialize(&contexts::initialize()).await?;
    summary.start(&mut contexts::start()).await?;
    anyhow::ensure!(
        summary.start(&mut contexts::start()).await.is_err(),
        "a second start must be refused"
    );
    // `run` returns only when it fails: the graph drops it at a pause or stop.
    let run = tokio::time::timeout(Duration::from_millis(300), summary.run()).await;
    anyhow::ensure!(run.is_err(), "run ended: {run:?}");
    summary.stop(&contexts::stop(StopMode::Drain)).await?;
    let erase = contexts::dispose(DisposeReason::Removal, StateIntent::Erase, 1)?;
    summary.dispose(&erase).await?;
    Ok(())
}
// ANCHOR_END: summary-lifecycle

// ANCHOR: secret-store-conformance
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
// ANCHOR_END: secret-store-conformance

// ANCHOR: identity-conformance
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
// ANCHOR_END: identity-conformance
