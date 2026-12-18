// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A volatile one-shot model for generic clock and output-frontier tests.

use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    continuous_model::{
        self, ContextBinding, ContinuousModelLogic, Observations, QueryObservationPhase,
        StatefulContinuousModel,
    },
    contracts::{
        definition::{DerivedSetting, RecordNamespace},
        ChangeEnvelope, ComponentDescriptor, ComponentId, GraphChangeCodec, InputEnvelope,
        InstanceDeclaration, OutputEnvelope, OutputReaders, StreamId,
    },
    lifecycle::*,
    types::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    wire::{CreateRequest, DeclareRequest},
    BootstrapInput, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    HostProcessingContext, PluginComponent, PluginContinuations, PluginContinuousModel,
    PluginDefinition, PluginDurableOutput, PluginInputBindings, PluginWakeups, ServiceBindings,
};
use serde_json::json;

pub(super) const DUE: u64 = 2000;
pub(super) const KIND: &str = "fixture.continuous-model/clock";
pub(super) const SNAPSHOT_ONLY_KIND: &str = "fixture.continuous-model/snapshot-clock";
pub(super) const NO_CONTINUATIONS_KIND: &str = "fixture.continuous-model/non-continuing-clock";

#[derive(Clone, Copy)]
enum Support {
    Full,
    SnapshotOnly,
    NoContinuations,
}

fn configuration() -> Schema {
    Schema::new(
        [
            Field::new("stream", ValueType::String, true, "Output stream.")
                .derived(DerivedSetting::Stream),
        ]
        .into_iter()
        .chain(continuous_model::configuration_fields(Default::default())),
    )
}

struct ClockFactory {
    support: Support,
    constructions: Arc<AtomicU64>,
}

impl Factory for ClockFactory {
    fn configuration(&self) -> Schema {
        configuration()
    }

    fn metadata(&self) -> FactoryMetadata {
        let mut capabilities = continuous_model::capabilities(false);
        let kind = match self.support {
            Support::Full => KIND,
            Support::SnapshotOnly => {
                capabilities.output_replays.clear();
                capabilities.output_follows.clear();
                SNAPSHOT_ONLY_KIND
            }
            Support::NoContinuations => {
                capabilities.continuations = false;
                capabilities.startup_continuation = false;
                capabilities.durable_output = false;
                capabilities.non_atomic_publication = false;
                NO_CONTINUATIONS_KIND
            }
        };
        FactoryMetadata::continuous_model(kind, &configuration())
            .with_capabilities(capabilities)
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }

    fn declare(&self, request: &DeclareRequest) -> Result<InstanceDeclaration> {
        continuous_model::declare(request)
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let stream: StreamId = serde_json::from_value(request.configuration["stream"].clone())?;
        let settings = continuous_model::Settings {
            stream: stream.clone(),
            capacity: NonZeroUsize::MIN,
            dataset: request.id.to_string(),
            identity: json!({}),
            source_transactions: None,
        };
        self.constructions.fetch_add(1, Ordering::SeqCst);
        Ok(Component::ContinuousModel(Box::new(ClockModel {
            support: self.support,
            model: StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("clock fixture needs processing")?,
                ClockLogic {
                    stream,
                    namespace: request.id.to_string(),
                    context: ContextBinding::default(),
                    schedule_changed: AtomicBool::new(true),
                },
                settings,
            )?,
        }))
        .into())
    }
}

struct ClockModel {
    support: Support,
    model: StatefulContinuousModel<ClockLogic>,
}

#[async_trait]
impl PluginComponent for ClockModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        self.model.descriptor()
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        self.model.configuration()
    }

    fn input_bindings(&mut self) -> Option<&mut dyn PluginInputBindings> {
        self.model.input_bindings()
    }

    fn output_readers(&self) -> OutputReaders {
        let readers = self.model.output_readers();
        if matches!(self.support, Support::SnapshotOnly) {
            readers
                .ports()
                .iter()
                .fold(OutputReaders::new(), |readers, (port, output)| {
                    readers.with_snapshot(
                        port.clone(),
                        output.snapshot().expect("model snapshot").clone(),
                    )
                })
        } else {
            readers
        }
    }

    async fn initialize(&mut self, context: &InitializeContext) -> LifecycleResult {
        self.model.initialize(context).await
    }

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        self.model.start(context).await
    }

    async fn pause(&mut self, context: &PauseContext) -> LifecycleResult {
        self.model.pause(context).await
    }

    async fn resume(&mut self, context: &ResumeContext) -> LifecycleResult {
        self.model.resume(context).await
    }

    async fn stop(&mut self, context: &StopContext) -> LifecycleResult {
        self.model.stop(context).await
    }

    async fn dispose(&mut self, context: &DisposeContext) -> LifecycleResult {
        self.model.dispose(context).await
    }
}

#[async_trait]
impl PluginContinuousModel for ClockModel {
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        self.model.bootstrap_input()
    }

    fn durable_output(&mut self) -> Option<&mut dyn PluginDurableOutput> {
        if matches!(self.support, Support::NoContinuations) {
            None
        } else {
            self.model.durable_output()
        }
    }

    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> Result<()> {
        self.model
            .durable_output()
            .context("model delivery handler")?
            .delivery_completed(outputs)
            .await
    }

    fn continuations(&mut self) -> Option<&mut dyn PluginContinuations> {
        if matches!(self.support, Support::NoContinuations) {
            None
        } else {
            self.model.continuations()
        }
    }

    fn wakeups(&mut self) -> Option<&mut dyn PluginWakeups> {
        self.model.wakeups()
    }

    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.model.transform(input).await
    }
}

struct ClockLogic {
    stream: StreamId,
    namespace: String,
    context: ContextBinding<HostProcessingContext>,
    schedule_changed: AtomicBool,
}

#[async_trait]
impl ContinuousModelLogic for ClockLogic {
    type State = AtomicBool;
    type Prepared = ();
    type Evaluation = ();

    fn bind(&self, context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        Ok(Box::new(self.context.bind(context.clone())?))
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> Result<Arc<Self::State>> {
        self.schedule_changed.store(true, Ordering::Release);
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn prepare(
        &self,
        _input: &ChangeEnvelope,
        _scope: Option<ComponentId>,
        _source: Option<ComponentId>,
        _phase: QueryObservationPhase,
    ) -> Result<()> {
        Ok(())
    }

    async fn evaluate(
        &self,
        _state: &Self::State,
        _prepared: &mut (),
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> Result<()> {
        Ok(())
    }

    fn project(
        &self,
        _input: &ChangeEnvelope,
        _prepared: (),
        _evaluation: (),
        _sequence: u64,
    ) -> Result<Option<ChangeEnvelope>> {
        Ok(None)
    }

    fn take_schedule_change(&self) -> bool {
        self.schedule_changed.swap(false, Ordering::AcqRel)
    }

    async fn next_due(&self, state: &Self::State) -> Result<Option<u64>> {
        Ok((!state.load(Ordering::Acquire)).then_some(DUE))
    }

    async fn due(
        &self,
        state: &Self::State,
        sequence: u64,
        _observations: &Observations,
    ) -> Result<Option<ChangeEnvelope>> {
        let physical_time = self.context.get()?.physical_time().await?;
        if physical_time < DUE || state.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        self.schedule_changed.store(true, Ordering::Release);
        Ok(Some(GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(&self.namespace, "tick"),
                        labels: Arc::from([Arc::from("Tick")]),
                        effective_from: DUE,
                    },
                    properties: ElementPropertyMap::from(json!({"physicalTime": physical_time})),
                },
            },
            self.stream.clone(),
            sequence,
            None,
        )?))
    }
}

pub(super) fn plugin(constructions: Arc<AtomicU64>) -> Result<PluginDefinition> {
    PluginDefinition::new(
        "clock-fixture",
        "1",
        [
            Support::Full,
            Support::SnapshotOnly,
            Support::NoContinuations,
        ]
        .into_iter()
        .map(|support| {
            Arc::new(ClockFactory {
                support,
                constructions: constructions.clone(),
            }) as Arc<dyn Factory>
        })
        .collect(),
        vec![GraphChangeCodec::schema()],
    )
}
