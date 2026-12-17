// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A test control (`ContinuousModelTestControl`) attached to the scheduling
//! fixture: its scheduled-processing service keeps the clock it was created
//! with and it publishes no output readers, so the control refuses it and
//! says why, rather than draining it on another clock.

use drasi_host_sdk::{management::HostManagementResources, PluginRegistry};
use drasi_lib::application::{ApplicationContext, ApplicationSource};
use drasi_lib::test_support::ContinuousModelTestControl;
use drasi_lib::DrasiLib;

use super::*;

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
