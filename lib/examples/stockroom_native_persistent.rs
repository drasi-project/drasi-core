// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Retained native input, query output and transactional consumer completion.
//! Run `-- <new-directory> stage`, then `-- <directory> resume`.
//! Stage deliberately stops before handling an already retained query output.
//! The developer book's file-driven application lives in docs/developer-guide/stockroom.

#![allow(clippy::print_stdout)]

use anyhow::{ensure, Context};
use async_trait::async_trait;
use drasi_core::{
    computation::ComputationIndexProvider,
    interface::FailureMode,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    },
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::{computation::v1::*, DrasiLib};
use std::{num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
use tokio::sync::{mpsc, Mutex};

const GRAPH: &str = "__drasi_lib_runtime__";
const INSTANCE: &str = "stockroom-native-persistent";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("example capacities are nonzero")
}

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn named_component_id(name: &str) -> ComponentId {
    component_id(match name {
        "inventory" => 1,
        "low-stock" => 2,
        "alerts" => 3,
        other => panic!("missing explicit example component ID for {other}"),
    })
}

fn endpoint(component: &str, port: &str) -> anyhow::Result<Endpoint> {
    Ok(Endpoint::new(
        named_component_id(component),
        PortId::try_new(port)?,
    ))
}

fn descriptor(id: &str, input: bool) -> anyhow::Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        named_component_id(id),
        vec![PortDescriptor::new(
            PortId::try_new(if input { "in" } else { "out" })?,
            if input {
                PortDirection::Input
            } else {
                PortDirection::Output
            },
            if input {
                QueryChangeCodec::schema()
            } else {
                GraphChangeCodec::schema()
            }
            .descriptor()
            .clone(),
            PipeRequirements::default(),
        )],
    )?)
}

fn codec() -> anyhow::Result<EnvelopeCodec> {
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(codec)
}

fn channel_definition(stream: &str, subscriber: &str) -> anyhow::Result<QosChannelDefinition> {
    Ok(QosChannelDefinition {
        stream: StreamId::try_new(stream)?,
        capacity: size(32),
        durable: true,
        retention: RetentionPolicy::Backpressure,
        subscribers: [(subscriber.into(), SubscriptionStart::Earliest)].into(),
    })
}

struct Inventory {
    descriptor: ComponentDescriptor,
    admission: Arc<SourceAdmission>,
}

#[async_trait]
impl ComputationComponent for Inventory {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::admitted(self.admission.channel().durability())
            .replay_to_durable_delivery()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for Inventory {
    fn admission(&self) -> Option<Arc<SourceAdmission>> {
        Some(self.admission.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        anyhow::bail!("the graph must drive SourceAdmission, not next")
    }
}

// guide:transactional-handler
struct SaveAlert;

fn alert_key(identity: &RecordId) -> String {
    let key = identity
        .value()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("alert/{}/{key}", identity.namespace())
}

#[async_trait]
impl TransactionalDeliveryHandler for SaveAlert {
    async fn handle(
        &self,
        item: DeliveryItem<'_>,
        state: &TransactionContext<'_>,
    ) -> anyhow::Result<()> {
        match item.operation {
            ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                let row = QueryChangeCodec::decode_row(after)?;
                let quantity = row
                    .values
                    .get("quantity")
                    .and_then(|value| value.as_i64())
                    .context("query omitted integer quantity")?;
                state
                    .put(
                        &alert_key(after.identity()),
                        ElementValue::Integer(quantity),
                    )
                    .await?;
            }
            ChangeOperation::Deleted { identity, .. } => {
                state.remove(&alert_key(identity.identity())).await?;
            }
        }
        let count = match state.get("handled").await? {
            None => 0,
            Some(ElementValue::Integer(value)) => value,
            value => anyhow::bail!("invalid handled count: {value:?}"),
        };
        state
            .put("handled", ElementValue::Integer(count + 1))
            .await?;
        Ok(())
    }
}
// guide:end

struct Alerts {
    descriptor: ComponentDescriptor,
    runner: Arc<Mutex<DeliveryRunner>>,
    contract: ComponentRecovery,
    stage: bool,
    completed: mpsc::Sender<()>,
}

#[async_trait]
impl ComputationComponent for Alerts {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        self.contract.clone()
    }
    async fn start(
        &mut self,
        _context: &drasi_lib::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    async fn stop(
        &mut self,
        _context: &drasi_lib::computation::v1::StopContext,
    ) -> anyhow::Result<()> {
        self.runner.lock().await.shutdown().await
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSink for Alerts {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if self.stage {
            self.completed.send(()).await?;
            std::future::pending::<()>().await;
        }
        self.runner
            .lock()
            .await
            .deliver_transactional(&input, &SaveAlert)
            .await?;
        self.completed.send(()).await?;
        Ok(())
    }
}

async fn run(directory: &Path, stage: bool) -> anyhow::Result<()> {
    std::fs::create_dir_all(directory)?;
    let provider: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
        directory,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(128 << 20)?,
        ),
    ));
    // guide:persistent-channels
    let incoming = QosChannel::persistent_with_recovery(
        channel_definition("inventory/out", "low-stock")?,
        provider
            .create_indexes(
                GRAPH,
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000132")
                    .expect("fixture UUID"),
            )
            .await?,
        codec()?,
        "inventory",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: INSTANCE.into(),
            graph_id: GRAPH.into(),
            component_id: named_component_id("inventory"),
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(1),
            receipts_per_producer: size(32),
        }),
    )
    .await?;
    let outgoing = QosChannel::persistent_with_recovery(
        channel_definition("low-stock/out", "alerts")?,
        provider
            .create_indexes(
                GRAPH,
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001c6")
                    .expect("fixture UUID"),
            )
            .await?,
        codec()?,
        "low-stock",
        QosRecoveryOptions::Replay(ReplayOptions {
            failure_scope: FailureMode::ProcessRestart,
            receipt_capacity: size(32),
        }),
    )
    .await?;
    // guide:end
    let admission = SourceAdmission::new(incoming.clone(), PortId::try_new("out")?).await?;
    // The continuous query plugin, loaded statically.
    let query_factory = drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin()?,
    )?
    .query_factory()?;
    let mut query = query_factory.specification_from_config(
        named_component_id("low-stock"),
        serde_json::json!({
            "query": "MATCH (p:Product) WHERE p.quantity < p.minimum RETURN p.sku AS sku, p.quantity AS quantity",
            "stream": "low-stock/out",
            "outbox_capacity": 32,
        }),
    )?;
    query
        .dependencies
        .insert(Arc::from("indexes"), vec![ResourceId::try_new("indexes")?]);
    let indexes = provider
        .create_indexes(
            GRAPH,
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001c7")
                .expect("fixture UUID"),
        )
        .await?;
    let contract = ComponentRecovery::transactional_consumer(&indexes)?;
    let runner = Arc::new(Mutex::new(DeliveryRunner::new_transactional(
        DeliveryScope::new(INSTANCE.into(), GRAPH.into(), component_id(759))?,
        indexes,
        codec()?,
        DeliveryOptions {
            scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
            max_streams: size(1),
            receipts_per_stream: size(32),
        },
    )?));
    let (completed, mut completion) = mpsc::channel(4);
    let mut batch = ComponentBatch::builder()
        .source(
            ComponentName::try_new("inventory")?,
            Box::new(Inventory {
                descriptor: descriptor("inventory", false)?,
                admission: admission.clone(),
            }),
        )
        .component(
            ComponentName::try_new("low-stock")?,
            query,
            query_factory.clone(),
        )
        .sink(
            ComponentName::try_new("alerts")?,
            Box::new(Alerts {
                descriptor: descriptor("alerts", true)?,
                runner: runner.clone(),
                contract,
                stage,
                completed,
            }),
        )
        .bind_stream(
            endpoint("inventory", "out")?,
            StreamId::try_new("inventory/out")?,
        )
        .bind_stream(
            endpoint("low-stock", "out")?,
            StreamId::try_new("low-stock/out")?,
        );
    for (name, handle) in [
        (
            "indexes",
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider.clone()),
        ),
        ("input-journal", incoming.resource()),
        ("output-journal", outgoing.resource()),
    ] {
        let id = ResourceId::try_new(name)?;
        batch = batch
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: handle.role(),
                ownership: ResourceOwnership::Graph,
                binding: name.into(),
            })?
            .provide_resource(id, handle)?;
    }
    batch = batch
        .connect(
            EdgeDefinition::new(endpoint("inventory", "out")?, endpoint("low-stock", "in")?),
            Box::new(
                incoming
                    .definition()
                    .pipe(ResourceId::try_new("input-journal")?, "low-stock"),
            ),
        )
        .connect(
            EdgeDefinition::new(endpoint("low-stock", "out")?, endpoint("alerts", "in")?),
            Box::new(
                outgoing
                    .definition()
                    .pipe(ResourceId::try_new("output-journal")?, "alerts"),
            ),
        );
    let core = DrasiLib::builder()
        .with_query_factory(query_factory)
        .with_allow_external_component_ids(true)
        .with_id(INSTANCE)
        .with_components(batch.build()?)
        .build()
        .await?;
    let work = async {
        core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(10),
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("inventory")
                    .expect("fixture component name"),
            )?
            .wait_started(),
        )
        .await??;
        if stage {
            ensure!(
                core.get_query_results_by_name(
                    &drasi_core_types::ComponentName::try_new("low-stock")
                        .expect("fixture component name")
                )
                .await?
                .is_empty(),
                "stage requires a new directory"
            );
            let input = GraphChangeCodec::encode_change(
                SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new("inventory", "bolts"),
                            labels: vec!["Product".into()].into(),
                            effective_from: 1,
                        },
                        properties: ElementPropertyMap::from(
                            serde_json::json!({"sku":"bolts","quantity":3,"minimum":5}),
                        ),
                    },
                },
                StreamId::try_new("inventory/out")?,
                1,
                None,
            )?;
            let producer = admission.register_producer(component_id(763)).await?;
            let first = admission.admit(&producer, 1, &input).await?;
            let retry = admission.admit(&producer, 1, &input).await?;
            ensure!(
                first == retry,
                "same submission must return the same receipt"
            );
        } else {
            let handled = runner.lock().await.progress().await?;
            let delivery = outgoing.progress().await?;
            if handled.len() == 1
                && handled[0].completed_operations == 1
                && delivery.processed.get("alerts").copied() == Some(delivery.accepted)
            {
                ensure!(
                    core.get_query_results_by_name(
                        &drasi_core_types::ComponentName::try_new("low-stock")
                            .expect("fixture component name")
                    )
                    .await?
                        == vec![serde_json::json!({"sku":"bolts","quantity":3})],
                    "completed alert has inconsistent query state"
                );
                println!("nothing pending; the retained alert was already handled");
                return Ok(());
            }
        }
        tokio::time::timeout(Duration::from_secs(10), completion.recv())
            .await?
            .context("alert output closed")?;
        ensure!(
            core.get_query_results_by_name(
                &drasi_core_types::ComponentName::try_new("low-stock")
                    .expect("fixture component name")
            )
            .await?
                == vec![serde_json::json!({"sku":"bolts","quantity":3})]
        );
        if stage {
            ensure!(
                runner.lock().await.progress().await?.is_empty(),
                "stage must not handle the output"
            );
            println!("retained one alert without handling it");
        } else {
            let progress = runner.lock().await.progress().await?;
            ensure!(
                progress.len() == 1 && progress[0].completed_operations == 1,
                "expected one completed alert: {progress:?}"
            );
            println!("restored and handled the retained alert without resubmitting inventory");
        }
        Ok(())
    }
    .await;
    let outcome = core.shutdown_with_outcome().await;
    work?;
    ensure!(
        outcome.completion == drasi_lib::ShutdownCompletion::Complete,
        "Stockroom cleanup did not complete: {:?}",
        outcome.result
    );
    match outcome.result {
        // A graceful stop delivers retained output before it stops. The stage
        // handler never finishes, so the stop reports its missed deadline;
        // cleanup still completes and the journal keeps the unhandled alert.
        Err(error) if stage => {
            let error = anyhow::Error::from(error);
            ensure!(
                error.chain().any(|cause| cause
                    .downcast_ref::<GraphError>()
                    .is_some_and(|cause| matches!(cause, GraphError::ReconciliationTimeout))),
                "unexpected stage cleanup failure: {error:#}"
            );
            println!("stopped with one alert still in flight");
        }
        result => result?,
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let [directory, mode] = args.as_slice() else {
        anyhow::bail!("usage: stockroom_native_persistent <directory> <stage|resume>");
    };
    let stage = match mode.as_str() {
        "stage" => true,
        "resume" => false,
        _ => anyhow::bail!("mode must be stage or resume"),
    };
    run(Path::new(directory), stage).await
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "current_thread")]
    async fn retained_output_survives_reconstruction() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        super::run(directory.path(), true).await?;
        super::run(directory.path(), false).await?;
        super::run(directory.path(), false).await
    }
}
