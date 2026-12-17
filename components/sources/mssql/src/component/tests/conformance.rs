// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source and paired bootstrap conformance kits against the in-memory
//! CDC database, with the Host services the factory declares bound (its
//! progress view, activation credentials and bootstrap coordinator). The
//! factory under test is the production factory with the in-memory
//! connectors in place of Tiberius.

use super::*;
use drasi_plugin_sdk::testing::{
    Offer, PairedBootstrapConformance, SnapshotExpectation, SourceConformance, SourceProbe,
};
use drasi_plugin_sdk::{
    wire::{CreateRequest, DeclareRequest},
    ActivationCredentialEndpoint, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    OwnedStateInventory, PluginSourceBootstrapCoordinator, ServiceBindings,
    SourceBootstrapCoordination, SourceBootstrapProgress,
};
use std::sync::atomic::AtomicU64;

/// [`crate::MsSqlChangesFactory`] connecting to `db`.
struct InMemory {
    db: MemoryDatabase,
}

impl Factory for InMemory {
    fn metadata(&self) -> FactoryMetadata {
        crate::MsSqlChangesFactory.metadata()
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        crate::MsSqlChangesFactory.configuration()
    }
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        crate::MsSqlChangesFactory.declare(request)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let progress = services.source_progress.context("source progress")?;
        let source =
            crate::MsSqlChangesFactory.create_source(request, &progress, connectors(&self.db))?;
        Ok(drasi_plugin_sdk::Component::Source(Box::new(source)).into())
    }
    fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
        Some(&crate::MsSqlChangesFactory)
    }
    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        Some(self)
    }
    fn owned_state_inventory(&self) -> Option<&dyn OwnedStateInventory> {
        Some(&crate::MsSqlChangesFactory)
    }
}

impl SourceBootstrapCoordination for InMemory {
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: SourceBootstrapProgress,
    ) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
        Ok(Arc::new(
            crate::coordinator::Coordinator::new(
                request,
                MsSqlSourceConfig::from_value(&request.configuration)?,
                progress,
            )?
            .with_connectors(connectors(&self.db)),
        ))
    }
}

/// Offers a row by committing a change to the change table, which keeps it
/// while the source is paused or stopped.
struct Changes {
    db: MemoryDatabase,
    at: AtomicU64,
}

#[async_trait]
impl SourceProbe for Changes {
    async fn offer(&self, _configuration: &serde_json::Value) -> Result<Offer> {
        let at = self.at.fetch_add(1, Ordering::SeqCst);
        self.db.change(7, at, 1, 2, i64::try_from(at)?, 0);
        Ok(Offer::Accepted)
    }
}

/// Reads from the retained minimum, which needs no origin record, so the
/// source streams without a progress owner committing one.
fn configuration(extra: serde_json::Value) -> serde_json::Value {
    let mut value = json!({
        "stream": "items/out", "database": "app", "user": "drasi", "password": "p",
        "pollIntervalMs": 5, "maxRows": 2, "reconnectBudgetMs": 5000,
        "startPosition": "beginning"
    });
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}

async fn conformance() -> Result<()> {
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    let factory = InMemory { db: db.clone() };
    let probe = Changes {
        db,
        at: AtomicU64::new(10),
    };
    let base = configuration(json!({}));
    let suite = SourceConformance::new(&factory, SOURCE_ID)?;
    suite.lifecycle(base.clone(), &probe).await?;
    suite.cancelled_start(base.clone(), &probe).await?;
    suite.dispose_matrix(base.clone()).await?;
    suite.erase(base.clone()).await?;
    // `dispose_after_failed_initialize` does not apply: `initialize` opens
    // nothing, and every connection is made at Start.
    suite.configuration_round_trip(&[base.clone(), configuration(json!({"maxRows": 9}))])?;
    suite
        .apply(
            base.clone(),
            configuration(json!({"pollIntervalMs": 7})),
            &probe,
        )
        .await?;
    suite
        .apply(
            base.clone(),
            configuration(json!({"commandTimeoutMs": 9000})),
            &probe,
        )
        .await?;

    // Without a `barrierTable` the paired provider starts a subscriber with
    // the live stream and reads no snapshot; a coordinated snapshot writes
    // a barrier marker through Tiberius and runs against a live server.
    let paired = drasi_plugin_sdk::PairedBootstrapFactory::new(
        "drasi.bootstrap-provider/mssql-coordinated",
        drasi_mssql_common::capture::coordination::protocol(),
    );
    let pairing = PairedBootstrapConformance::new(&paired, &factory, SOURCE_ID)?;
    pairing.declaration(&base).await?;
    pairing.coordinator_rules(&base).await?;
    pairing
        .session(
            &base,
            &[SnapshotExpectation {
                labels: None,
                records: 0,
            }],
        )
        .await?;
    pairing.handover(&base, &probe).await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> Result<()> {
    step(conformance()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    step(conformance()).await
}
