// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! T1: an instance whose stored configuration holds a key that a definition does not have
//! does not open: the error names the key, and the store keeps what it has.

use super::{load, FileStore, OwnedFile, Provider};
use crate::support::{REACTION, SOURCE};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::DrasiLib;
use drasi_scripted_components::{ScriptedReaction, ScriptedSource, Scripts};
use serde_json::{json, Value};
use std::sync::Arc;

async fn open(scripts: &Scripts, file: &OwnedFile) -> anyhow::Result<DrasiLib> {
    let definition = GraphDefinition::from_yaml(&format!(
        "version: 1\ndefaults: {{ buffer: 8 }}\nsources:\n  orders: {{ kind: {SOURCE} }}\nreactions:\n  alerts: {{ kind: {REACTION}, inputs: [orders] }}\n"
    ))?;
    Ok(DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedReaction>()
        .with_definition(definition)
        .with_configuration_store(Arc::new(Provider(Arc::new(FileStore::new(file.0.clone())))))
        .build()
        .await?)
}

/// The desired state in the stored document: the object that has the topology.
fn desired(document: &mut Value) -> Option<&mut Value> {
    if document.get("topology").is_some() {
        return Some(document);
    }
    match document {
        Value::Object(members) => members.values_mut().find_map(desired),
        _ => None,
    }
}

#[tokio::test]
async fn t1_a_stored_configuration_with_a_removed_key_is_refused_by_name() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let scripts = Scripts::new();
    let core = open(&scripts, &file).await?;
    core.shutdown().await.result?;
    let revision = load(&file.0)?.current().revision;

    let kept = std::fs::read(&file.0)?;
    let mut document: Value = serde_json::from_slice(&kept)?;
    desired(&mut document).expect("the desired state")["defaults"]["pipeCapacity"] = json!(64);
    let changed = serde_json::to_vec(&document)?;
    std::fs::write(&file.0, &changed)?;
    let Err(error) = open(&scripts, &file).await else {
        anyhow::bail!("the instance opened");
    };
    let error = format!("{error:#}");
    assert!(
        error.contains("the stored configuration holds `pipeCapacity` of `defaults`"),
        "{error}"
    );
    assert!(error.contains("write `defaults.buffer`"), "{error}");
    assert_eq!(std::fs::read(&file.0)?, changed, "nothing was written");

    // Without the key it opens as before.
    std::fs::write(&file.0, kept)?;
    let core = open(&scripts, &file).await?;
    assert_eq!(core.configuration()?.revision, revision);
    core.shutdown().await.result?;
    Ok(())
}
