// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "support/mod.rs"]
mod fixture_support;

use std::{sync::Arc, time::Duration};

use drasi_lib::{computation::v1::*, ComponentStatus, DrasiLib, Query};
use drasi_reaction_application::ApplicationReaction;
use drasi_source_application::{ApplicationSource, ApplicationSourceConfig, PropertyMapBuilder};
use serde_json::json;

const DEADLINE: Duration = Duration::from_secs(10);

fn input_id() -> ComponentId {
    fixture_support::component_id(113)
}

fn endpoint(id: u128, port: &str) -> Endpoint {
    Endpoint::new(
        fixture_support::component_id(id),
        PortId::try_new(port).expect("fixture port"),
    )
}

struct BlockingStop {
    descriptor: ComponentDescriptor,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    hold: bool,
}

#[async_trait::async_trait]
impl ComputationComponent for BlockingStop {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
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
        if self.hold {
            self.hold = false;
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(())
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

#[async_trait::async_trait]
impl ComputationService for BlockingStop {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

struct NativeInput {
    descriptor: ComponentDescriptor,
    receiver: tokio::sync::mpsc::Receiver<OutputEnvelope>,
}

struct PendingQuery {
    descriptor: ComponentDescriptor,
    entered: Arc<tokio::sync::Notify>,
    stops: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl ComputationComponent for PendingQuery {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(
        &mut self,
        _context: &drasi_lib::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.entered.notify_one();
        std::future::pending().await
    }
    async fn stop(
        &mut self,
        _context: &drasi_lib::computation::v1::StopContext,
    ) -> anyhow::Result<()> {
        self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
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

#[async_trait::async_trait]
impl Transformer for PendingQuery {
    async fn transform(&mut self, _: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::bail!("a pending query must not process input")
    }
}

#[tokio::test]
async fn native_query_stop_cancels_its_pending_start() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(
                drasi_lib::computation::v1::FactoryRegistry::standard()
                    .get(
                        &drasi_lib::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .build()
            .await?;
        let entered = Arc::new(tokio::sync::Notify::new());
        let stops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (_input, receiver) = tokio::sync::mpsc::channel(2);
        let (sender, _output) = tokio::sync::mpsc::channel(2);
        let batch = ComponentBatch::builder()
            .source(
                ComponentName::try_new("input")?,
                Box::new(NativeInput {
                    descriptor: ComponentDescriptor::try_new(
                        fixture_support::component_id(113),
                        vec![PortDescriptor::new(
                            PortId::try_new("out")?,
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    receiver,
                }),
            )
            .transformer(
                ComponentName::try_new("pending")?,
                Box::new(PendingQuery {
                    descriptor: ComponentDescriptor::try_new(
                        fixture_support::component_id(753),
                        vec![
                            PortDescriptor::new(
                                PortId::try_new("in")?,
                                PortDirection::Input,
                                GraphChangeCodec::schema().descriptor().clone(),
                                PipeRequirements::default(),
                            ),
                            PortDescriptor::new(
                                PortId::try_new("out")?,
                                PortDirection::Output,
                                QueryChangeCodec::schema().descriptor().clone(),
                                PipeRequirements::default(),
                            ),
                        ],
                    )?
                    .with_semantic_kind(ComponentSemanticKind::Query),
                    entered: entered.clone(),
                    stops: stops.clone(),
                }),
            )
            .sink(
                ComponentName::try_new("output")?,
                Box::new(NativeOutput {
                    descriptor: ComponentDescriptor::try_new(
                        fixture_support::component_id(311),
                        vec![PortDescriptor::new(
                            PortId::try_new("in")?,
                            PortDirection::Input,
                            QueryChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    sender,
                }),
            )
            .lifecycle_policy(
                fixture_support::component_id(753),
                LifecyclePolicy { auto_start: false },
            )
            .bind_stream(endpoint(113, "out"), StreamId::try_new("input/out")?)
            .bind_stream(endpoint(753, "out"), StreamId::try_new("pending/out")?)
            .connect(
                EdgeDefinition::new(endpoint(113, "out"), endpoint(753, "in")),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(753, "out"), endpoint(311, "in")),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .build()?;
        core.add_components(batch).await?;
        core.start().await?;
        let pending_name =
            drasi_core_types::ComponentName::try_new("pending").expect("fixture component name");
        let mut starting = Box::pin(core.start_query_by_name(&pending_name));
        tokio::select! {
            result = &mut starting => panic!("query start did not remain pending: {result:?}"),
            _ = entered.notified() => {}
        }
        core.stop_query_by_name(
            &drasi_core_types::ComponentName::try_new("pending").expect("fixture component name"),
        )
        .await?;
        assert!(starting.await.is_err());
        assert_eq!(
            core.get_query_status_by_name(
                &drasi_core_types::ComponentName::try_new("pending")
                    .expect("fixture component name")
            )
            .await?,
            ComponentStatus::Stopped
        );
        assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        core.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[async_trait::async_trait]
impl ComputationComponent for NativeInput {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSource for NativeInput {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self.receiver.recv().await)
    }
}

struct NativeOutput {
    descriptor: ComponentDescriptor,
    sender: tokio::sync::mpsc::Sender<ChangeEnvelope>,
}

#[async_trait::async_trait]
impl ComputationComponent for NativeOutput {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSink for NativeOutput {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.sender.send(input.envelope).await?;
        Ok(())
    }
}

#[tokio::test]
async fn preconstructed_native_query_exposes_its_existing_results_without_a_catalogue(
) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        use drasi_core::models::{
            Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        };
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(
                drasi_lib::computation::v1::FactoryRegistry::standard()
                    .get(
                        &drasi_lib::computation::v1::ImplementationIdentity::try_new(
                            "drasi/continuous-query",
                            "1",
                        )
                        .expect("reference query identity"),
                    )
                    .expect("reference query factory")
                    .clone(),
            )
            .build()
            .await?;
        let query = ContinuousQueryTransformer::new(
            ContinuousQueryDefinition {
                graph_id: core.computation_info().await?.id,
                id: fixture_support::component_id(461),
                query: "MATCH (n:Item) RETURN n.value AS value".into(),
                language: ComputationQueryLanguage::Cypher,
                output_stream: StreamId::try_new("direct/out")?,
                outbox_capacity: std::num::NonZeroUsize::new(8).unwrap(),
            },
            Arc::new(drasi_core::computation::InMemoryComputationProvider),
        )
        .await?;
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        let (output, mut received) = tokio::sync::mpsc::channel(2);
        let batch = ComponentBatch::builder()
            .source(
                ComponentName::try_new("input")?,
                Box::new(NativeInput {
                    descriptor: ComponentDescriptor::try_new(
                        fixture_support::component_id(113),
                        vec![PortDescriptor::new(
                            PortId::try_new("out")?,
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    receiver,
                }),
            )
            .transformer(ComponentName::try_new("direct")?, Box::new(query))
            .sink(
                ComponentName::try_new("output")?,
                Box::new(NativeOutput {
                    descriptor: ComponentDescriptor::try_new(
                        fixture_support::component_id(311),
                        vec![PortDescriptor::new(
                            PortId::try_new("in")?,
                            PortDirection::Input,
                            QueryChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    sender: output,
                }),
            )
            .bind_stream(endpoint(113, "out"), StreamId::try_new("input/out")?)
            .bind_stream(endpoint(461, "out"), StreamId::try_new("direct/out")?)
            .connect(
                EdgeDefinition::new(endpoint(113, "out"), endpoint(461, "in")),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(461, "out"), endpoint(311, "in")),
                Box::new(BoundedPipeConfig { capacity: 2 }),
            )
            .build()?;
        core.add_components(batch).await?;
        let queries = core.list_queries().await?;
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0].name,
            drasi_core_types::ComponentName::try_new("direct").expect("fixture component name")
        );
        assert_eq!(queries[0].status, ComponentStatus::Added);
        assert_eq!(
            core.get_query_config_by_name(
                &drasi_core_types::ComponentName::try_new("direct")
                    .expect("fixture component name")
            )
            .await?
            .query,
            "MATCH (n:Item) RETURN n.value AS value"
        );
        core.start().await?;
        sender
            .send(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope: GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: Element::Node {
                            metadata: ElementMetadata {
                                reference: ElementReference::new("input", "one"),
                                labels: vec![Arc::from("Item")].into(),
                                effective_from: 1,
                            },
                            properties: ElementPropertyMap::from(json!({"value":42})),
                        },
                    },
                    StreamId::try_new("input/out")?,
                    1,
                    None,
                )?,
            })
            .await?;
        let event = tokio::time::timeout(DEADLINE, received.recv())
            .await?
            .unwrap();
        assert_eq!(QueryChangeCodec::query_sequence(&event)?, 1);
        assert_eq!(
            core.get_query_results_by_name(
                &drasi_core_types::ComponentName::try_new("direct")
                    .expect("fixture component name")
            )
            .await?,
            vec![json!({"value":42})]
        );
        let query = core
            .query_manager()
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("direct")
                    .expect("fixture component name"),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(query.fetch_outbox(0).await?.results.len(), 1);
        assert!(query
            .subscribe(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001d4")
                    .expect("fixture UUID")
            )
            .await
            .is_err());
        core.shutdown().await?;
        assert!(query.fetch_snapshot().await.is_err());
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
