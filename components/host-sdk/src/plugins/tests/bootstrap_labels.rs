// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The labels a continuous model declares it reads reach every bootstrap
//! provider on its bootstrap inputs: any continuous model, not only a
//! Continuous Query.

use super::bootstrap_node::{endpoint, idle, name};
use super::*;
use crate::plugins::bootstrap::node::PluginBootstrapNodeFactory;
use drasi_lib::graph::BootstrapLabels;
use std::sync::Mutex;

const MODEL: &str = "3c7a2b51-6d0e-4f8a-9b1c-2e4d6f8a0b1c";
const PROVIDER: &str = "4d8b3c62-7e1f-4a9b-8c2d-3f5e7a9b1c2d";

/// What a test's provider and model saw.
#[derive(Default)]
struct Seen {
    /// The labels of each bootstrap session the provider served.
    requested: Mutex<Vec<Option<BootstrapLabels>>>,
    /// The bootstrap envelopes the model applied.
    bootstrapped: AtomicUsize,
    /// Whether the model completed its bootstrap.
    completed: AtomicUsize,
}

/// A quiescent provider that records each session's labels and emits two
/// `Item` nodes, or nothing when the session does not ask for `Item`.
struct LabelledProviderFactory(Arc<Seen>);

impl sdk::BootstrapFactory for LabelledProviderFactory {
    fn metadata(&self) -> sdk::BootstrapFactoryMetadata {
        sdk::BootstrapFactoryMetadata::new(
            "test.bootstrap-provider/labelled",
            &sdk::config::Schema::new([]),
        )
    }

    fn describe(
        &self,
        _configuration: &serde_json::Value,
    ) -> anyhow::Result<sdk::BootstrapOutputDescription> {
        Ok(sdk::BootstrapOutputDescription {
            completion: sdk::BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: sdk::ElementNamespace::Own,
            identity: None,
        })
    }

    fn create(
        &self,
        _request: &sdk::wire::CreateRequest,
        session: &sdk::BootstrapSession,
        _progress: Option<sdk::HostSourceProgress>,
    ) -> anyhow::Result<sdk::PluginBootstrapProvider> {
        self.0
            .requested
            .lock()
            .expect("requested labels")
            .push(session.labels.clone());
        Ok(sdk::PluginBootstrapProvider::Quiescent(Arc::new(
            LabelledProvider(session.labels.clone()),
        )))
    }
}

struct LabelledProvider(Option<BootstrapLabels>);

#[async_trait]
impl sdk::QuiescentBootstrapProvider for LabelledProvider {
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        let changes: Vec<anyhow::Result<ChangeEnvelope>> =
            if drasi_contracts::labels_select(self.0.as_ref(), "Item") {
                (1..=2)
                    .map(|sequence| -> anyhow::Result<ChangeEnvelope> {
                        Ok(GraphChangeCodec::encode_change(
                            SourceChange::Insert {
                                element: Element::Node {
                                    metadata: ElementMetadata {
                                        reference: ElementReference::new(
                                            "labelled",
                                            &sequence.to_string(),
                                        ),
                                        labels: Arc::from([Arc::from("Item")]),
                                        effective_from: sequence,
                                    },
                                    properties: ElementPropertyMap::from(
                                        json!({"value": sequence}),
                                    ),
                                },
                            },
                            StreamId::try_new("labelled/out")?,
                            sequence,
                            None,
                        )?)
                    })
                    .collect()
            } else {
                Vec::new()
            };
        Ok(BootstrapSnapshot {
            changes: Box::pin(tokio_stream::iter(changes)),
            watermarks: Vec::new(),
        })
    }

    async fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A continuous model, not a Continuous Query, that initializes from a
/// quiescent bootstrap input and declares the node labels its `labels`
/// setting names.
struct LabelledModelFactory(Arc<Seen>);

fn labelled_schema() -> sdk::config::Schema {
    use sdk::config::{Field, Schema, ValueType};
    Schema::new([Field::array(
        "labels",
        false,
        "The node labels the model reads; omitted, it reads every label.",
        Field::item(ValueType::String, "A node label."),
    )
    .change(drasi_contracts::ChangeClass::Runtime)])
}

impl sdk::Factory for LabelledModelFactory {
    fn configuration(&self) -> sdk::config::Schema {
        labelled_schema()
    }

    fn declare(
        &self,
        request: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let labels = request
            .request
            .configuration
            .get("labels")
            .map(|labels| serde_json::from_value::<Vec<String>>(labels.clone()))
            .transpose()?
            .map(|nodes| BootstrapLabels::new(nodes, Vec::<String>::new()))
            .transpose()?;
        let mut declaration = request.declaration();
        declaration.relations = declaration.relations.with_bootstrap_labels(labels);
        Ok(declaration)
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model("test.continuous-model/labelled", &labelled_schema())
            .with_capabilities(Capabilities {
                quiescent_bootstrap: Some(PortId::input()),
                ..Capabilities::default()
            })
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(sdk::Component::ContinuousModel(Box::new(LabelledModel {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            seen: self.0.clone(),
        }))
        .into())
    }
}

struct LabelledModel {
    descriptor: ComponentDescriptor,
    configuration: Value,
    seen: Arc<Seen>,
}

#[async_trait]
impl sdk::PluginComponent for LabelledModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(self.configuration.clone())
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize, start, pause, resume, stop, dispose);
}

#[async_trait]
impl sdk::PluginBootstrapInput for LabelledModel {
    fn bootstrap_status(&self) -> anyhow::Result<sdk::contracts::BootstrapStatus> {
        Ok(sdk::contracts::BootstrapStatus {
            configured: true,
            complete: self.seen.completed.load(Ordering::SeqCst) > 0,
            reset_allowed: false,
        })
    }

    async fn bootstrap(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        self.seen.bootstrapped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn bootstrap_completed(
        &mut self,
        _completion: sdk::contracts::BootstrapCompletion,
    ) -> anyhow::Result<()> {
        self.seen.completed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl sdk::PluginContinuousModel for LabelledModel {
    fn bootstrap_input(&mut self) -> Option<sdk::BootstrapInput<'_>> {
        Some(sdk::BootstrapInput::Quiescent(self))
    }

    async fn transform(&mut self, _input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

/// Runs the model with `configuration`, its bootstrap input connected to
/// the provider, until it completes its bootstrap.
async fn bootstrapped(configuration: Value) -> anyhow::Result<Arc<Seen>> {
    let seen = Arc::new(Seen::default());
    let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new_with_bootstrap(
        "test-labelled",
        "1",
        vec![Arc::new(LabelledModelFactory(seen.clone()))],
        vec![Arc::new(LabelledProviderFactory(seen.clone()))],
        vec![GraphChangeCodec::schema()],
    )?)?;
    let model_factory: Arc<dyn ComponentFactory> = plugin.factories()[0].clone();
    let node: Arc<dyn ComponentFactory> = Arc::new(PluginBootstrapNodeFactory::new(
        plugin.bootstrap_factories()[0].clone(),
    ));
    let model = model_factory
        .specification_from_config(ComponentId::try_new(MODEL)?, configuration.into())?;
    let provider =
        node.specification_from_config(ComponentId::try_new(PROVIDER)?, json!({}).into())?;
    let source = idle()?;
    let source_id = source.descriptor().id().as_str().to_owned();
    let batch = ComponentBatch::builder()
        .component(name("provider")?, provider, node)
        .component(name("model")?, model, model_factory)
        .source(name("source")?, Box::new(source))
        .bind_stream(endpoint(&source_id, "out"), StreamId::try_new("live")?)
        .bind_stream(endpoint(MODEL, "out"), StreamId::try_new("results")?)
        .connect(
            EdgeDefinition::new(endpoint(&source_id, "out"), endpoint(MODEL, "in")),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(PROVIDER, "snapshot"), endpoint(MODEL, "bootstrap")),
            Box::new(BoundedPipeConfig { capacity: 16 }),
        )
        .build()?;
    let core = drasi_lib::DrasiLib::builder()
        .with_id("plugin-bootstrap-labels")
        .with_allow_external_component_ids(true)
        .with_components(batch)
        .build()
        .await?;
    let started = async {
        core.start().await?;
        tokio::time::timeout(Duration::from_secs(20), async {
            while seen.completed.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "the model did not complete its bootstrap: {:#?}",
                core.graph_control().map(|control| control.observed())
            )
        })
    }
    .await;
    core.shutdown().await.result?;
    started?;
    Ok(seen)
}

#[tokio::test(flavor = "current_thread")]
async fn a_continuous_model_asks_its_bootstrap_providers_for_the_labels_it_declares(
) -> anyhow::Result<()> {
    for (configuration, labels, records) in [
        (json!({}), None, 2),
        (
            json!({"labels": ["Item"]}),
            Some(BootstrapLabels::new(["Item"], Vec::<String>::new())?),
            2,
        ),
        (
            json!({"labels": ["Other"]}),
            Some(BootstrapLabels::new(["Other"], Vec::<String>::new())?),
            0,
        ),
    ] {
        let seen = bootstrapped(configuration.clone()).await?;
        assert_eq!(
            *seen.requested.lock().expect("requested labels"),
            vec![labels],
            "{configuration}"
        );
        assert_eq!(
            seen.bootstrapped.load(Ordering::SeqCst),
            records,
            "{configuration}"
        );
    }
    Ok(())
}
