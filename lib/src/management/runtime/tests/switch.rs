// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! When an accepted update of a component that gets a new object is complete.

use crate::definition::{GraphDefinition, GraphDefinitionExt};
use crate::status::{ChangeStatus, Problem};
use crate::test_fixtures::scripted;
use drasi_contracts::contract::Error;
use drasi_scripted_components::{Hook, Scripts, WAIT};

const DEFINITION: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, config: { keptSetting: 1 } }
";

/// A staged build that failed leaves the update pending in the store, where a new process
/// finds it, and the graph has nothing more to do. The exchange completes it.
#[tokio::test]
async fn u6_an_update_is_complete_only_after_the_exchange() {
    let scripts = Scripts::new();
    let core = scripted::builder(&scripts)
        .with_definition_yaml(DEFINITION)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    let settled = |revision| tokio::time::timeout(WAIT, core.settled(revision));
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Initialize, Error::permanent("no room"));
    let changed = DEFINITION.replace("keptSetting: 1", "keptSetting: 2");
    let changed = GraphDefinition::from_yaml(&changed).unwrap();
    let accepted = core.apply(changed).await.unwrap();
    let ended = settled(accepted.revision).await.unwrap().unwrap();
    assert!(
        matches!(
            ended.needs_fixing[0].problem,
            Problem::UpdateNotBuilt { .. }
        ),
        "{ended:?}"
    );
    assert_eq!(core.status().await.unwrap().change, ChangeStatus::Settled);
    let updates = accepted.receipt.updates().unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(core.configuration().unwrap().pending_updates, updates);

    // The new object is ready, and it is not the active one while the old one stops.
    let stop = orders.hold(Hook::Stop);
    let retry = core.retry_component("orders");
    let look = async {
        stop.entered().await.unwrap();
        core.management().unwrap().reconcile().await.unwrap();
        let pending = core.configuration().unwrap().pending_updates.clone();
        assert_eq!(pending, updates);
        stop.release();
    };
    let (retried, ()) = tokio::time::timeout(WAIT, async { tokio::join!(retry, look) })
        .await
        .unwrap();
    retried.unwrap();
    settled(accepted.revision).await.unwrap().unwrap();
    assert_eq!(core.configuration().unwrap().pending_updates, []);
    core.shutdown().await.result.unwrap();
}
