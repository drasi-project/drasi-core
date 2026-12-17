// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin SDK's conformance kits run against Stockroom's plugin, one kit
//! for each role: the feed, the reorder notifier, the reorder-priority
//! models, the warehouse snapshot, the reorder summary, the secret store and
//! the identity provider. The ledger state store runs its kit in
//! `ledger.rs`.

use super::feed::WarehouseFeedFactory;
use super::notifier::ReorderNotifierFactory;
use super::priority::ReorderPriorityFactory;
use super::snapshot::WarehouseSnapshotFactory;
use super::stored_priority::StoredPriorityFactory;
use super::summary::ReorderSummaryServiceFactory;
use drasi_plugin_sdk::contracts::{
    failure_kind, BootstrapLabels, Capability, Claim, ComponentId, FailureKind, FingerprintChange,
    GraphChangeCodec, IdentityGrade, InputBinding, InputEnvelope, OutputEndpoint, PortId, StreamId,
};
use drasi_plugin_sdk::lifecycle::StopMode;
use drasi_plugin_sdk::testing::{
    claim_sets, contexts, create_request, identity_conformance, secret_store_conformance,
    BootstrapConformance, ContinuousModelConformance, KindDeclarations, ModelProbe, Offer,
    OptionalService, ReactionConformance, ReactionProbe, ServiceConformance, SnapshotExpectation,
    SourceConformance, SourceProbe, TestHost,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{Component, ControlSender, Factory, PluginService, ServiceBindings};
use serde_json::{json, Value};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc, time::Duration};

const FEED: &str = "2d8f6b1e-5c3a-4e7f-9b20-6a1c4d8e3f57";
const NOTIFIER: &str = "5f0c3a52-8f4e-4d55-9a36-0c1b6f6f9e01";
const QUERY: &str = "0969ddd4-9a26-8507-bfc5-8ab5e11e24be";
const SUMMARY: &str = "8b3e0d7a-1f6c-4a29-b5e4-3c9d2f7a6e18";
const MODEL: &str = "3c7a9e21-6b4d-4f8a-9d12-7e5b0c4a1f63";

// ANCHOR: feed-conformance
/// Offers one change by saving the stock file with a new quantity, as a
/// reader does. The feed can't refuse it: a change saved while the feed is
/// paused or stopped waits in the file until the feed reads it again.
struct StockFile {
    path: PathBuf,
    quantity: std::sync::atomic::AtomicI64,
}

#[async_trait::async_trait]
impl SourceProbe for StockFile {
    async fn offer(&self, _configuration: &Value) -> anyhow::Result<Offer> {
        let quantity = self
            .quantity
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let products = json!([
            {"sku": "bolts", "quantity": quantity, "minimum": 5, "warehouse": "west"}
        ]);
        std::fs::write(&self.path, serde_json::to_vec(&products)?)?;
        Ok(Offer::Accepted)
    }
}

/// The source scenarios that apply to the feed. It has nothing to
/// initialize and no management, so `dispose_after_failed_initialize` and
/// `apply` don't apply. It declares no Host service, so the kit binds none.
#[tokio::test(flavor = "current_thread")]
async fn feed_passes_the_source_scenarios() -> anyhow::Result<()> {
    let suite = SourceConformance::new(&WarehouseFeedFactory, FEED)?;
    let directory = tempfile::tempdir()?;
    let probe = StockFile {
        path: directory.path().join("inventory.json"),
        quantity: 8.into(),
    };
    let polled = json!({"stream": "inventory", "path": probe.path, "pollIntervalMs": 50});
    suite.lifecycle(polled.clone(), &probe).await?;
    suite.cancelled_start(polled.clone(), &probe).await?;
    suite.erase(polled).await?;
    let feed = json!({"stream": "inventory", "path": "inventory.json"});
    suite.dispose_matrix(feed.clone()).await?;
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

/// The notifier takes no batches, has nothing to initialize and has no
/// management, so `batching`, `dispose_after_failed_initialize` and `apply`
/// don't apply.
#[tokio::test(flavor = "current_thread")]
async fn notifier_retries_and_disposes() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    let suite = suite()?;
    suite.cancelled_start(configuration.clone(), &probe).await?;
    suite
        .retry_after_failure(configuration.clone(), &probe)
        .await?;
    suite.dispose_matrix(configuration.clone()).await?;
    // The notifier owns nothing, so erasing it is a no-op: the reorders file
    // is its output, which deleting the reaction keeps.
    suite.erase(configuration.clone()).await?;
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
// ANCHOR_END: model-declarations

// ANCHOR: model-conformance
/// The feed's bolts at a falling quantity, far below their minimum, so that
/// every input changes their reorder and the model emits.
struct FallingStock;

impl ModelProbe for FallingStock {
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from("bolts")));
        properties.insert("quantity", ElementValue::Integer(10 - sequence as i64));
        properties.insert("minimum", ElementValue::Integer(40));
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(FEED, "bolts"),
                labels: Arc::from([Arc::from("Product")]),
                effective_from: sequence,
            },
            properties,
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope: GraphChangeCodec::encode_changes(
                &[SourceChange::Insert { element }],
                StreamId::try_new("inventory")?,
                sequence,
                None,
            )?,
        })
    }

    /// Each input changes the bolts' reorder, so it gives one output.
    fn check_outputs(
        &self,
        sequence: u64,
        outputs: &[drasi_plugin_sdk::contracts::OutputEnvelope],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(outputs.len() == 1, "input {sequence} gave {outputs:?}");
        Ok(())
    }
}

fn model_inputs() -> anyhow::Result<Vec<InputBinding>> {
    Ok(vec![InputBinding {
        input_port: PortId::input(),
        output: OutputEndpoint::new(ComponentId::try_new(FEED)?, PortId::output()),
        stream: StreamId::try_new("inventory")?,
    }])
}

/// The volatile model through its hooks and `transform`, as the graph drives
/// it. It has nothing to initialize, no management and no transactions, so
/// `dispose_after_failed_initialize`, `apply` and `transactional` don't apply.
#[tokio::test(flavor = "current_thread")]
async fn reorder_priority_passes_the_model_scenarios() -> anyhow::Result<()> {
    let suite = ContinuousModelConformance::new(&ReorderPriorityFactory, MODEL, model_inputs()?)?;
    let model = json!({"stream": "reorders", "urgentPercent": 50});
    suite.lifecycle(model.clone(), &FallingStock).await?;
    suite.cancelled_start(model.clone(), &FallingStock).await?;
    suite.unknown_port(model.clone(), &FallingStock).await?;
    suite.dispose_matrix(model.clone()).await?;
    suite.erase(model.clone()).await?;
    suite.configuration_round_trip(&[
        model.clone(),
        json!({"stream": "reorders", "urgentPercent": 20, "bootstrap": true}),
    ])?;
    suite.change_matrix(
        &model,
        &[
            (
                json!({"stream": "reorders", "urgentPercent": 20}),
                Some(FingerprintChange::State),
            ),
            (json!({"stream": "reorders", "urgent": 20}), None),
        ],
    )
}

/// The stateful model's factory supplies what the runtime needs; the
/// runtime's own lifecycle needs the Host's indexed processing.
#[test]
fn stored_priority_declares_the_stateful_runtime() -> anyhow::Result<()> {
    let suite = ContinuousModelConformance::new(&StoredPriorityFactory, MODEL, model_inputs()?)?;
    suite.stateful_declaration(&json!({"stream": "reorders", "urgentPercent": 50}), false)?;
    let refusal = KindDeclarations::new(&StoredPriorityFactory)
        .refusal(json!({"stream": "reorders", "urgentPercent": 0}), &[]);
    anyhow::ensure!(
        refusal.field.as_deref() == Some("urgentPercent"),
        "{refusal}"
    );
    Ok(())
}
// ANCHOR_END: model-conformance

// ANCHOR: snapshot-changes
/// The provider's declaration, refusals and sessions, and a snapshot for each
/// set of labels a subscriber can read.
#[tokio::test(flavor = "current_thread")]
async fn snapshot_passes_the_bootstrap_scenarios() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("inventory.json");
    let products = json!([
        {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"},
        {"sku": "nuts", "quantity": 40, "minimum": 10, "warehouse": "east"}
    ]);
    std::fs::write(&path, serde_json::to_vec(&products)?)?;
    let suite = BootstrapConformance::new(&WarehouseSnapshotFactory)?;
    let snapshot = json!({"path": path});
    let west = json!({"path": path, "warehouse": "west"});
    suite.declaration(&[snapshot.clone(), west.clone()])?;
    suite.refusals(&[(json!({"path": ""}), Some("path"))])?;
    // `source`, `stream` and `labels` come from the graph, never from configuration.
    suite.relation_keys(&snapshot)?;
    suite.session_requirements(&snapshot)?;
    let reads = |nodes: &[&str], records| -> anyhow::Result<SnapshotExpectation> {
        Ok(SnapshotExpectation {
            labels: Some(BootstrapLabels::new(
                nodes.iter().copied(),
                Vec::<String>::new(),
            )?),
            records,
        })
    };
    let everything = SnapshotExpectation {
        labels: None,
        records: 2,
    };
    suite
        .snapshot(
            snapshot.clone(),
            &[everything, reads(&["Product"], 2)?, reads(&["Order"], 0)?],
        )
        .await?;
    suite.snapshot(west, &[reads(&["Product"], 1)?]).await?;
    suite.dropped_stream(snapshot, 2).await?;
    // Both settings decide the starting state a subscriber gets.
    suite.changes(
        &json!({"path": "inventory.json"}),
        &[
            ("/path", json!("east.json"), FingerprintChange::State),
            ("/warehouse", json!("east"), FingerprintChange::State),
        ],
    );
    Ok(())
}
// ANCHOR_END: snapshot-changes

// ANCHOR: summary-lifecycle
/// The summary through its hooks and `run`, as the graph drives it. It has
/// nothing to initialize and no management, so
/// `dispose_after_failed_initialize` and `apply` don't apply.
#[tokio::test(flavor = "current_thread")]
async fn summary_passes_the_service_scenarios() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    // No reorders file yet: the notifier has sent nothing, so the count is 0.
    let path = directory.path().join("reorders.txt");
    let summary = json!({"path": path, "intervalMs": 100});
    // The kit binds the credentials the factory declares, as a Host does for
    // a definition that names an identity, so `run` reports as the kit's user.
    let suite = ServiceConformance::new(&ReorderSummaryServiceFactory, SUMMARY)?;
    suite.lifecycle(summary.clone()).await?;
    // Without an identity in the definition, the Host binds no credentials.
    ServiceConformance::new(&ReorderSummaryServiceFactory, SUMMARY)?
        .with_host(TestHost::default().without(OptionalService::Credentials))
        .lifecycle(summary.clone())
        .await?;
    suite.cancelled_start(summary.clone()).await?;
    suite.dispose_matrix(summary.clone()).await?;
    suite.erase(summary.clone()).await?;
    suite.configuration_round_trip(&[summary.clone(), json!({"path": "orders.txt"})])?;
    // Both settings only rebuild the summary: it keeps no state.
    suite.change_matrix(
        &summary,
        &[
            (
                json!({"path": "orders.txt", "intervalMs": 100}),
                Some(FingerprintChange::Runtime),
            ),
            (
                json!({"path": path, "intervalMs": 500}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"path": ""}), None),
        ],
    )
}

/// Builds the summary for `path` and starts it, as the graph does, with the
/// kit's request and contexts, for a test of the summary's own behavior.
async fn start_summary(path: &std::path::Path) -> anyhow::Result<Box<dyn PluginService>> {
    let id = ComponentId::try_new(SUMMARY)?;
    let configuration = json!({"path": path, "intervalMs": 100});
    let request = create_request(&ReorderSummaryServiceFactory, &id, configuration);
    let created = ReorderSummaryServiceFactory.create(
        &request,
        ControlSender::default(),
        ServiceBindings::none(),
    )?;
    let Component::Service(mut summary) = created.component else {
        anyhow::bail!("the factory did not create a service");
    };
    summary.initialize(&contexts::initialize()).await?;
    summary.start(&mut contexts::start()).await?;
    Ok(summary)
}

/// A path that exists but can't be read fails `run` instead of counting as
/// no reorders. The I/O error makes the failure transient: a retry can
/// succeed once the file is readable.
#[tokio::test(flavor = "current_thread")]
async fn summary_fails_when_its_file_cannot_be_read() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    // A directory at the path: reading it fails, and not because it is missing.
    let mut summary = start_summary(directory.path()).await?;
    let Err(error) = tokio::time::timeout(Duration::from_secs(1), summary.run()).await? else {
        anyhow::bail!("run ended without an error");
    };
    anyhow::ensure!(
        failure_kind(&error) == Some(FailureKind::Transient),
        "not transient: {error:#}"
    );
    summary.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

/// With an identity bound, the summary requires `identity`, so the graph
/// checks that the provider supplies credentials; without one, it requires
/// nothing. `declare` panics if a claim is outside the kind's lists.
#[test]
fn summary_requires_identity_only_when_one_is_bound() {
    let declarations = KindDeclarations::new(&ReorderSummaryServiceFactory);
    let summary = json!({"path": "reorders.txt"});
    assert_eq!(
        claim_sets(&declarations.declare(summary.clone(), &[])),
        Default::default()
    );
    let identity = Claim::component(Capability::Identity);
    assert_eq!(
        claim_sets(&declarations.declare(summary, &[("identity", false)])),
        (Default::default(), [identity].into())
    );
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
