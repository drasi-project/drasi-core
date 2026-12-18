// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The keyed total (`drasi.continuous-model/test-keyed-total`): a stateful continuous model on the
//! SDK's runtime. It keeps the latest image of every input element and, per
//! value of the `groupBy` property, the sum of the `sum` property times
//! `scale` and the number of elements. It publishes one node per group whose
//! ID is the group, with `group`, `total` and `count`; a group appears with
//! its first element and goes with its last.
//!
//! An input update of an element it does not hold counts as an insert and a
//! delete of one it does not hold changes nothing, so a total that starts
//! empty part-way through its input stays consistent with what it read.
//!
//! Its state is durable on a durable store and volatile on a memory store.
//! Updates are planned per setting:
//!
//! | Setting | Plan |
//! |---|---|
//! | `label` | in place, state preserved (later outputs carry the new label) |
//! | `tag` | recreated, state preserved |
//! | `groupBy`, `sum`, `scale` | recreated, state rebuilt from the input (rebootstrap) when `bootstrap` is set, else reset |
//! | inputs | recreated as for `groupBy` |

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::definition::{DerivedSetting, RecordNamespace};
use drasi_plugin_sdk::contracts::sync::RwLockExt;
use drasi_plugin_sdk::contracts::{
    ChangeClass, ChangeEnvelope, ComponentId, ComponentUpdateData, ComponentUpdateMode,
    ComponentUpdatePlan, ConfigurationRefusal, GraphChangeCodec, InstanceDeclaration, StreamId,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{
    config::{Field, Schema, ValueType},
    continuous_model::{
        self, derive_output, ContinuousModelLogic, ContinuousModelUpdates, HostState, ModelState,
        Observations, QueryObservationPhase, StatefulContinuousModel,
    },
    update_planning::{self, inputs_changed},
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    Capabilities, Component, ControlSender, CreatedComponent, Factory, FactoryMetadata,
    HostProcessingContext, ServiceBindings,
};
use serde::{Deserialize, Serialize};

/// The continuous model's factory kind.
pub const TEST_KEYED_TOTAL_KIND: &str = "drasi.continuous-model/test-keyed-total";

/// Each group's total and element count.
const GROUPS: &str = "keyed-total/groups";

fn own_fields() -> [Field; 6] {
    use ValueType::*;
    [
        Field::new("stream", String, true, "The output stream.").derived(DerivedSetting::Stream),
        Field::new("groupBy", String, true, "The input property whose value names an element's group. A change rebuilds or resets the state."),
        Field::new("sum", String, true, "The integer input property summed per group. A change rebuilds or resets the state."),
        Field::new("scale", Integer, true, "Multiplies every summed value. A change rebuilds or resets the state.").minimum(i64::MIN).maximum(i64::MAX as u64),
        Field::new("label", String, true, "The label of every output node. A change applies in place to later outputs.").change(ChangeClass::Live),
        Field::new("tag", String, false, "Free text that does not affect results. A change recreates the continuous model and keeps its state.").default("").change(ChangeClass::Runtime),
    ]
}

pub(crate) fn definition() -> Schema {
    Schema::new(
        own_fields()
            .into_iter()
            .chain(continuous_model::configuration_fields(
                continuous_model::OutputRetention::default(),
            )),
    )
}

/// The continuous model's own settings; the runtime parses its shared options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyedTotalConfig {
    /// The output stream.
    pub stream: StreamId,
    /// The grouping property.
    pub group_by: String,
    /// The summed property.
    pub sum: String,
    /// The multiplier.
    pub scale: i64,
    /// The output label.
    pub label: String,
    /// Free text.
    #[serde(default)]
    pub tag: String,
}

impl KeyedTotalConfig {
    fn parse(configuration: &serde_json::Value) -> Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("the keyed total's configuration must be an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        let config: Self = serde_json::from_value(serde_json::Value::Object(fields))?;
        ConfigurationRefusal::ensure(!config.label.is_empty(), "label", "label must not be empty")?;
        Ok(config)
    }

    /// The settings the state is built from.
    fn identity(&self) -> serde_json::Value {
        serde_json::json!({"groupBy": self.group_by, "sum": self.sum, "scale": self.scale})
    }
}

fn plan(request: &UpdateRequest) -> Result<ComponentUpdatePlan> {
    let (current, proposed) = update_planning::configurations(request, KeyedTotalConfig::parse)?;
    anyhow::ensure!(
        current.stream == proposed.stream,
        "the keyed total's stream cannot change"
    );
    let results = current.identity() == proposed.identity() && !inputs_changed(request);
    if !results {
        return continuous_model::update_plan(request, false);
    }
    // The shared rules hold for any change; then the continuous model's own.
    let plan = continuous_model::update_plan(request, true)?;
    Ok(if current.tag == proposed.tag {
        plan
    } else {
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Preserve,
        }
    })
}

/// One group's total and element count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
struct Total {
    total: i64,
    count: u64,
}

struct KeyedTotalLogic {
    config: RwLock<KeyedTotalConfig>,
    namespace: String,
    state: HostState,
}

impl KeyedTotalLogic {
    fn config(&self) -> Result<KeyedTotalConfig> {
        Ok(self
            .config
            .read_checked("keyed total configuration")?
            .clone())
    }

    fn output(&self, config: &KeyedTotalConfig, group: &str, total: Total, time: u64) -> Element {
        let mut properties = ElementPropertyMap::new();
        properties.insert("group", ElementValue::String(Arc::from(group)));
        properties.insert("total", ElementValue::Integer(total.total));
        properties.insert(
            "count",
            ElementValue::Integer(i64::try_from(total.count).unwrap_or(i64::MAX)),
        );
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(&self.namespace, group),
                labels: Arc::from([Arc::from(config.label.as_str())]),
                effective_from: time,
            },
            properties,
        }
    }
}

/// An element's group and summed value, when it has both.
fn contribution(config: &KeyedTotalConfig, element: &Element) -> Option<(String, i64)> {
    let properties = element.properties();
    let group = match properties.get(&config.group_by)? {
        ElementValue::String(group) => group.to_string(),
        ElementValue::Integer(group) => group.to_string(),
        _ => return None,
    };
    let ElementValue::Integer(value) = properties.get(&config.sum)? else {
        return None;
    };
    Some((group, value.saturating_mul(config.scale)))
}

#[async_trait]
impl ContinuousModelLogic for KeyedTotalLogic {
    type State = ();
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        self.state.bind(context)
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> Result<Arc<()>> {
        Ok(Arc::new(()))
    }

    fn prepare(
        &self,
        input: &ChangeEnvelope,
        _scope: Option<ComponentId>,
        _source: Option<ComponentId>,
        _phase: QueryObservationPhase,
    ) -> Result<Vec<SourceChange>> {
        Ok(GraphChangeCodec::decode_changes(input)?)
    }

    async fn evaluate(
        &self,
        _state: &(),
        changes: &mut Vec<SourceChange>,
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> Result<Vec<SourceChange>> {
        let config = self.config()?;
        let inputs = continuous_model::apply_inputs(&self.state, changes).await?;
        // Each touched group before the batch and after it, in first-touch order.
        let mut touched: Vec<String> = Vec::new();
        let mut before: BTreeMap<String, Option<Total>> = BTreeMap::new();
        let mut after: BTreeMap<String, Total> = BTreeMap::new();
        let mut time = 0;
        for input in &inputs {
            time = time.max(input.effective_from);
            let old = input
                .previous
                .as_ref()
                .and_then(|element| contribution(&config, element));
            let new = input
                .current
                .as_ref()
                .and_then(|element| contribution(&config, element));
            for (group, value, sign) in old
                .into_iter()
                .map(|(group, value)| (group, value, -1i64))
                .chain(new.into_iter().map(|(group, value)| (group, value, 1)))
            {
                if !after.contains_key(&group) {
                    let stored: Option<Total> =
                        continuous_model::get_value(&self.state, GROUPS, &group).await?;
                    before.insert(group.clone(), stored);
                    after.insert(group.clone(), stored.unwrap_or_default());
                    touched.push(group.clone());
                }
                let total = after.get_mut(&group).context("touched group")?;
                total.total = total.total.saturating_add(value.saturating_mul(sign));
                total.count = if sign > 0 {
                    total.count + 1
                } else {
                    total
                        .count
                        .checked_sub(1)
                        .context("a group lost an element it did not count")?
                };
            }
        }
        let mut output = Vec::new();
        for group in touched {
            let previous = before.get(&group).copied().flatten();
            let current = after.get(&group).copied().unwrap_or_default();
            if current.count == 0 {
                self.state.delete_value(GROUPS, &group).await?;
                if previous.is_some() {
                    output.push(SourceChange::Delete {
                        metadata: self
                            .output(&config, &group, current, time)
                            .metadata()
                            .clone(),
                    });
                }
                continue;
            }
            continuous_model::set_value(&self.state, GROUPS, &group, &current).await?;
            match previous {
                None => output.push(SourceChange::Insert {
                    element: self.output(&config, &group, current, time),
                }),
                Some(previous) if previous != current => output.push(SourceChange::Replace {
                    element: self.output(&config, &group, current, time),
                }),
                Some(_) => {}
            }
        }
        Ok(output)
    }

    fn project(
        &self,
        input: &ChangeEnvelope,
        _changes: Vec<SourceChange>,
        output: Vec<SourceChange>,
        sequence: u64,
    ) -> Result<Option<ChangeEnvelope>> {
        let stream = self.config()?.stream;
        derive_output(input, &output, &stream, sequence)
    }

    fn updates(&self) -> Option<&dyn ContinuousModelUpdates<Self::State>> {
        Some(self)
    }
}

impl ContinuousModelUpdates<()> for KeyedTotalLogic {
    fn plan_update(
        &self,
        _state: Option<&()>,
        request: &UpdateRequest,
    ) -> Result<ComponentUpdatePlan> {
        plan(request)
    }

    fn apply_update(&self, request: &ApplyUpdateRequest) -> Result<NonZeroUsize> {
        let proposed = KeyedTotalConfig::parse(&request.request.proposed.configuration)?;
        let capacity = continuous_model::output_capacity(&request.request.proposed)?;
        *self.config.write_checked("keyed total configuration")? = proposed;
        Ok(capacity)
    }
}

/// Creates [`TEST_KEYED_TOTAL_KIND`] continuous models.
pub struct ContinuousKeyedTotalFactory;

impl Factory for ContinuousKeyedTotalFactory {
    fn declare(&self, request: &DeclareRequest) -> anyhow::Result<InstanceDeclaration> {
        KeyedTotalConfig::parse(&request.request.configuration)?;
        continuous_model::declare(request)
    }

    fn configuration(&self) -> Schema {
        definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(TEST_KEYED_TOTAL_KIND, &definition())
            .with_capabilities(Capabilities {
                update_modes: vec![ComponentUpdateMode::InPlace],
                ..continuous_model::capabilities(true)
            })
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        // A recreation that keeps the state needs no fresh start; any other
        // must match the configured startup.
        if request
            .update_directive
            .as_ref()
            .is_none_or(|directive| directive.plan.data != ComponentUpdateData::Preserve)
        {
            continuous_model::validate_reconstruction(request)?;
        }
        let config = KeyedTotalConfig::parse(&request.configuration)?;
        let settings = continuous_model::Settings {
            stream: config.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            identity: config.identity(),
            source_transactions: None,
        };
        let logic = KeyedTotalLogic {
            namespace: request.id.to_string(),
            config: RwLock::new(config),
            state: HostState::default(),
        };
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("the keyed total requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
