// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A volatile one-shot model for generic clock and output-frontier tests.

use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, Ordering},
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
        ChangeEnvelope, ComponentId, GraphChangeCodec, InstanceDeclaration, StreamId,
    },
    types::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    wire::{CreateRequest, DeclareRequest},
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostProcessingContext,
    PluginDefinition, ServiceBindings,
};
use serde_json::json;

pub(super) const DUE: u64 = 2000;
const KIND: &str = "fixture.continuous-model/clock";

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

struct ClockFactory;

impl Factory for ClockFactory {
    fn configuration(&self) -> Schema {
        configuration()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(KIND, &configuration())
            .with_capabilities(continuous_model::capabilities(false))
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
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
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
            )?))
            .into(),
        )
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

pub(super) fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        "clock-fixture",
        "1",
        vec![Arc::new(ClockFactory)],
        vec![GraphChangeCodec::schema()],
    )
}
