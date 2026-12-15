// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::Context;
use drasi_lib::graph::{
    change_class, plan_for_change, specification_fingerprints, state_rebuild, LiveAnswer,
    UpdateSide,
};
use std::collections::BTreeMap;
use std::time::Duration;

struct IdenticalRecipeFactory {
    inner: TransactionModelFactory,
    descriptor: FactoryDescriptor,
    initial: ComponentSpecification,
}

impl IdenticalRecipeFactory {
    fn new(mut initial: ComponentSpecification) -> TestResult<Self> {
        let inner = TransactionModelFactory::default();
        let mut descriptor = inner.descriptor().clone();
        descriptor.implementation = ImplementationIdentity::try_new(
            "test.continuous-model/identical-transaction-reconstruction",
            "1",
        )?;
        initial.implementation = descriptor.implementation.clone();
        inner.validate(&initial)?;
        Ok(Self {
            inner,
            descriptor,
            initial,
        })
    }
}

#[async_trait]
impl ComponentFactory for IdenticalRecipeFactory {
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        self.inner.declare(context)
    }
    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        self.inner.kind_capabilities()
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn validate(&self, specification: &ComponentSpecification) -> TestResult<()> {
        self.inner.validate(specification)
    }

    fn validate_scope(
        &self,
        graph_id: &str,
        specification: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> TestResult<()> {
        self.inner
            .validate_scope(graph_id, specification, declarations, resources)
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        if context.specification.as_ref() != &self.initial {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "fixture construction requires its exact initial recipe"
            )));
        }
        self.inner.create(context).await
    }
}

struct TestSource {
    descriptor: ComponentDescriptor,
    input: tokio::sync::mpsc::Receiver<ChangeEnvelope>,
    transport: u64,
}
#[async_trait]
impl Component for TestSource {
    /// The test numbers its changes the same way in every process, so a
    /// subscriber that kept its position restarts from it (M1.a).
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::any_output(
            drasi_lib::graph::Capability::RestartableOutput,
        ))
    }
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Source for TestSource {
    async fn next(&mut self) -> TestResult<Option<OutputEnvelope>> {
        let Some(original) = self.input.recv().await else {
            return Ok(None);
        };
        self.transport += 1;
        let change = GraphChangeCodec::decode_changes(&original)?.remove(0);
        let event = drasi_lib::channels::SourceEventWrapper::new(
            id("source"),
            drasi_lib::channels::SourceEvent::Change(change),
            chrono::DateTime::from_timestamp_millis(1000).unwrap(),
            original.system().sequence(),
        );
        let envelope = GraphChangeCodec::encode_source_event(
            Arc::new(event),
            &id("source"),
            stream("source/out"),
            self.transport,
            None,
        )?;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: port("out"),
            envelope,
        }))
    }
}

async fn wait_output(output: &Mutex<Vec<ChangeEnvelope>>, count: usize) -> TestResult<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while output.lock().unwrap().len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .context("expected output did not arrive")?;
    Ok(())
}

async fn draining_replacement() -> TestResult<()> {
    for committed in [false, true] {
        let directory = tempfile::tempdir()?;
        let probe = Arc::new(Probe::default());
        let registry = registry(probe.clone());
        let counts = Arc::new(Counts::default());
        let provider: Arc<dyn IndexProvider> = Arc::new(CountProvider {
            inner: provider(directory.path()),
            counts: counts.clone(),
        });
        let indexes = ResourceId::try_new("indexes")?;
        let models = ResourceId::try_new("continuous-models")?;
        let delivery = ResourceId::try_new("delivery")?;
        let mut codec = EnvelopeCodec::new(size(64 * 1024 * 1024));
        codec.register_schema(GraphChangeCodec::schema())?;
        let store = Arc::new(IndexedEnvelopeStore::try_new(
            provider
                .create_indexes("transactions", &id("delivery"))
                .await?,
            Arc::new(codec),
            "transaction-delivery",
            size(4),
            RetentionPolicy::Backpressure,
        )?);
        let spec = definition().specification(&registry, models.clone(), indexes.clone())?;
        let factory = Arc::new(IdenticalRecipeFactory::new(spec)?);
        let spec = factory.initial.clone();
        // The plan of a change follows from the fingerprints (7.3): the
        // fixture declares none, so DrasiLib's fallback makes every change of
        // its recipe a state change, which resets its state, and an identical
        // recipe is replaced keeping it.
        let plan = |current: &ComponentSpecification, proposed: &ComponentSpecification| {
            let before = specification_fingerprints(factory.as_ref(), current, &[]);
            let after = specification_fingerprints(factory.as_ref(), proposed, &[]);
            plan_for_change(
                change_class(
                    factory.as_ref(),
                    UpdateSide {
                        specification: current,
                        fingerprints: &before,
                        inputs: &[],
                    },
                    UpdateSide {
                        specification: proposed,
                        fingerprints: &after,
                        inputs: &[],
                    },
                ),
                state_rebuild(factory.as_ref(), false),
                &LiveAnswer::Assessed(None),
                &[],
            )
        };
        assert_eq!(
            plan(&spec, &spec),
            ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Preserve,
            }
        );
        let mut changed_configuration = spec.clone();
        let mut changed_definition = definition();
        changed_definition.steps[0].configuration = json!({"add": 3});
        changed_configuration.configuration.insert(
            "transaction".into(),
            ConfigurationValue::Literal(serde_json::to_value(changed_definition)?),
        );
        let mut changed_dependencies = spec.clone();
        changed_dependencies
            .dependencies
            .insert("indexes".into(), vec![delivery.clone()]);
        for changed in [changed_configuration, changed_dependencies] {
            let reset = ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Reset,
            };
            assert_eq!(plan(&spec, &changed), reset);
            assert_eq!(plan(&changed, &spec), reset);
            factory.validate_update_plan(&spec, &changed, reset)?;
        }
        let output = Arc::new(Mutex::new(Vec::new()));
        let (send, receive) = tokio::sync::mpsc::channel(4);
        let mut graph = Graph::builder("transactions")
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "indexes".into(),
            })?
            .provide_resource(
                indexes,
                drasi_lib::graph::QueryIndexProviderResource::handle(
                    ResourcePurpose::StateStore,
                    provider,
                ),
            )?
            .declare_resource(ResourceSpecification {
                id: models.clone(),
                purpose: ResourcePurpose::Component,
                ownership: ResourceOwnership::Borrowed,
                binding: "continuous_models".into(),
            })?
            .provide_resource(
                models,
                ResourceHandle::new(
                    ResourcePurpose::Component,
                    Arc::new(TransactionalContinuousModelRegistryResource(registry)),
                ),
            )?
            .declare_resource(ResourceSpecification {
                id: delivery.clone(),
                purpose: ResourcePurpose::State,
                ownership: ResourceOwnership::Borrowed,
                binding: "delivery".into(),
            })?
            .provide_resource(
                delivery.clone(),
                ResourceHandle::new(
                    ResourcePurpose::State,
                    Arc::new(RetainedStoreResource(store.clone())),
                ),
            )?
            .fixture_source(Box::new(TestSource {
                descriptor: ComponentDescriptor::try_new(
                    id("source"),
                    vec![PortDescriptor::new(
                        port("out"),
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                input: receive,
                transport: 0,
            }))
            .component(fixture_support::component_name(), spec, factory.clone())
            .fixture_reaction(Box::new(Collector {
                descriptor: ComponentDescriptor::try_new(
                    id("collector"),
                    vec![PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                output: output.clone(),
            }))
            .bind_stream(endpoint("source", "out"), stream("source/out"))
            .bind_stream(endpoint("sequence", "out"), stream("sequence/out"))
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint("sequence", "in")),
                Box::new(BoundedPipeConfig { capacity: 4 }),
            )
            .connect(
                EdgeDefinition::new(endpoint("sequence", "out"), endpoint("collector", "in")),
                Box::new(RetainedPipeConfig {
                    resource: delivery,
                    capacity: size(4),
                    durable: true,
                    retention: RetentionPolicy::Backpressure,
                    gap_policy: ReplayGapPolicy::Strict,
                }),
            )
            .build()?;
        let run = graph.run()?;
        let control = run.control();
        let (running, checked) = tokio::join!(run, async {
            let result = async {
                control.start_components(GraphRevision(1), GraphSelection::All).await?;
                let before = control.observed();
                if committed { counts.wait_after_commit.store(true, Ordering::Release); }
                else { counts.wait_before_commit.store(true, Ordering::Release); }
                send.send(input(1, 3).envelope).await?;
                tokio::time::timeout(Duration::from_secs(5), async {
                    if committed { counts.committed.notified().await; }
                    else { counts.committing.notified().await; }
                }).await.context("transaction did not reach the commit barrier")?;
                assert!(output.lock().unwrap().is_empty());
                let stop = control.stop_components(GraphRevision(1), GraphSelection::Exact(vec![id("sequence")]));
                tokio::pin!(stop);
                let mut observed = control.subscribe_observed();
                tokio::select! {
                    result = &mut stop => panic!("stop interrupted an active commit: {result:?}"),
                    state = observed.wait_for(|state| state.components[&id("sequence")].lifecycle == ComponentLifecycle::Quiescing) => { state?; }
                }
                assert!(output.lock().unwrap().is_empty());
                counts.release_commit.notify_one();
                assert_eq!(stop.await?.summary, OperationSummary::Completed);
                wait_output(&output, 1).await?;
                let desired = control.desired_snapshot().select(GraphSelection::Exact(vec![id("sequence")]))?
                    .components.into_iter().find(|node| node.descriptor.id() == &id("sequence")).unwrap();
                let preview = control.preview(
                    control.desired_snapshot().revision,
                    vec![DesiredMutation::ReplaceComponent(desired)],
                ).await?;
                let mut bindings = TopologyBindings::default();
                bindings.factories.register(factory.clone())?;
                let replaced = control.reconcile(preview, bindings).await?;
                anyhow::ensure!(replaced.committed && replaced.failures.is_empty(), "replacement failed: {replaced:?}");
                control.start_components(control.desired_snapshot().revision, GraphSelection::Exact(vec![id("sequence")])).await?;
                let after = control.observed();
                assert_ne!(before.components[&id("sequence")].generation, after.components[&id("sequence")].generation);
                for name in ["source", "collector"] {
                    assert_eq!(before.components[&id(name)].generation, after.components[&id(name)].generation);
                }
                wait_output(&output, 1).await.with_context(|| format!(
                    "first output after replacement (committed={committed}), observed={:?}, calls={:?}",
                    control.observed(), probe.trace.lock().unwrap()
                ))?;
                send.send(input(2, 3).envelope).await?;
                wait_output(&output, 2).await.context("second input after replacement")?;
                let received = output.lock().unwrap();
                assert_eq!(received.len(), 2);
                for (offset, envelope) in received.iter().enumerate() {
                    assert_eq!(values(envelope, "first_count"), [offset as i64 + 1]);
                    assert_eq!(values(envelope, "second_count"), [offset as i64 + 1]);
                    assert_eq!(values(envelope, "value"), [20]);
                }
                assert_eq!(probe.trace.lock().unwrap().len(), 4, "the drained input is not recomputed after replacement");
                assert_eq!(probe.standalone_calls.load(Ordering::Acquire), 0);
                Ok::<_, anyhow::Error>(())
            }.await;
            control.cancel();
            result
        });
        graph.dispose().await?;
        store.shutdown().await?;
        checked?;
        assert!(
            matches!(running, Ok(()) | Err(GraphError::Cancelled)),
            "{running:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn live_replacement_waits_for_commit_and_preserves_transaction_state_current_thread(
) -> TestResult<()> {
    tokio::time::timeout(Duration::from_secs(30), draining_replacement()).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_replacement_waits_for_commit_and_preserves_transaction_state_multi_thread(
) -> TestResult<()> {
    tokio::time::timeout(Duration::from_secs(30), draining_replacement()).await?
}
