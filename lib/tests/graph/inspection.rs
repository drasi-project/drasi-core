// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The history of the graph that a host can inspect.

use crate::support::HostAccess as _;
use drasi_lib::{management::Request, DrasiLib};
use drasi_scripted_components::Scripts;

use crate::support::{
    declared_id,
    scripted_instance::{in_time, settle, started, yaml, DEFINITION},
};

#[tokio::test]
async fn inspection_history_is_coherent_for_instance_components() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let drasi: DrasiLib = started(&scripts, "version: 1").await?;
    drasi.apply(Request::merge(yaml(DEFINITION)?)).await?;
    settle(&drasi).await?;
    let inspector = drasi.graph_control()?.inspector();
    let before = inspector.snapshot().sequence;
    let revision = inspector.snapshot().desired.revision;
    let email = declared_id(&drasi, "email")?;
    drasi
        .update_component("email", |entry| entry.auto_start(false))
        .await?;
    settle(&drasi).await?;
    let snapshots = inspector.history(before)?;
    assert!(!snapshots.is_empty());
    let mut last = before;
    for snapshot in snapshots {
        assert_eq!(snapshot.desired.revision, snapshot.observed.revision);
        assert!(snapshot.sequence > last);
        last = snapshot.sequence;
    }
    let desired = inspector.snapshot().desired.clone();
    assert!(desired.revision.0 > revision.0);
    assert!(!desired.lifecycle_policies[&email].auto_start);
    assert!(desired
        .nodes
        .iter()
        .any(|node| node.descriptor.id() == &email));
    in_time("the shutdown", drasi.shutdown()).await.result?;
    Ok(())
}
