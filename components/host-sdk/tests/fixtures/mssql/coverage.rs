// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Authored real-server gates. Compilation is not qualification.

use super::*;
use drasi_core::computation::ComputationIndexProvider;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Semaphore;

#[path = "recovery.rs"]
mod recovery;
#[path = "sink_effects.rs"]
mod sink_effects;
#[path = "snapshots.rs"]
mod snapshots;

pub(super) struct Gate {
    blocked: AtomicBool,
    entered: AtomicUsize,
    permits: Semaphore,
}
impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            blocked: AtomicBool::new(false),
            entered: AtomicUsize::new(0),
            permits: Semaphore::new(0),
        })
    }
    fn release(&self) {
        self.blocked.store(false, Ordering::Release);
        self.permits.add_permits(64);
    }
}
struct Drain {
    descriptor: ComponentDescriptor,
    gate: Option<Arc<Gate>>,
}
#[async_trait]
impl ComputationComponent for Drain {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Drain {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> Result<()> {
        if let Some(gate) = &self.gate {
            if gate.blocked.load(Ordering::Acquire) {
                gate.entered.fetch_add(1, Ordering::AcqRel);
                gate.permits.acquire().await?.forget();
            }
        }
        Ok(())
    }
}

/// The `items` source and two subscribers, both bootstrapped through the
/// source's paired provider: query `a` over `Items`, which drains into a
/// gated sink, and query `b` (`second`), which runs at its own pace.
struct Harness {
    core: Arc<DrasiLib>,
    result: crate::QueryRows,
    second: crate::QueryRows,
    owner: Arc<QuerySourceProgress>,
    second_owner: Arc<QuerySourceProgress>,
    gate: Arc<Gate>,
}
/// The second subscriber's query over `Items`.
const ITEMS: &str = "MATCH (n:Items) RETURN n.id AS id,n.value AS value";
impl Harness {
    async fn new(
        dynamic: bool,
        settings: Value,
        indexes: Arc<dyn ComputationIndexProvider>,
    ) -> Result<Self> {
        Self::with_second(dynamic, settings, indexes, ITEMS).await
    }
    async fn with_second(
        dynamic: bool,
        settings: Value,
        indexes: Arc<dyn ComputationIndexProvider>,
        second: &'static str,
    ) -> Result<Self> {
        let gate = Gate::new();
        let drain = Drain {
            descriptor: ComponentDescriptor::try_new(
                id("a-drain"),
                vec![PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            gate: Some(gate.clone()),
        };
        let graph = crate::subscribers::graph(
            dynamic,
            "mssql-coverage",
            &settings,
            indexes,
            &[
                crate::subscribers::Subscriber::new("a", ITEMS),
                crate::subscribers::Subscriber::new("b", second),
            ],
            |builder| {
                Ok(builder
                    .sink(
                        crate::subscribers::component_name("a-drain"),
                        Box::new(drain),
                    )
                    .connect(
                        EdgeDefinition::new(endpoint("a", "out"), endpoint("a-drain", "in")),
                        Box::new(BoundedPipeConfig { capacity: 1 }),
                    ))
            },
        )
        .await?;
        Ok(Self {
            result: graph.rows("a"),
            second: graph.rows("b"),
            owner: graph.owner("a")?,
            second_owner: graph.owner("b")?,
            core: graph.core,
            gate,
        })
    }
    async fn start(&self) -> Result<()> {
        self.core.start().await?;
        for name in ["a", "b"] {
            tokio::time::timeout(
                Duration::from_secs(30),
                self.core
                    .component_by_name(&drasi_core_types::ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        Ok(())
    }
    async fn shutdown(&self) -> Result<()> {
        self.gate.release();
        self.core.shutdown().await?;
        Ok(())
    }
    async fn failure(&self, expected: &[&str]) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let state = self
                    .core
                    .component_by_name(
                        &drasi_core_types::ComponentName::try_new("items")
                            .expect("fixture component name"),
                    )?
                    .observed()?;
                if state.lifecycle == ComponentLifecycle::Failed {
                    let failure = format!("{:?}", state.failure);
                    ensure!(
                        expected
                            .iter()
                            .any(|message| failure.to_lowercase().contains(message)),
                        "source failed for an unexpected reason: {failure}"
                    );
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("expected real SQL Server source failure did not occur")?
    }
}

async fn suite(dynamic: bool) -> Result<()> {
    super::credentials::actual_override_and_refresh(dynamic).await?;
    snapshots::least_privilege(dynamic).await?;
    snapshots::concurrent_cut_and_cleanup(dynamic).await?;
    snapshots::large_snapshots_and_tiny_cdc_pages(dynamic).await?;
    sink_effects::parameters_and_failure(dynamic).await?;
    sink_effects::retained_work(dynamic).await?;
    recovery::partial_persistent(dynamic).await?;
    recovery::catalog_changes(dynamic).await?;
    recovery::subscribers(dynamic).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn static_current_thread_real_contract_matrix() -> Result<()> {
    suite(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn static_multi_thread_real_contract_matrix() -> Result<()> {
    suite(false).await
}
#[tokio::test]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn dynamic_current_thread_real_contract_matrix() -> Result<()> {
    suite(true).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn dynamic_multi_thread_real_contract_matrix() -> Result<()> {
    suite(true).await
}
