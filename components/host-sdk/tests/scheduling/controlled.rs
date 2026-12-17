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

async fn generic_clock() -> Result<()> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(clock_model::plugin()?)?)?;
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let control = ContinuousModelTestControl::new(1000);
    let (sender, mut receiver) = mpsc::channel(1);
    let core = DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_continuous_model_test_control_by_name(
            ComponentName::try_new("clock")?,
            control.clone(),
        )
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
        })
        .with_definition_yaml(
            r#"
version: 1
continuousModels:
  clock:
    kind: fixture.continuous-model/clock
    stateStore: memory
    bootstrap: none
reactions:
  collector:
    kind: drasi.reaction/application
    completion: handled
    inputs: [clock]
"#,
        )
        .build()
        .await?;
    tokio::time::timeout(TIMEOUT, core.start()).await??;
    for name in ["clock", "collector"] {
        tokio::time::timeout(
            TIMEOUT,
            core.component_by_name(&ComponentName::try_new(name)?)?
                .wait_started(),
        )
        .await??;
    }
    let before = control
        .advance_to(clock_model::DUE - 1, TIMEOUT)
        .await
        .context("before-due clock drain")?;
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    let after = control
        .advance_to(clock_model::DUE + 500, TIMEOUT)
        .await
        .context("due clock drain")?;
    assert_eq!(after.physical_time_ms, clock_model::DUE + 500);
    assert!(after.output_sequence > before.output_sequence);
    assert!(!after.output_persistent);
    let output = tokio::time::timeout(TIMEOUT, receiver.recv())
        .await?
        .context("clock output")?;
    let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
    let [SourceChange::Insert { element }] = changes.as_slice() else {
        anyhow::bail!("expected the clock fixture's one tick, got {changes:?}");
    };
    assert_eq!(element.metadata().effective_from, clock_model::DUE);
    assert_eq!(
        element.properties().get("physicalTime"),
        Some(&drasi_core::models::ElementValue::Integer(i64::try_from(
            clock_model::DUE + 500
        )?))
    );
    let stale = control.wake(TIMEOUT).await?;
    assert_eq!(stale.output_sequence, after.output_sequence);
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    tokio::time::timeout(TIMEOUT, core.shutdown()).await??;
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
        core.component_by_name(&ComponentName::try_new(COMPONENT)?)?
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
    tokio::time::timeout(TIMEOUT, core.shutdown()).await??;
    Ok(())
}
