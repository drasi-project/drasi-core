// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A test control (`ContinuousModelTestControl`) attached to the scheduling
//! fixtures: a model on the SDK runtime takes the control's physical time
//! and drains its committed output. The scheduled-processing fixture keeps
//! its own clock and has no output readers, so the control refuses it.

#[path = "../fixtures/clock_model.rs"]
mod clock_model;

use drasi_host_sdk::{management::HostManagementResources, PluginRegistry};
use drasi_lib::application::{ApplicationContext, ApplicationSource};
use drasi_lib::test_support::ContinuousModelTestControl;
use drasi_lib::DrasiLib;

use super::*;

struct ClockInstance {
    core: DrasiLib,
    receiver: mpsc::Receiver<InputEnvelope>,
    constructions: Arc<AtomicU64>,
}

impl ClockInstance {
    async fn start(kind: &str, controls: &[(&str, ContinuousModelTestControl)]) -> Result<Self> {
        let constructions = Arc::new(AtomicU64::new(0));
        let mut plugins = PluginRegistry::new();
        plugins.register_plugin(PluginLibrary::from_definition(clock_model::plugin(
            constructions.clone(),
        )?)?)?;
        let resources = HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let (sender, receiver) = mpsc::channel(1);
        let mut builder = DrasiLib::builder()
            .with_component_factories(plugins.factory_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_application_component("collector", move |context: ApplicationContext| {
                let sender = sender.clone();
                let reaction = drasi_lib::application::ApplicationReaction::callback_for(
                    &context,
                    move |input| {
                        let sender = sender.clone();
                        async move { sender.send(input).await.context("clock output receiver") }
                    },
                )?;
                Ok(ConstructedComponent::reaction(Box::new(reaction)))
            });
        for (name, control) in controls {
            builder = builder.with_continuous_model_test_control_by_name(
                ComponentName::try_new(*name)?,
                control.clone(),
            );
        }
        let core = builder
            .with_definition_yaml(format!(
                r#"
version: 1
continuousModels:
  clock:
    kind: {kind}
    stateStore: memory
    bootstrap: none
reactions:
  collector:
    kind: drasi.reaction/application
    completion: handled
    inputs: [clock]
"#
            ))
            .build()
            .await?;
        tokio::time::timeout(TIMEOUT, core.start()).await??;
        for name in ["clock", "collector"] {
            tokio::time::timeout(
                TIMEOUT,
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        Ok(Self {
            core,
            receiver,
            constructions,
        })
    }

    async fn tick(&mut self) -> Result<u64> {
        let output = tokio::time::timeout(TIMEOUT, self.receiver.recv())
            .await?
            .context("clock output")?;
        let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
        let [SourceChange::Insert { element }] = changes.as_slice() else {
            anyhow::bail!("expected the clock fixture's one tick, got {changes:?}");
        };
        assert_eq!(element.metadata().effective_from, clock_model::DUE);
        let Some(drasi_core::models::ElementValue::Integer(time)) =
            element.properties().get("physicalTime")
        else {
            anyhow::bail!("clock tick has no physical time");
        };
        Ok(u64::try_from(*time)?)
    }
}

async fn generic_clock() -> Result<()> {
    let control = ContinuousModelTestControl::new(1000);
    let mut instance =
        ClockInstance::start(clock_model::KIND, &[("clock", control.clone())]).await?;
    let name = ComponentName::try_new("clock")?;
    tokio::time::timeout(TIMEOUT, instance.core.stop_component(name.as_str())).await??;
    tokio::time::timeout(TIMEOUT, instance.core.start_component(name.as_str())).await??;
    tokio::time::timeout(
        TIMEOUT,
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&name)?
            .wait_started(),
    )
    .await??;
    assert_eq!(instance.constructions.load(Ordering::SeqCst), 1);
    let before = control
        .advance_to(clock_model::DUE - 1, TIMEOUT)
        .await
        .context("before-due clock drain")?;
    assert!(matches!(
        instance.receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    let after = control
        .advance_to(clock_model::DUE + 500, TIMEOUT)
        .await
        .context("due clock drain")?;
    assert_eq!(after.physical_time_ms, clock_model::DUE + 500);
    assert!(after.output_sequence > before.output_sequence);
    assert!(!after.output_persistent);
    assert_eq!(instance.tick().await?, clock_model::DUE + 500);
    let stale = control.wake(TIMEOUT).await?;
    assert_eq!(stale.output_sequence, after.output_sequence);
    assert!(matches!(
        instance.receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    tokio::time::timeout(TIMEOUT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}

#[tokio::test]
async fn generic_model_clock_current_thread() -> Result<()> {
    generic_clock().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_model_clock_multi_thread() -> Result<()> {
    generic_clock().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_model_clock_follows_a_controlled_rename() -> Result<()> {
    let first = ContinuousModelTestControl::new(1000);
    let second = ContinuousModelTestControl::new(clock_model::DUE + 500);
    let mut instance = ClockInstance::start(
        clock_model::KIND,
        &[("clock", first.clone()), ("renamed", second.clone())],
    )
    .await?;
    first.wake(TIMEOUT).await?;
    let original = instance
        .core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new("clock")?)?;
    tokio::time::timeout(TIMEOUT, instance.core.stop_component("clock")).await??;
    let renamed = ComponentName::try_new("renamed")?;
    instance
        .core
        .graph_control()?
        .rename_component(original.id(), renamed.clone())
        .await?;
    tokio::time::timeout(TIMEOUT, instance.core.start_component(renamed.as_str())).await??;
    tokio::time::timeout(
        TIMEOUT,
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&renamed)?
            .wait_started(),
    )
    .await??;
    let after = second.wake(TIMEOUT).await?;
    assert!(after.output_sequence > 0);
    assert_eq!(instance.tick().await?, second.now());
    assert!(
        first.wake(TIMEOUT).await.is_err(),
        "old control is disconnected"
    );
    assert_eq!(
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&renamed)?
            .id(),
        original.id()
    );
    assert_eq!(instance.constructions.load(Ordering::SeqCst), 1);
    tokio::time::timeout(TIMEOUT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_model_clock_detaches_after_an_uncontrolled_rename() -> Result<()> {
    let control = ContinuousModelTestControl::new(1000);
    let mut instance =
        ClockInstance::start(clock_model::KIND, &[("clock", control.clone())]).await?;
    control.wake(TIMEOUT).await?;
    let original = instance
        .core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new("clock")?)?;
    tokio::time::timeout(TIMEOUT, instance.core.stop_component("clock")).await??;
    let renamed = ComponentName::try_new("uncontrolled")?;
    instance
        .core
        .graph_control()?
        .rename_component(original.id(), renamed.clone())
        .await?;
    let production_time = u64::try_from(chrono::Utc::now().timestamp_millis())?;
    tokio::time::timeout(TIMEOUT, instance.core.start_component(renamed.as_str())).await??;
    tokio::time::timeout(
        TIMEOUT,
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&renamed)?
            .wait_started(),
    )
    .await??;
    assert!(instance.tick().await? >= production_time);
    assert!(
        control.wake(TIMEOUT).await.is_err(),
        "old control is disconnected"
    );
    assert_eq!(
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&renamed)?
            .id(),
        original.id()
    );
    assert_eq!(instance.constructions.load(Ordering::SeqCst), 1);
    tokio::time::timeout(TIMEOUT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}

async fn unsupported_control(kind: &str, reason: &str) -> Result<()> {
    let control = ContinuousModelTestControl::new(1000);
    let production_time = u64::try_from(chrono::Utc::now().timestamp_millis())?;
    let mut instance = ClockInstance::start(kind, &[("clock", control.clone())]).await?;
    let error = control
        .wake(TIMEOUT)
        .await
        .expect_err("control must be refused");
    assert!(format!("{error:#}").contains(reason), "{error:#}");
    assert!(instance.tick().await? >= production_time);
    tokio::time::timeout(
        TIMEOUT,
        instance
            .core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("clock")?)?
            .wait_started(),
    )
    .await??;
    tokio::time::timeout(TIMEOUT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}

#[tokio::test]
async fn a_test_control_refuses_a_snapshot_without_replay() -> Result<()> {
    unsupported_control(clock_model::SNAPSHOT_ONLY_KIND, "output replay reader").await
}

#[tokio::test]
async fn a_test_control_refuses_a_model_without_continuations() -> Result<()> {
    unsupported_control(
        clock_model::NO_CONTINUATIONS_KIND,
        "wakeups and continuations",
    )
    .await
}

const DEFINITION: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  events: {kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  delay:
    kind: fixture.continuous-model/scheduled-delay
    stateStore: main
    bootstrap: none
    inputs: [events]
    config: {delayMs: 1000}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_control_refuses_a_continuous_model_it_cannot_drain() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(fixture::plugin()?)?)?;
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let control = ContinuousModelTestControl::new(1000);
    let core = DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_state_store("main", provider(directory.path())?)
        .with_predictable_component_ids(true)
        .with_continuous_model_test_control_by_name(
            ComponentName::try_new(COMPONENT)?,
            control.clone(),
        )
        .with_application_component("events", |context: ApplicationContext| {
            let source = ApplicationSource::durable_for(&context)?;
            Ok(ConstructedComponent::source(Box::new(source)))
        })
        .with_definition_yaml(DEFINITION)
        .build()
        .await?;
    tokio::time::timeout(TIMEOUT, core.start()).await??;
    tokio::time::timeout(
        TIMEOUT,
        core.graph_control()?
            .component_handle_by_name(&ComponentName::try_new(COMPONENT)?)?
            .wait_started(),
    )
    .await??;
    let error = control
        .wake(TIMEOUT)
        .await
        .expect_err("the control refuses the fixture");
    assert!(
        format!("{error:#}").contains("a test clock requires"),
        "{error:#}"
    );
    tokio::time::timeout(TIMEOUT, core.shutdown())
        .await?
        .result?;
    Ok(())
}
