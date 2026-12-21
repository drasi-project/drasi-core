// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{load, FileStore, OwnedFile, Provider};
use async_trait::async_trait;
use drasi_lib::{graph::*, management::*, DrasiLib};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Notify};

struct DataFile {
    path: PathBuf,
    writes: Mutex<()>,
}

impl DataFile {
    fn new(path: PathBuf) -> anyhow::Result<Arc<Self>> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        std::fs::write(&path, "0")?;
        Ok(Arc::new(Self {
            path,
            writes: Mutex::new(()),
        }))
    }

    fn value(&self) -> anyhow::Result<i64> {
        Ok(serde_json::from_slice(&std::fs::read(&self.path)?)?)
    }

    /// Erases the counter's state: it starts from none.
    fn erase(&self) -> anyhow::Result<()> {
        let _lock = self.writes.lock().expect("managed update fixture");
        std::fs::write(&self.path, "0")?;
        Ok(())
    }

    fn add(&self, value: i64) -> anyhow::Result<i64> {
        use std::io::Write;
        let _lock = self.writes.lock().expect("managed update fixture");
        let next = self.value()? + value;
        let staging = self.path.with_extension("processing-next");
        let mut file = std::fs::File::create(&staging)?;
        write!(file, "{next}")?;
        file.sync_all()?;
        std::fs::rename(staging, &self.path)?;
        Ok(next)
    }
}

impl Drop for DataFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("processing-next"));
    }
}

#[derive(Debug, Clone)]
struct Event {
    hook: &'static str,
    generation: ComponentGeneration,
    factor: i64,
    operation: Option<String>,
}

struct Factory {
    descriptor: FactoryDescriptor,
    /// The class of every change of its configuration, by the fingerprints
    /// it declares.
    change: FingerprintChange,
    /// The boundary its live object assesses a change at; `None` has no
    /// opinion.
    live: Option<UpdateBoundary>,
    events: Mutex<Vec<Event>>,
    /// The reason and intent of each disposal.
    disposals: Mutex<Vec<(DisposeReason, StateIntent)>>,
    input: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<i64>>>,
    output: mpsc::UnboundedSender<i64>,
    data: Arc<DataFile>,
    core: Mutex<Weak<DrasiLib>>,
    gate: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl Factory {
    fn new(
        change: FingerprintChange,
        live: Option<UpdateBoundary>,
        data: Arc<DataFile>,
    ) -> (
        Arc<Self>,
        mpsc::UnboundedSender<i64>,
        mpsc::UnboundedReceiver<i64>,
    ) {
        let (input, receiver) = mpsc::unbounded_channel();
        let (output, results) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                descriptor: FactoryDescriptor {
                    implementation: ImplementationIdentity::try_new(
                        "fixture.service/owned-updates",
                        "1",
                    )
                    .expect("managed update fixture"),
                    role: ComponentRole::Service,
                    configuration_version: 1,
                    configuration: ConfigurationSchema {
                        fields: BTreeMap::new(),
                        allow_additional: true,
                    },
                    dependencies: BTreeMap::new(),
                },
                change,
                live,
                events: Mutex::new(Vec::new()),
                disposals: Mutex::new(Vec::new()),
                input: Arc::new(tokio::sync::Mutex::new(receiver)),
                output,
                data,
                core: Mutex::new(Weak::new()),
                gate: AtomicBool::new(false),
                entered: Notify::new(),
                release: Notify::new(),
            }),
            input,
            results,
        )
    }

    fn record(
        &self,
        hook: &'static str,
        generation: ComponentGeneration,
        factor: i64,
        operation: Option<String>,
    ) {
        self.events
            .lock()
            .expect("managed update fixture")
            .push(Event {
                hook,
                generation,
                factor,
                operation,
            });
    }

    fn hooks(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .expect("managed update fixture")
            .iter()
            .map(|event| event.hook)
            .collect()
    }

    fn assert_accepted(&self, id: &ComponentId, operation: &str) {
        let core = self.core.lock().expect("managed update fixture").upgrade();
        let record = match core {
            Some(core) => core.configuration().expect("managed update fixture"),
            None => load(&self.data.path.with_extension("yaml"))
                .expect("managed update fixture")
                .current(),
        };
        assert!(record
            .pending_updates
            .iter()
            .any(|update| &update.component_id == id && update.operation_id == operation));
    }

    async fn pause_update(&self) {
        if self.gate.load(Ordering::Acquire) {
            self.entered.notify_one();
            self.release.notified().await;
        }
    }
}

struct RegisteredFactory(Arc<Factory>);

#[async_trait]
impl ComponentFactory for RegisteredFactory {
    /// The fixture's fingerprints say what a change of its `factor` is.
    fn declare(
        &self,
        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        let factor = serde_json::to_value(context.configuration)?;
        let (state, runtime) = match self.0.change {
            FingerprintChange::None => (serde_json::Value::Null, serde_json::Value::Null),
            FingerprintChange::Runtime => (serde_json::Value::Null, factor),
            FingerprintChange::State => (factor.clone(), factor),
        };
        Ok(drasi_lib::graph::InstanceDeclaration::undeclared()
            .with_fingerprints(Fingerprints::of(1, &state, &runtime)))
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0.descriptor
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: drasi_lib::graph::ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = configuration
            .literal()
            .ok_or_else(|| anyhow::anyhow!("fixture takes literal configuration"))?;
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, vec![])?,
            role: ComponentRole::Service,
            completion: None,
            implementation: self.0.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::from([(
                Arc::from("factor"),
                ConfigurationValue::Literal(configuration["factor"].clone()),
            )]),
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(specification.configuration.get("factor"),
            Some(ConfigurationValue::Literal(value)) if value.as_i64().is_some_and(|value| value > 0)),
            "factor must be a positive integer"
        );
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let factor = context.configuration()["factor"]
            .as_i64()
            .expect("managed update fixture");
        let operation = context
            .update_directive()
            .map(|update| update.operation_id.to_string());
        if let Some(operation) = &operation {
            self.0.assert_accepted(&context.component_id, operation);
            assert_eq!(
                context
                    .update_directive()
                    .expect("managed update fixture")
                    .plan
                    .mode,
                ComponentUpdateMode::Recreate
            );
        }
        self.0
            .record("create", context.generation, factor, operation);
        if context.update_directive().is_some() {
            self.0.pause_update().await;
        }
        Ok(ConstructedComponent::service(Box::new(Counter {
            descriptor: context.specification.descriptor.clone(),
            generation: context.generation,
            factor,
            factory: self.0.clone(),
        })))
    }
}

struct Counter {
    descriptor: ComponentDescriptor,
    generation: ComponentGeneration,
    factor: i64,
    factory: Arc<Factory>,
}

impl Counter {
    fn record(&self, hook: &'static str) {
        self.factory
            .record(hook, self.generation, self.factor, None);
    }
}

#[async_trait]
impl Component for Counter {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({"factor": self.factor}))
    }
    async fn initialize(
        &mut self,
        _context: &drasi_lib::graph::InitializeContext,
    ) -> anyhow::Result<()> {
        self.record("initialize");
        Ok(())
    }
    async fn start(&mut self, _context: &drasi_lib::graph::StartContext) -> anyhow::Result<()> {
        self.record("start");
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::graph::StopContext) -> anyhow::Result<()> {
        self.record("stop");
        Ok(())
    }
    /// The counter's total is state it owns, kept by component ID: an
    /// erasing disposal erases it.
    async fn dispose(&mut self, context: &drasi_lib::graph::DisposeContext) -> anyhow::Result<()> {
        self.record("dispose");
        self.factory
            .disposals
            .lock()
            .expect("managed update fixture")
            .push((context.reason(), context.intent()));
        if context.erases_owned_state() {
            self.factory.data.erase()?;
        }
        Ok(())
    }
    async fn pause(&mut self, _context: &drasi_lib::graph::PauseContext) -> anyhow::Result<()> {
        self.record("pause");
        Ok(())
    }
    async fn resume(&mut self, _context: &drasi_lib::graph::ResumeContext) -> anyhow::Result<()> {
        self.record("resume");
        Ok(())
    }
    fn management(&self) -> Option<&dyn drasi_lib::graph::ComponentManagement> {
        Some(self)
    }
    fn management_mut(&mut self) -> Option<&mut dyn drasi_lib::graph::ComponentManagement> {
        Some(self)
    }
}

/// The running counter's assessment: every change at the fixture's
/// boundary.
struct LiveBoundary(Option<UpdateBoundary>);

impl LiveBoundary {
    fn answer(
        &self,
        _current: &ComponentSpecification,
        _proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(self
            .0
            .map(|boundary| Assessment::supported(boundary, ComponentUpdateData::Preserve)))
    }
}

impl LiveAssessor for LiveBoundary {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<LiveAnswer> {
        Ok(LiveAnswer::Assessed(self.answer(current, proposed)?))
    }
}

#[async_trait]
impl drasi_lib::graph::ComponentManagement for Counter {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        LiveBoundary(self.factory.live).answer(current, proposed)
    }
    fn live_assessor(&self) -> Option<Arc<dyn LiveAssessor>> {
        Some(Arc::new(LiveBoundary(self.factory.live)))
    }
    async fn apply(
        &mut self,
        _apply: &drasi_lib::graph::ApplyContext,
        context: ComponentUpdateContext,
    ) -> std::result::Result<(), drasi_lib::graph::ApplyError> {
        self.factory
            .assert_accepted(self.descriptor.id(), &context.operation_id);
        self.factory.record(
            "apply",
            self.generation,
            self.factor,
            Some(context.operation_id.to_string()),
        );
        self.factory.pause_update().await;
        self.factor = context.proposed.configuration()["factor"]
            .as_i64()
            .expect("managed update fixture");
        Ok(())
    }
}

#[async_trait]
impl Service for Counter {
    async fn run(&mut self) -> anyhow::Result<()> {
        let mut input = self.factory.input.lock().await;
        while let Some(value) = input.recv().await {
            let total = self.factory.data.add(value * self.factor)?;
            self.factory.output.send(total)?;
        }
        std::future::pending().await
    }
}

async fn instance(
    factory: Arc<Factory>,
    store: Option<Arc<FileStore>>,
) -> anyhow::Result<Arc<DrasiLib>> {
    let mut factories = FactoryRegistry::default();
    factories.register(Arc::new(RegisteredFactory(factory.clone())))?;
    let mut builder = DrasiLib::builder()
        .with_id("managed-update-fixture")
        .with_startup_timeout_ms(5_000)
        .with_shutdown_timeout_ms(5_000)
        .with_construction_timeout_ms(2_000)
        .with_activation_timeout_ms(2_000)
        .with_cleanup_timeout_ms(2_000)
        .with_component_factories(factories);
    if let Some(store) = store {
        builder = builder.with_configuration_store(Arc::new(Provider(store)));
    }
    let core = Arc::new(builder.build().await?);
    *factory.core.lock().expect("managed update fixture") = Arc::downgrade(&core);
    Ok(core)
}

async fn add_counter(core: &DrasiLib, factory: &Factory) -> anyhow::Result<ComponentHandle> {
    core.apply(Request::merge(crate::support::one_entry(
        drasi_lib::definition::RoleSection::Services,
        "counter",
        drasi_lib::definition::ComponentEntry {
            kind: factory.descriptor.implementation.name.to_string(),
            version: Some(factory.descriptor.implementation.version.to_string()),
            config: serde_json::json!({"factor": 1}).as_object().cloned(),
            auto_start: Some(true),
            ..Default::default()
        },
    )))
    .expected_revision(0)
    .request_id("counter")
    .await?;
    let id = &crate::support::declared_id(core, "counter")?;
    core.reconcile_desired_state().await?;
    let handle = core.graph_control()?.component_handle_by_id(id)?;
    handle.wait_created().await?;
    core.start().await?;
    handle.wait_started().await?;
    Ok(handle)
}

async fn change_factor(
    core: &DrasiLib,
    request: &str,
    factor: i64,
) -> anyhow::Result<AcceptanceReceipt> {
    let saved = core.configuration()?;
    let mut desired = saved.desired;
    let ComponentConstruction::Factory(specification) =
        &mut desired.topology.components[0].construction
    else {
        unreachable!()
    };
    specification.configuration.insert(
        Arc::from("factor"),
        ConfigurationValue::Literal(factor.into()),
    );
    Ok(crate::support::apply_desired(core, saved.revision, request, desired).await?)
}

async fn received(output: &mut mpsc::UnboundedReceiver<i64>) -> anyhow::Result<i64> {
    Ok(tokio::time::timeout(Duration::from_secs(5), output.recv())
        .await?
        .expect("managed update fixture"))
}

async fn completed(core: &DrasiLib) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            core.reconcile_desired_state().await?;
            if core.configuration()?.pending_updates.is_empty() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await?
}

#[test]
fn factory_plans_preserve_state_and_queue_ownership_on_both_runtimes() -> anyhow::Result<()> {
    for multithreaded in [false, true] {
        let runtime = if multithreaded {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
        };
        // A change neither fingerprint sees is applied where the live object
        // takes it; a runtime change at most at Restart; without the live
        // object's assessment, by Recreate. Each keeps the state (7.3).
        for (mode, change, live) in [
            (
                ComponentUpdateMode::InPlace,
                FingerprintChange::None,
                Some(UpdateBoundary::Pause),
            ),
            (
                ComponentUpdateMode::Restart,
                FingerprintChange::Runtime,
                Some(UpdateBoundary::Pause),
            ),
            (
                ComponentUpdateMode::Recreate,
                FingerprintChange::Runtime,
                None,
            ),
        ] {
            runtime.block_on(async {
                let file = OwnedFile::new()?;
                let data = DataFile::new(file.0.with_extension("counter"))?;
                let (factory, input, mut output) = Factory::new(change, live, data.clone());
                let core = instance(factory.clone(), None).await?;
                assert!(!core.settings().allow_external_component_ids);
                let original = add_counter(&core, &factory).await?;
                input.send(1)?;
                assert_eq!(received(&mut output).await?, 1);
                factory.gate.store(true, Ordering::Release);
                let receipt = change_factor(&core, "update", 2).await?;
                assert_eq!(receipt.updates()?.len(), 1);
                assert_eq!(receipt.updates()?[0].component_id, *original.id());
                assert_eq!(
                    receipt.updates()?[0].plan,
                    ComponentUpdatePlan {
                        mode,
                        data: ComponentUpdateData::Preserve,
                    }
                );
                tokio::time::timeout(Duration::from_secs(5), factory.entered.notified()).await?;
                let waiter = {
                    let core = core.clone();
                    tokio::spawn(async move { core.reconcile_desired_state().await })
                };
                tokio::task::yield_now().await;
                waiter.abort();
                let _ = waiter.await;
                input.send(3)?;
                assert!(
                    tokio::time::timeout(Duration::from_millis(20), output.recv())
                        .await
                        .is_err()
                );
                factory.gate.store(false, Ordering::Release);
                factory.release.notify_one();
                completed(&core).await?;
                let current = core
                    .graph_control()
                    .unwrap()
                    .component_handle_by_id(original.id())?;
                current.wait_started().await?;
                assert_eq!(received(&mut output).await?, 7);
                assert_eq!(data.value()?, 7);
                assert_eq!(
                    core.configuration()?.revision,
                    receipt.revision,
                    "execution acknowledgement must not change the desired revision"
                );
                let hooks = factory.hooks();
                match mode {
                    ComponentUpdateMode::InPlace => {
                        assert_eq!(original.generation(), current.generation());
                        assert_eq!(
                            hooks,
                            ["create", "initialize", "start", "pause", "apply", "resume"]
                        );
                    }
                    ComponentUpdateMode::Restart => {
                        assert_eq!(original.generation(), current.generation());
                        assert_eq!(
                            hooks,
                            ["create", "initialize", "start", "stop", "apply", "start"]
                        );
                    }
                    ComponentUpdateMode::Recreate => {
                        assert_ne!(original.generation(), current.generation());
                        assert!(original.start().await.is_err());
                        assert_eq!(
                            hooks,
                            [
                                "create",
                                "initialize",
                                "start",
                                "stop",
                                "dispose",
                                "create",
                                "initialize",
                                "start"
                            ]
                        );
                        // A recreation that preserves keeps the state.
                        assert_eq!(
                            *factory.disposals.lock().expect("managed update fixture"),
                            [(DisposeReason::Replacement, StateIntent::Preserve)]
                        );
                    }
                }
                core.shutdown().await.result?;
                Ok::<_, anyhow::Error>(())
            })?;
        }
    }
    Ok(())
}

/// A change of the state fingerprint erases the state of a component whose
/// factory does not rebuild state, and builds it as a new one is (P12): the
/// live object cannot lower it, the new object gets no reconstruction
/// directive, and the replaced object erases the state it owns, so the
/// component starts from none of it (7.3).
#[tokio::test]
async fn a_state_change_resets_the_component_whatever_its_live_object_says() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (factory, input, mut output) = Factory::new(
        FingerprintChange::State,
        Some(UpdateBoundary::Pause),
        data.clone(),
    );
    let core = instance(factory.clone(), None).await?;
    let original = add_counter(&core, &factory).await?;
    input.send(4)?;
    assert_eq!(received(&mut output).await?, 4);
    let receipt = change_factor(&core, "state", 2).await?;
    assert_eq!(
        receipt.updates()?[0].plan,
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Reset,
        }
    );
    completed(&core).await?;
    let current = core
        .graph_control()
        .unwrap()
        .component_handle_by_id(original.id())?;
    current.wait_started().await?;
    assert_ne!(original.generation(), current.generation());
    let events = factory
        .events
        .lock()
        .expect("managed update fixture")
        .clone();
    assert_eq!(
        events.iter().map(|event| event.hook).collect::<Vec<_>>(),
        [
            "create",
            "initialize",
            "start",
            "stop",
            "dispose",
            "create",
            "initialize",
            "start"
        ]
    );
    assert!(
        events.iter().all(|event| event.operation.is_none()),
        "a reset builds the component as a new one is: {events:?}"
    );
    assert_eq!(
        *factory.disposals.lock().expect("managed update fixture"),
        [(DisposeReason::Replacement, StateIntent::Erase)]
    );
    input.send(3)?;
    assert_eq!(
        received(&mut output).await?,
        6,
        "the total before the reset is gone"
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn uncertain_update_completion_is_confirmed_before_processing_resumes() -> anyhow::Result<()>
{
    let file = OwnedFile::new()?;
    let store = Arc::new(FileStore::new(file.0.clone()));
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (factory, input, mut output) =
        Factory::new(FingerprintChange::None, Some(UpdateBoundary::Pause), data);
    let core = instance(factory.clone(), Some(store.clone())).await?;
    add_counter(&core, &factory).await?;
    store.lose_complete_reply.store(true, Ordering::Release);
    let receipt = change_factor(&core, "uncertain", 2).await?;
    completed(&core).await?;
    input.send(5)?;
    assert_eq!(received(&mut output).await?, 10);
    assert!(load(&file.0)?.current().pending_updates.is_empty());
    assert_eq!(load(&file.0)?.current().revision, receipt.revision);
    assert_eq!(
        factory
            .hooks()
            .iter()
            .filter(|hook| **hook == "apply")
            .count(),
        1
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn restart_recovery_retains_original_update_identity_and_compatible_state(
) -> anyhow::Result<()> {
    for (mode, change, live) in [
        (
            ComponentUpdateMode::Restart,
            FingerprintChange::Runtime,
            Some(UpdateBoundary::Stop),
        ),
        (
            ComponentUpdateMode::Recreate,
            FingerprintChange::Runtime,
            None,
        ),
        (
            ComponentUpdateMode::InPlace,
            FingerprintChange::None,
            Some(UpdateBoundary::Pause),
        ),
    ] {
        let file = OwnedFile::new()?;
        let store = Arc::new(FileStore::new(file.0.clone()));
        let data = DataFile::new(file.0.with_extension("counter"))?;
        let (factory, input, mut output) = Factory::new(change, live, data.clone());
        let core = instance(factory.clone(), Some(store.clone())).await?;
        let original = add_counter(&core, &factory).await?;
        input.send(4)?;
        assert_eq!(received(&mut output).await?, 4);
        store.reject_complete.store(true, Ordering::Release);
        let receipt = change_factor(&core, "recover", 2).await?;
        assert_eq!(receipt.updates()?[0].plan.mode, mode);
        let operation = receipt.updates()?[0].operation_id.clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let events = factory
                    .events
                    .lock()
                    .expect("managed update fixture")
                    .clone();
                if events
                    .iter()
                    .any(|event| event.operation.as_deref() == Some(operation.as_str()))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(load(&file.0)?.current().pending_updates, receipt.updates()?);
        core.shutdown().await.result?;
        drop(core);
        assert_eq!(
            load(&file.0)?.current().pending_updates,
            receipt.updates()?,
            "{mode:?}: shutdown must not forget an unconfirmed accepted operation"
        );
        assert_eq!(
            data.value()?,
            4,
            "disposal must not delete compatible processing state"
        );

        store.reject_complete.store(false, Ordering::Release);
        let (restored_factory, restored_input, mut restored_output) =
            Factory::new(change, live, data.clone());
        let restored = instance(restored_factory.clone(), Some(store)).await?;
        restored.start().await?;
        completed(&restored).await?;
        assert_eq!(
            restored
                .graph_control()
                .unwrap()
                .component_handle_by_name(
                    &drasi_core_types::ComponentName::try_new("counter")
                        .expect("fixture component name")
                )?
                .id(),
            original.id()
        );
        assert!(original.start().await.is_err());
        restored_input.send(3)?;
        assert_eq!(received(&mut restored_output).await?, 10);
        let events = restored_factory
            .events
            .lock()
            .expect("managed update fixture")
            .clone();
        let update = events
            .iter()
            .find(|event| event.operation.is_some())
            .unwrap_or_else(|| panic!("{mode:?}: restored operation was skipped: {events:?}"));
        assert_eq!(update.operation.as_deref(), Some(operation.as_str()));
        let created = events
            .iter()
            .find(|event| event.hook == "create")
            .expect("managed update fixture");
        assert_eq!(
            created.factor,
            if mode == ComponentUpdateMode::Recreate {
                2
            } else {
                1
            }
        );
        assert_eq!(created.generation, update.generation);
        assert!(load(&file.0)?.current().pending_updates.is_empty());
        restored.shutdown().await.result?;
    }
    Ok(())
}

/// A reset applied by a process that has not started the component yet
/// (a reopened instance, before its start) erases the component's own state
/// too: after the start it counts from none of it.
#[tokio::test]
async fn a_reset_in_a_reopened_instance_before_its_start_erases_the_state() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let store = Arc::new(FileStore::new(file.0.clone()));
    let data = DataFile::new(file.0.with_extension("counter"))?;
    let (factory, input, mut output) = Factory::new(FingerprintChange::State, None, data.clone());
    let core = instance(factory.clone(), Some(store.clone())).await?;
    add_counter(&core, &factory).await?;
    input.send(4)?;
    assert_eq!(received(&mut output).await?, 4);
    core.shutdown().await.result?;
    drop(core);

    let (reopened, reopened_input, mut reopened_output) =
        Factory::new(FingerprintChange::State, None, data.clone());
    let core = instance(reopened.clone(), Some(store)).await?;
    let receipt = change_factor(&core, "reset", 2).await?;
    assert_eq!(
        receipt.updates()?[0].plan,
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Reset,
        }
    );
    core.start().await?;
    completed(&core).await?;
    core.graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("counter").expect("fixture component name"),
        )?
        .wait_started()
        .await?;
    reopened_input.send(3)?;
    assert_eq!(
        received(&mut reopened_output).await?,
        6,
        "the total before the reset is gone: {:?}",
        reopened.disposals.lock().expect("managed update fixture")
    );
    core.shutdown().await.result?;
    Ok(())
}
