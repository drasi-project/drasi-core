// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{PluginComponent, PluginContinuousModel};

use crate::config::ArithmeticConfig;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ChangeEnvelope, ComponentDescriptor, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, InputEnvelope, OutputEnvelope, PortId, Schema,
};
use drasi_plugin_sdk::types::models::{Element, ElementValue, SourceChange};
use drasi_plugin_sdk::{HostTransactionContext, TransactionalComponent};
use std::{collections::BTreeSet, sync::Arc};

pub(super) struct ContinuousArithmetic {
    descriptor: ComponentDescriptor,
    configuration: ArithmeticConfig,
    /// The output's construction scope and graph.
    scope: (String, String),
    /// The output's identity, with the incarnation the graph assigned this
    /// object at its first start.
    identity: Option<GraphProducerIdentity>,
    sequence: u64,
    running: bool,
}
impl ContinuousArithmetic {
    /// `scope` is the request's construction scope: the output's identity
    /// names the instance and graph that construct it.
    pub(super) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
        scope: Option<&drasi_plugin_sdk::wire::Scope>,
    ) -> anyhow::Result<Self> {
        let configuration = ArithmeticConfig::parse(configuration)?;
        let scope = (
            scope
                .map_or("volatile", |scope| scope.instance_id.as_str())
                .to_owned(),
            scope
                .map_or("volatile", |scope| scope.graph_id.as_str())
                .to_owned(),
        );
        Ok(Self {
            descriptor,
            configuration,
            scope,
            identity: None,
            sequence: 0,
            running: false,
        })
    }
    fn calculate(&self, element: &mut Element, batches: i64) -> anyhow::Result<i64> {
        let properties = match element {
            Element::Node { properties, .. } | Element::Relation { properties, .. } => properties,
        };
        let Some(ElementValue::Integer(value)) = properties.get(&self.configuration.field) else {
            anyhow::bail!(
                "arithmetic property {} must be an integer",
                self.configuration.field
            );
        };
        let value = value
            .checked_add(self.configuration.add)
            .and_then(|value| value.checked_mul(self.configuration.multiply))
            .ok_or_else(|| anyhow::anyhow!("arithmetic result overflows i64"))?;
        properties.insert(&self.configuration.field, ElementValue::Integer(value));
        properties.insert(
            &self.configuration.counter_property,
            ElementValue::Integer(batches),
        );
        Ok(value)
    }
    /// Applies the calculation to an update. A removed field has no value to
    /// calculate from, so its removal passes through unchanged.
    fn calculate_update(
        &self,
        element: &mut Element,
        removed_properties: &mut BTreeSet<String>,
        batches: i64,
    ) -> anyhow::Result<Option<i64>> {
        if removed_properties.contains(&self.configuration.field) {
            return Ok(None);
        }
        let value = self.calculate(element, batches)?;
        removed_properties.remove(&self.configuration.counter_property);
        Ok(Some(value))
    }
}
#[async_trait]
impl PluginComponent for ContinuousArithmetic {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if self.running {
            return Err(anyhow::anyhow!("Continuous Arithmetic already started").into());
        }
        // The object keeps the incarnation of its first start.
        if self.identity.is_none() {
            self.identity = Some(GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                ctx.output_incarnation(&PortId::output())?,
            )?);
        }
        self.running = true;
        Ok(())
    }
    // Transformation is driven by the host; there are no independent workers.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}
#[async_trait]
impl PluginContinuousModel for ContinuousArithmetic {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            self.running && input.port == PortId::input(),
            "arithmetic requires a running input port"
        );
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("arithmetic sequence exhausted"))?;
        let batches = i64::try_from(sequence)?;
        let mut changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        for change in &mut changes {
            match change {
                SourceChange::Insert { element } | SourceChange::Replace { element } => {
                    self.calculate(element, batches)?;
                }
                SourceChange::Update {
                    element,
                    removed_properties,
                } => {
                    self.calculate_update(element, removed_properties, batches)?;
                }
                SourceChange::Delete { .. } => {}
                SourceChange::Future { .. } => {
                    anyhow::bail!("arithmetic does not process query scheduling control")
                }
            }
        }
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            self.configuration.stream.clone(),
            sequence,
        )?;
        let identity = self
            .identity
            .as_ref()
            .context("the output has no incarnation before it starts")?;
        GraphProducerProgress::annotate(&mut envelope, identity, sequence)?;
        self.sequence = sequence;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::output(),
            envelope,
        }])
    }
}
#[async_trait]
impl TransactionalComponent for ContinuousArithmetic {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    fn transaction_output_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &HostTransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope> {
        anyhow::ensure!(
            !self.running,
            "transaction participant must not be independently activated"
        );
        let previous = match context.get("batches").await? {
            None => 0,
            Some(ElementValue::Integer(value)) if value >= 0 => value,
            _ => anyhow::bail!("invalid persisted arithmetic batch counter"),
        };
        let batches = previous
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("arithmetic batch counter exhausted"))?;
        context
            .put("batches", ElementValue::Integer(batches))
            .await?;
        let mut changes = GraphChangeCodec::decode_changes(&input)?;
        let mut last_value = None;
        for change in &mut changes {
            match change {
                SourceChange::Insert { element } | SourceChange::Replace { element } => {
                    context.put_element(element).await?;
                    last_value = Some(self.calculate(element, batches)?);
                }
                SourceChange::Update {
                    element,
                    removed_properties,
                } => {
                    if let Some(previous) = context.get_element(element.reference()).await? {
                        anyhow::ensure!(
                            std::mem::discriminant(element)
                                == std::mem::discriminant(previous.as_ref()),
                            "arithmetic update changed the element type"
                        );
                        element
                            .merge_missing_properties_except(previous.as_ref(), removed_properties);
                    }
                    context.put_element(element).await?;
                    if let Some(value) =
                        self.calculate_update(element, removed_properties, batches)?
                    {
                        last_value = Some(value);
                    }
                }
                SourceChange::Delete { metadata } => {
                    context.remove_element(&metadata.reference).await?;
                }
                SourceChange::Future { .. } => {
                    anyhow::bail!("arithmetic does not process query scheduling control")
                }
            }
        }
        match last_value {
            Some(value) => {
                context
                    .put("last_value", ElementValue::Integer(value))
                    .await?
            }
            None => context.remove("last_value").await?,
        }
        let output = GraphChangeCodec::encode_changes(
            &changes,
            self.configuration.stream.clone(),
            input.system().sequence(),
            input.system().timestamp(),
        )?;
        context.derive(&input, output.changes().clone()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::ComponentId;
    use drasi_plugin_sdk::types::models::{ElementMetadata, ElementPropertyMap, ElementReference};
    use drasi_plugin_sdk::Factory;

    fn subject() -> ContinuousArithmetic {
        let descriptor = crate::ContinuousArithmeticFactory
            .metadata()
            .descriptor(ComponentId::try_new("6cb6262b-fc60-423f-9659-12125cb0d388").unwrap())
            .unwrap();
        ContinuousArithmetic::new(
            descriptor,
            serde_json::json!({"stream": "out/arithmetic", "add": 1, "multiply": 2}),
            None,
        )
        .unwrap()
    }

    fn node(properties: &[(&str, ElementValue)]) -> Element {
        let mut map = ElementPropertyMap::new();
        for (name, value) in properties {
            map.insert(name, value.clone());
        }
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", "one"),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 1,
            },
            properties: map,
        }
    }

    #[test]
    fn calculating_an_update_that_sets_the_counter_drops_its_removal() {
        let mut element = node(&[("value", ElementValue::Integer(3))]);
        let mut removed = BTreeSet::from(["batch_count".to_string(), "other".to_string()]);
        let value = subject()
            .calculate_update(&mut element, &mut removed, 7)
            .unwrap();
        assert_eq!(value, Some(8));
        assert_eq!(element.get_property("value"), &ElementValue::Integer(8));
        assert_eq!(
            element.get_property("batch_count"),
            &ElementValue::Integer(7)
        );
        assert_eq!(removed, BTreeSet::from(["other".to_string()]));
        assert!(SourceChange::Update {
            element,
            removed_properties: removed
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn removing_the_calculated_field_passes_the_removal_through_unchanged() {
        let mut element = node(&[("other", ElementValue::Null)]);
        let mut removed = BTreeSet::from(["value".to_string()]);
        let value = subject()
            .calculate_update(&mut element, &mut removed, 7)
            .unwrap();
        assert_eq!(value, None);
        assert_eq!(removed, BTreeSet::from(["value".to_string()]));
        assert!(!element.properties().contains_key("batch_count"));
        assert!(!element.properties().contains_key("value"));
    }

    #[test]
    fn configuration_keys_are_camel_case() -> anyhow::Result<()> {
        drasi_plugin_sdk::config::ensure_camel_case(&crate::config::definition().published())?;
        let parsed: ArithmeticConfig = serde_json::from_value(
            serde_json::json!({"stream": "out/arithmetic", "counterProperty": "n"}),
        )?;
        assert_eq!(parsed.counter_property, "n");
        assert!(serde_json::from_value::<ArithmeticConfig>(
            serde_json::json!({"stream": "out/arithmetic", "counter_property": "n"})
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn the_model_declares_only_a_volatile_output_and_every_setting_is_state() {
        use drasi_plugin_sdk::contracts::{
            Capability, Claim, FingerprintChange, IdentityGrade, PortId,
        };
        use drasi_plugin_sdk::testing::{claim_sets, KindDeclarations};
        let declarations = KindDeclarations::new(&crate::ContinuousArithmeticFactory);
        let base = serde_json::json!({"stream": "a/out", "add": 1});
        assert_eq!(
            claim_sets(&declarations.declare(base.clone(), &[])),
            (
                [Claim::output(
                    Capability::OutputIdentity(IdentityGrade::Volatile),
                    PortId::output()
                )]
                .into(),
                Default::default()
            )
        );
        for (setting, value, expected) in [
            ("add", serde_json::json!(2), FingerprintChange::State),
            ("multiply", serde_json::json!(3), FingerprintChange::State),
            (
                "field",
                serde_json::json!("other"),
                FingerprintChange::State,
            ),
            (
                "counterProperty",
                serde_json::json!("n"),
                FingerprintChange::State,
            ),
            (
                "stream",
                serde_json::json!("b/out"),
                FingerprintChange::None,
            ),
        ] {
            let mut changed = base.clone();
            changed[setting] = value;
            assert_eq!(
                declarations.change(base.clone(), changed, &[]),
                expected,
                "{setting}"
            );
        }
        for (configuration, field) in [
            (serde_json::json!({"stream": "a/out", "field": ""}), "field"),
            (
                serde_json::json!({"stream": "a/out", "field": "v", "counterProperty": "v"}),
                "counterProperty",
            ),
        ] {
            assert_eq!(
                declarations.refusal(configuration, &[]).field.as_deref(),
                Some(field)
            );
        }
    }

    struct Probe;

    /// The same component in two graphs numbers two outputs: its identity
    /// names the instance and graph of the request, not a fixed scope.
    #[tokio::test(flavor = "current_thread")]
    async fn the_same_component_in_two_graphs_has_two_identities() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use drasi_plugin_sdk::testing::contexts;
        let incarnations = contexts::incarnations();
        let mut identities = Vec::new();
        for graph in ["first-graph", "second-graph"] {
            let request = drasi_plugin_sdk::wire::Scope {
                instance_id: "instance".into(),
                graph_id: graph.into(),
                generation: 1,
            };
            let mut model = ContinuousArithmetic::new(
                subject().descriptor.clone(),
                serde_json::json!({"stream": "out/arithmetic"}),
                Some(&request),
            )?;
            model
                .start(
                    &mut StartContext::new(contexts::scope("start"), None)
                        .with_output_incarnations(incarnations.clone()),
                )
                .await?;
            let outputs = model
                .transform(drasi_plugin_sdk::testing::ModelProbe::input(&Probe, 1)?)
                .await?;
            let progress = GraphProducerProgress::from_envelope(&outputs[0].envelope)?
                .context("the output carries the model's identity")?;
            assert_eq!(progress.identity().graph_id(), graph);
            identities.push(progress.identity().clone());
        }
        assert_ne!(identities[0], identities[1]);
        Ok(())
    }

    impl drasi_plugin_sdk::testing::ModelProbe for Probe {
        fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> {
            let value = i64::try_from(sequence)?;
            Ok(InputEnvelope::new(
                PortId::input(),
                GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: node(&[("value", ElementValue::Integer(value))]),
                    },
                    drasi_plugin_sdk::contracts::StreamId::try_new("source/out")?,
                    sequence,
                    None,
                )?,
            ))
        }
        fn check_outputs(&self, sequence: u64, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
            let [output] = outputs else {
                anyhow::bail!("one output per input");
            };
            let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
            let value = i64::try_from(sequence)?;
            anyhow::ensure!(
                matches!(&changes[..], [SourceChange::Insert { element }]
                    if element.get_property("value") == &ElementValue::Integer((value + 1) * 2)),
                "the output carries (value + add) * multiply"
            );
            Ok(())
        }
    }

    async fn conformance() -> anyhow::Result<()> {
        let suite = drasi_plugin_sdk::testing::ContinuousModelConformance::new(
            &crate::ContinuousArithmeticFactory,
            "6cb6262b-fc60-423f-9659-12125cb0d388",
            Vec::new(),
        )?;
        let base = serde_json::json!({"stream": "out/arithmetic", "add": 1, "multiply": 2});
        suite.lifecycle(base.clone(), &Probe).await?;
        suite.cancelled_start(base.clone(), &Probe).await?;
        suite.unknown_port(base.clone(), &Probe).await?;
        suite.dispose_matrix(base.clone()).await?;
        suite.erase(base.clone()).await?;
        suite.configuration_round_trip(&[
            base.clone(),
            serde_json::json!({"stream": "out/arithmetic", "counterProperty": "n"}),
        ])?;
        suite.change_matrix(
            &base,
            &[
                (
                    serde_json::json!({"stream": "out/arithmetic", "add": 2, "multiply": 2}),
                    Some(drasi_plugin_sdk::contracts::FingerprintChange::State),
                ),
                (
                    serde_json::json!({"stream": "out/arithmetic", "field": ""}),
                    None,
                ),
            ],
        )?;
        suite.transactional(base, &Probe).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn conformance_current_thread() -> anyhow::Result<()> {
        conformance().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn conformance_multi_thread() -> anyhow::Result<()> {
        conformance().await
    }
}
