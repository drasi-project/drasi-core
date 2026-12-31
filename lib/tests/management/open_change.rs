// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A program opens an instance whose store has an all-or-nothing change of an earlier
//! program: rule 56 of `lib/spec/rules/drasilib-as-a-unit.md` (`newInstance` of
//! `lib/spec/drasilib_unit.qnt`).
//!
//! The change gives `big-orders` a setting that makes it begin again, adds `audit` and
//! removes `email`. The program ended while the change was open, or after it was applied and
//! before `email` was erased.

use std::sync::Arc;

use drasi_contracts::configuration_change::{ChangeMode, ConfigurationChange, PutBackReason};
use drasi_contracts::contract::Data;
use drasi_lib::{graph::LifecycleState, management::StoredConfiguration, DrasiLib};
use drasi_scripted_components::{Hook, Script, Scripts, With};
use serde_json::Value as Json;

use crate::support::{
    kept_store::KeptStore,
    scripted_instance::{
        builder, disposed_with, in_time, settle, state, yaml, DEFINITION as BEFORE,
    },
};

const RUNNING: LifecycleState = LifecycleState::Running;

fn after() -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let changed = BEFORE.replace(inputs, &format!("{inputs}, config: {{ setting: 2 }}"));
    let email = "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }";
    let audit = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    changed.replace(email, audit)
}

/// The next program opens what `store` has, and starts it.
async fn started(scripts: &Scripts, store: &KeptStore) -> anyhow::Result<DrasiLib> {
    let program = builder(scripts, BEFORE).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    Ok(core)
}

async fn shut_down(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A store whose last entry is the all-or-nothing change, which is open.
async fn with_an_open_change() -> anyhow::Result<StoredConfiguration> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let core = started(&scripts, &store).await?;
    let mut stored = store.stored().clone();
    // The same change in best effort gives the entry.
    let accepted = core.apply(yaml(&after())?).await?.receipt;
    let desired = core.configuration()?.desired;
    shut_down(core).await?;
    let mode = ChangeMode::AllOrNothing;
    let change = accepted
        .change
        .map(|change| ConfigurationChange { mode, ..change });
    let creation = accepted.creation.as_ref();
    stored.commit(1, &accepted.request_id, &desired, creation, change.as_ref())?;
    assert!(stored.load()?.open_change().is_some());
    Ok(stored)
}

/// The setting that each object was built with.
fn settings(script: &Script) -> Vec<Option<Json>> {
    let calls = script.calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => Some(settings.setting),
        _ => None,
    });
    built.collect()
}

#[tokio::test]
async fn u5_a_new_process_puts_an_open_change_back() -> anyhow::Result<()> {
    let store = KeptStore::of(with_an_open_change().await?);
    let before = store.stored().configuration_changes(0)?;
    for _ in 0..2 {
        let scripts = Scripts::new();
        let core = started(&scripts, &store).await?;
        let journal = store.stored().configuration_changes(0)?;
        assert_eq!(journal.len(), before.len() + 1, "it is put back once");
        let entry = &journal[before.len()];
        assert_eq!(entry.reverses, Some(2));
        assert_eq!(entry.reason, Some(PutBackReason::NewInstance));
        // No object was built for the change.
        assert_eq!(settings(&scripts.script("big-orders")), [None]);
        assert_eq!(scripts.script("audit").calls(), []);
        for name in ["orders", "big-orders", "email"] {
            assert_eq!(state(&core, name).await?, RUNNING, "{name}");
        }
        assert!(core.component("audit").await.is_err());
        let stored = store.stored().load()?;
        assert!(stored.open_change().is_none());
        assert_eq!(stored.pending_updates, []);
        assert_eq!(stored.pending_directives, []);
        shut_down(core).await?;
        assert_eq!(disposed_with(&scripts.script("email")), [Data::Keep]);
    }
    Ok(())
}

#[tokio::test]
async fn u5_a_new_process_finishes_the_removals_of_a_closed_change() -> anyhow::Result<()> {
    let mut stored = with_an_open_change().await?;
    let ended = stored.end_change(2)?;
    assert_eq!(ended.pending_directives.len(), 1);
    let store = KeptStore::of(stored);
    let scripts = Scripts::new();
    let core = started(&scripts, &store).await?;
    assert_eq!(store.stored().configuration_changes(0)?.len(), 2);
    assert_eq!(settings(&scripts.script("big-orders")), [Some(2.into())]);
    assert_eq!(state(&core, "audit").await?, RUNNING);
    let email = scripts.script("email");
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(email.count(Hook::Start), 0);
    assert_eq!(store.stored().load()?.pending_directives, []);
    shut_down(core).await?;
    Ok(())
}
