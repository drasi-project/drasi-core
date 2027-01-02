// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use drasi_core::{
    graph::{StateStore, StorageOwner},
    interface::IndexBackendPlugin,
};
use drasi_core_types::{ComponentId, StorageScope};
use drasi_state_store_rocksdb::{testing, RocksDbStateStore};

mod support;

use support::{commit_node, committed_node};

fn owner() -> ComponentId {
    ComponentId::try_new("00000000-0000-0000-0000-000000000001").expect("valid owner UUID")
}

#[tokio::test]
async fn scoped_data_reopens_without_aliasing_another_scope() {
    let directory = tempfile::tempdir().unwrap();
    let provider = RocksDbStateStore::new(directory.path(), false, false);
    let scope = StorageScope::new("one").nested(&StorageScope::new("two"));
    let other_scope = StorageScope::new("one/two");
    let indexes = provider
        .create_scoped_indexes(&scope, &owner())
        .await
        .unwrap();
    commit_node(&indexes.set, 1).await;
    drop(indexes);
    let indexes = provider
        .create_scoped_indexes(&scope, &owner())
        .await
        .unwrap();
    assert_eq!(committed_node(&indexes.set).await, Some(1));
    let other = provider
        .create_scoped_indexes(&other_scope, &owner())
        .await
        .unwrap();
    assert_eq!(committed_node(&other.set).await, None);
}

#[tokio::test]
async fn unversioned_nested_storage_is_rejected_before_new_scope_creation() {
    let directory = tempfile::tempdir().unwrap();
    let old = directory
        .path()
        .join("computation-v1")
        .join("old-graph")
        .join("old-query");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("CURRENT"), b"preserved old manifest").unwrap();
    let provider = RocksDbStateStore::new(directory.path(), false, false);
    let Err(error) = provider
        .create_scoped_indexes(&StorageScope::new("new-scope"), &owner())
        .await
    else {
        panic!("old storage must reject");
    };
    assert!(error.to_string().contains("unversioned RocksDB storage"));
    assert_eq!(
        std::fs::read(old.join("CURRENT")).unwrap(),
        b"preserved old manifest"
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

/// Every file under the folder, with its bytes.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let (mut files, mut folders) = (BTreeMap::new(), vec![folder.to_owned()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("a folder") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).expect("a file");
                files.insert(path, bytes);
            }
        }
    }
    files
}

/// Who goes back to the program that wrote the folder finds all of its data.
#[tokio::test]
async fn a_folder_of_an_older_format_is_neither_opened_nor_erased() {
    let directory = tempfile::tempdir().unwrap();
    let store = testing::provider(directory.path());
    let indexes = store.create_indexes("graph", &owner()).await.unwrap();
    commit_node(indexes.indexes(), 1).await;
    indexes.cleanup().unwrap().shutdown().await.unwrap();
    drop(indexes);
    let format = directory.path().join(".drasi-rocksdb-identity-format");
    std::fs::write(format, "drasi-rocksdb-identity-v2\n").unwrap();
    let before = files(directory.path());

    let opened = store.create_indexes("graph", &owner()).await.map(drop);
    let of_it = StorageOwner {
        scope: "graph".to_owned(),
        owner: owner(),
    };
    let erased = store.erase_owner(&of_it).await;
    for refused in [opened, erased] {
        let refused = refused.unwrap_err().to_string();
        assert!(
            refused.contains("use an empty directory or matching binaries"),
            "{refused}"
        );
    }
    assert!(files(directory.path()) == before, "a file has changed");
}

#[tokio::test]
async fn database_owner_cannot_change_when_its_directory_is_renamed() {
    let directory = tempfile::tempdir().unwrap();
    let provider = RocksDbStateStore::new(directory.path(), false, false);
    drop(provider.create_indexes(&owner()).await.unwrap());
    let other = ComponentId::try_new("00000000-0000-0000-0000-000000000002").unwrap();
    std::fs::rename(
        directory.path().join(owner().as_str()),
        directory.path().join(other.as_str()),
    )
    .unwrap();
    let Err(error) = provider.create_indexes(&other).await else {
        panic!("different owner must reject");
    };
    assert!(error
        .to_string()
        .contains("identity format or owner does not match"));
}

#[tokio::test]
async fn long_structured_scopes_use_bounded_paths_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let provider = RocksDbStateStore::new(directory.path(), false, false);
    let scope = StorageScope::new("namespace".repeat(1000));
    let indexes = provider
        .create_scoped_indexes(&scope, &owner())
        .await
        .unwrap();
    commit_node(&indexes.set, 41).await;
    drop(indexes);
    let indexes = provider
        .create_scoped_indexes(&scope, &owner())
        .await
        .unwrap();
    assert_eq!(committed_node(&indexes.set).await, Some(41));
}
