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

/// The `items` source and its single subscriber, query `a`, which owns the
/// source's progress and drains into a gated sink.
struct Harness {
    core: DrasiLib,
    result: crate::QueryRows,
    owner: Arc<QuerySourceProgress>,
    gate: Arc<Gate>,
}
impl Harness {
    async fn new(
        dynamic: bool,
        settings: Value,
        indexes: Arc<dyn ComputationIndexProvider>,
    ) -> Result<Self> {
        let plugin = plugins(dynamic)?;
        let owner = Arc::new(QuerySourceProgress::new(ComponentBatch::GRAPH_ID, id("a"))?);
        let bootstrap = plugin[1]
            .bootstrap_factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref() == "drasi.mssql/bootstrap"
            })
            .context("coordinated SQL Server bootstrap factory")?;
        let gate = Gate::new();
        let provider = crate::bootstrap_provider(
            bootstrap,
            id("a"),
            crate::provider_config(&settings, json!({})),
            drasi_plugin_sdk::Scope {
                instance_id: "mssql-coverage".into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            Some(owner.clone()),
        )?;
        let mut query = crate::indexed_query_factory()?.create_component_with_processing_owner(
            id("a"),
            json!({
                "query": "MATCH (n:Items) RETURN n.id AS id,n.value AS value",
                "stream": stream("a"), "outboxCapacity": 1,
                "volatile": indexes.is_volatile(), "bootstrap": true,
            }),
            drasi_plugin_sdk::Scope {
                instance_id: "mssql-coverage".into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            indexes.clone(),
            Some(owner.clone()),
        )?;
        query.bind_bootstrap_provider(Arc::new(computation::PluginBootstrapResource(provider)))?;
        let result = crate::result_reader(&query)?;
        let mut builder = ComponentBatch::builder()
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new("a")
                    .expect("fixture component name"),
                Box::new(query),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new("a-drain")
                    .expect("fixture component name"),
                Box::new(Drain {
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
                }),
            )
            .bind_stream(endpoint("a", "out"), stream("a"))
            .connect(
                EdgeDefinition::new(endpoint("items", "out"), endpoint("a", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(endpoint("a", "out"), endpoint("a-drain", "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            );
        let factory = plugin[0].factories()[0].clone();
        let (mut specification, secrets) = crate::source_specification(&factory, &settings)?;
        specification
            .dependencies
            .insert("source_progress".into(), vec![resource("progress")]);
        let durability = if indexes.is_volatile() {
            ResourceCapabilities::VOLATILE
        } else {
            ResourceCapabilities::DURABLE
        };
        for (name, role, handle) in [
            (
                "settings",
                ResourceRole::SecretStore,
                ResourceHandle::new(
                    ResourceRole::SecretStore,
                    Arc::new(ConfigurationResolverResource(Arc::new(Settings(
                        secrets.clone(),
                    )))),
                ),
            ),
            (
                "progress",
                ResourceRole::Checkpoint,
                ResourceHandle::new(
                    ResourceRole::Checkpoint,
                    Arc::new(QuerySourceProgressResource(owner.clone())),
                )
                .with_capabilities(durability),
            ),
        ] {
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: resource(name),
                    role,
                    ownership: ResourceOwnership::Borrowed,
                    binding: name.into(),
                })?
                .provide_resource(resource(name), handle)?;
        }
        let core = DrasiLib::builder()
            .with_query_factory(crate::query_factory())
            .with_id("mssql-coverage")
            .with_allow_external_component_ids(true)
            .with_components(
                builder
                    .component(
                        drasi_lib::computation::v1::ComponentName::try_new("items")
                            .expect("fixture component name"),
                        specification,
                        factory,
                    )
                    .bind_stream(endpoint("items", "out"), stream("items"))
                    .build()?,
            )
            .build()
            .await?;
        Ok(Self {
            core,
            result,
            owner,
            gate,
        })
    }
    async fn start(&self) -> Result<()> {
        self.core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(30),
            self.core
                .component_by_name(&drasi_core_types::ComponentName::try_new("a")?)?
                .wait_started(),
        )
        .await??;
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
