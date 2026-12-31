// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support::query::Plugins;

use std::sync::Arc;

use anyhow::Result;
use drasi_core::graph::InMemoryStateStore;
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt},
    DrasiLib,
};
use drasi_scripted_components::{ScriptedReaction, ScriptedSource, Scripts, With};
use serde_json::json;

use super::component_creation_identity::{Store, StoreOwner};
use super::new_data_path::{builder, settle};
use crate::support::definition::host_resources;

/// The instance `scripts` over `store`, in a program that may not have the kind of its
/// source and the secret.
async fn with_a_secret(scripts: &Scripts, store: &Arc<Store>, kind: bool) -> Result<DrasiLib> {
    let mut program = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_configuration_store(Arc::new(StoreOwner(store.clone())));
    if kind {
        let vault = host_resources().with_secret("secrets", "password", PRIVATE);
        program = program
            .with_component::<ScriptedSource>()
            .with_plugins(&Plugins::new(Arc::new(vault)));
    }
    Ok(program.build().await?)
}

const PRIVATE: &str = "resolved-private-value";
const WITH_A_SECRET: &str = "
version: 1
secretStores:
  secrets: { kind: drasi.secret-store/application }
sources:
  source: { kind: test.source/scripted, config: { password: '${secret:password}' } }
";

/// The passwords that the objects of the source were built with.
fn passwords(scripts: &Scripts) -> Vec<Option<String>> {
    let calls = scripts.script("source").calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => Some(settings.password),
            _ => None,
        })
        .map(|password| password.map(|password| password.reveal().to_owned()))
        .collect()
}

/// A program that does not have the kind keeps the entry as it is, and one that has it
/// again builds the source from the entry.
#[tokio::test]
async fn reconstruction_keeps_unavailable_implementations_and_secret_references() -> Result<()> {
    let (scripts, store) = (Scripts::new(), Arc::new(Store::default()));
    let core = with_a_secret(&scripts, &store, true).await?;
    core.apply(GraphDefinition::from_yaml(WITH_A_SECRET)?)
        .await?;
    core.start().await?;
    settle(&core).await?;
    assert_eq!(passwords(&scripts), [Some(PRIVATE.to_owned())]);
    let accepted = core.configuration()?.desired;
    let exported = core.export_definition(ExportOptions::default()).await?;
    let exported = exported.to_yaml();
    assert!(exported.contains("${secret:password}"), "{exported}");
    assert!(!exported.contains(PRIVATE));
    core.shutdown().await.result?;

    let core = with_a_secret(&scripts, &store, false).await?;
    let kept = core.configuration()?.desired;
    assert_eq!(kept, accepted);
    let serialized = serde_json::to_string(&kept)?;
    assert!(serialized.contains("test.source/scripted"));
    assert!(serialized.contains("secret:password"));
    assert!(!serialized.contains(PRIVATE));
    core.shutdown().await.result?;

    let core = with_a_secret(&scripts, &store, true).await?;
    core.start().await?;
    settle(&core).await?;
    assert_eq!(passwords(&scripts), vec![Some(PRIVATE.to_owned()); 2]);
    core.shutdown().await.result?;
    Ok(())
}

/// Unit rule 26: a host can export its configuration at any point.
#[tokio::test]
async fn an_unavailable_implementation_is_in_the_export() -> Result<()> {
    let (scripts, store) = (Scripts::new(), Arc::new(Store::default()));
    let core = with_a_secret(&scripts, &store, true).await?;
    core.apply(GraphDefinition::from_yaml(WITH_A_SECRET)?)
        .await?;
    settle(&core).await?;
    let exported = core.export_definition(ExportOptions::default()).await?;
    core.shutdown().await.result?;

    let core = with_a_secret(&scripts, &store, false).await?;
    let again = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(again.to_yaml(), exported.to_yaml());
    core.shutdown().await.result?;
    Ok(())
}

/// The export of an instance whose program has no plugin for `email` has its entry as it was
/// accepted, and an instance built from that export by a program with the plugin has the
/// same components.
#[tokio::test]
async fn an_export_without_a_plugin_builds_the_same_components() -> Result<()> {
    const TEXT: &str = "
version: 1
secretStores:
  secrets: { kind: drasi.secret-store/application }
sources:
  orders: { kind: test.source/scripted }
reactions:
  email:
    kind: test.reaction/scripted
    bootstrap: none
    inputs: [orders]
    config: { password: '${secret:password}', setting: { to: all } }
";
    let store = Arc::new(Store::default());
    let program = |scripts: &Scripts, email: bool| {
        let vault = host_resources().with_secret("secrets", "password", PRIVATE);
        let program = DrasiLib::builder()
            .with_id(scripts.instance().as_str())
            .with_component::<ScriptedSource>()
            .with_plugins(&Plugins::new(Arc::new(vault)));
        if email {
            program.with_component::<ScriptedReaction>()
        } else {
            program
        }
    };
    let scripts = Scripts::new();
    let stored = || Arc::new(StoreOwner(store.clone()));
    let core = program(&scripts, true)
        .with_configuration_store(stored())
        .build()
        .await?;
    core.apply(GraphDefinition::from_yaml(TEXT)?).await?;
    core.start().await?;
    settle(&core).await?;
    let accepted = core.export_definition(ExportOptions::default()).await?;
    core.shutdown().await.result?;

    let core = program(&scripts, false)
        .with_configuration_store(stored())
        .build()
        .await?;
    let exported = core.export_definition(ExportOptions::default()).await?;
    core.shutdown().await.result?;
    let text = exported.to_yaml();
    let email = &exported.reactions["email"];
    assert_eq!(email, &accepted.reactions["email"]);
    let config = serde_json::to_value(&email.config)?;
    assert_eq!(
        config,
        json!({ "password": "${secret:password}", "setting": { "to": "all" } })
    );
    assert!(!text.contains(PRIVATE), "{text}");

    let scripts = Scripts::new();
    let core = program(&scripts, true).build().await?;
    core.apply(GraphDefinition::from_yaml(&text)?).await?;
    core.start().await?;
    settle(&core).await?;
    let again = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(again.to_yaml(), accepted.to_yaml());
    assert_eq!(core.needs_fixing().await?, []);
    core.shutdown().await.result?;
    Ok(())
}

/// The program gives the store `database`. An export names it and has no way to make it,
/// so another instance waits until its program gives the store too.
#[tokio::test]
async fn opaque_resources_remain_external_even_with_descriptive_bindings() -> Result<()> {
    let text = "
version: 1
sources:
  orders: { kind: test.source/scripted, stateStore: database, config: { accepts: [stateStore] } }
";
    let core = builder(&Scripts::new(), text)
        .with_state_store("database", Arc::new(InMemoryStateStore))
        .build()
        .await?;
    core.start().await?;
    settle(&core).await?;
    let exported = core.export_definition(ExportOptions::default()).await?;
    core.shutdown().await.result?;
    let text = exported.to_yaml();
    assert!(text.contains("stateStore: database"), "{text}");
    assert!(!text.contains("stateStores"), "{text}");

    let core = builder(&Scripts::new(), &text).build().await?;
    core.start().await?;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(causes.as_slice(), [cause] if cause.component == "orders"
            && cause.problem.to_string().contains("database")),
        "{causes:?}"
    );
    core.shutdown().await.result?;
    Ok(())
}
