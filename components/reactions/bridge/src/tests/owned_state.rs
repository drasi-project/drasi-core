// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan pruning of sender mappings: a live sender lists the mappings of
//! senders that no longer exist and erases one no sender holds.

use crate::BridgeReactionFactory;
use drasi_bridge_common::state::MappingFile;
use drasi_plugin_sdk::{
    contracts::{ComponentId, OwnedStateEntry, OwnedStateQuery},
    wire::{CreateRequest, Scope},
    Factory,
};
use serde_json::json;

const LIVE: &str = "4ea31e22-2f20-57c8-8999-97cd2abc9ed1";

/// A directory removed when the test ends.
struct Directory(std::path::PathBuf);

impl Directory {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sender(directory: &std::path::Path) -> CreateRequest {
    let metadata = BridgeReactionFactory.metadata();
    CreateRequest {
        id: ComponentId::try_new(LIVE).expect("id"),
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration: json!({"linkId": "link", "senderInstance": "left",
            "receiverInstance": "right", "senderEndpoint": LIVE,
            "receiverEndpoint": "4ea31e22-2f20-57c8-8999-97cd2abc9ed0",
            "peerStream": "receiver/in", "delivery": "events", "profile": "durable",
            "namespace": {"version": 1, "sourcePrefixes": ["source/"]},
            "transport": {"kind": "tcp", "dataAddress": "127.0.0.1:9001",
                "controlAddress": "127.0.0.1:9002"},
            "mappingDirectory": directory}),
        scope: Some(Scope {
            instance_id: "left".into(),
            graph_id: "graph".into(),
            generation: 0,
        }),
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    }
}

fn mapping(directory: &std::path::Path, endpoint: &str, owner: Option<&ComponentId>) -> String {
    let file = MappingFile::new(directory, "left", "graph", endpoint).expect("mapping");
    let name = file
        .path()
        .file_stem()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    std::fs::write(file.path(), b"mapping").expect("write");
    if let Some(owner) = owner {
        std::fs::write(directory.join(format!("{name}.component")), owner.as_str()).expect("write");
    }
    name
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_lists_and_erases_the_mappings_of_removed_senders() -> anyhow::Result<()> {
    let path =
        std::env::temp_dir().join(format!("drasi-bridge-mappings-{}", ComponentId::generate()));
    std::fs::create_dir_all(&path)?;
    let directory = Directory(path);
    let live = ComponentId::try_new(LIVE)?;
    let removed = ComponentId::generate();
    let own = mapping(directory.path(), LIVE, Some(&live));
    let orphan = mapping(directory.path(), removed.as_str(), Some(&removed));
    let unrecorded = mapping(directory.path(), "unrecorded", None);
    let component = sender(directory.path());
    let query = OwnedStateQuery {
        live: vec![live.clone()],
        candidates: Vec::new(),
    };
    let inventory = BridgeReactionFactory
        .owned_state_inventory()
        .expect("inventory");
    let entries = inventory.list(&component, &query).await?;
    assert_eq!(
        entries,
        [OwnedStateEntry::owned(orphan.clone(), removed.clone())],
        "a live sender's mapping and one with no recorded owner are never listed"
    );
    for _ in 0..2 {
        inventory.erase(&component, &entries[0]).await?;
    }
    assert!(inventory.list(&component, &query).await?.is_empty());
    let left: Vec<_> = MappingFile::components(directory.path())?
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let mut expected = vec![own, unrecorded];
    expected.sort();
    assert_eq!(left, expected);
    assert!(inventory
        .erase(
            &component,
            &OwnedStateEntry::owned("../escape", removed.clone())
        )
        .await
        .is_err());
    Ok(())
}
