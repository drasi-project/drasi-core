// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owners of a Garnet or Redis database. Every key of one owner carries
//! the owner's storage key as its hash tag (`<prefix>:{<partition>}…`), so a
//! scan of the database names every owner, and an erase deletes the keys of
//! one tag. The server keeps nothing else per owner.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Mutex, OnceLock},
};

use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{IndexError, StorageScope};
use drasi_core::ComponentId;
use redis::aio::MultiplexedConnection;

use crate::storage_format::partition_of;

/// Keys asked for per `SCAN` step.
const SCAN_COUNT: usize = 1000;
/// Keys deleted per `DEL`.
const DELETE_BATCH: usize = 500;

/// The partitions open in this process, with the number of bundles holding
/// each.
fn open() -> &'static Mutex<HashMap<String, usize>> {
    static OPEN: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    OPEN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One bundle's hold on its partition; the partition is open while any hold
/// on it lives.
pub(crate) struct Open {
    partition: String,
}

impl Open {
    pub(crate) fn hold(scope: &StorageScope, owner: &ComponentId) -> Result<Self, IndexError> {
        let partition = scope.component_key(owner);
        *open()
            .lock_checked("Garnet open partitions")
            .map_err(crate::failure::permanent)?
            .entry(partition.clone())
            .or_default() += 1;
        Ok(Self { partition })
    }

    fn is_open(partition: &str) -> Result<bool, IndexError> {
        Ok(open()
            .lock_checked("Garnet open partitions")
            .map_err(crate::failure::permanent)?
            .contains_key(partition))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut open = open().lock_recover();
        if let Some(count) = open.get_mut(&self.partition) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.partition);
            }
        }
    }
}

/// Every key of the database that matches `pattern`. A key that is not
/// UTF-8 was not written by this crate and is skipped.
pub(crate) async fn scan(
    connection: &MultiplexedConnection,
    pattern: &str,
) -> Result<Vec<String>, IndexError> {
    let mut connection = connection.clone();
    let mut keys = Vec::new();
    let mut cursor = 0u64;
    loop {
        let (next, batch): (u64, Vec<Vec<u8>>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(SCAN_COUNT)
            .query_async(&mut connection)
            .await
            .map_err(crate::failure::redis)?;
        keys.extend(
            batch
                .into_iter()
                .filter_map(|key| String::from_utf8(key).ok()),
        );
        cursor = next;
        if cursor == 0 {
            return Ok(keys);
        }
    }
}

/// The partitions of the database: the scope and owner of each partition
/// whose storage key decodes, and the others by their storage key.
pub(crate) async fn list(
    connection: &MultiplexedConnection,
) -> Result<(Vec<(StorageScope, ComponentId)>, Vec<String>), IndexError> {
    let mut owners = BTreeSet::new();
    let mut unmapped = BTreeSet::new();
    for key in scan(connection, "*:{*}*").await? {
        let Some(partition) = partition_of(&key) else {
            continue;
        };
        match drasi_state_store_common::storage_keys::owner_of(partition) {
            Some(owner) => {
                owners.insert(owner);
            }
            None => {
                unmapped.insert(partition.to_owned());
            }
        }
    }
    Ok((owners.into_iter().collect(), unmapped.into_iter().collect()))
}

/// Deletes every key of `owner`'s partition in `scope`. Idempotent; refused
/// for a database of another format, because the program that wrote it can come
/// back, and while a bundle of this process holds the partition.
pub(crate) async fn erase(
    connection: &MultiplexedConnection,
    scope: &StorageScope,
    owner: &ComponentId,
) -> Result<(), IndexError> {
    crate::storage_format::ensure_current(connection).await?;
    let partition = scope.component_key(owner);
    if Open::is_open(&partition)? {
        return Err(crate::failure::permanent(std::io::Error::new(
            std::io::ErrorKind::ResourceBusy,
            format!("Garnet partition {partition} is open in this process"),
        )));
    }
    let keys: Vec<String> = scan(connection, &format!("*:{{{partition}}}*"))
        .await?
        .into_iter()
        .filter(|key| partition_of(key) == Some(partition.as_str()))
        .collect();
    let mut connection = connection.clone();
    for batch in keys.chunks(DELETE_BATCH) {
        redis::cmd("DEL")
            .arg(batch)
            .query_async::<()>(&mut connection)
            .await
            .map_err(crate::failure::redis)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{erase, Open};
    use drasi_core::{interface::StorageScope, ComponentId};
    use redis::AsyncCommands as _;

    #[test]
    fn a_partition_is_open_while_any_bundle_holds_it() {
        let scope = StorageScope::new("owners-test");
        let owner = ComponentId::generate();
        let partition = scope.component_key(&owner);
        let first = Open::hold(&scope, &owner).unwrap();
        let second = Open::hold(&scope, &owner).unwrap();
        assert!(Open::is_open(&partition).unwrap());
        drop(first);
        assert!(Open::is_open(&partition).unwrap());
        drop(second);
        assert!(!Open::is_open(&partition).unwrap());
    }

    #[tokio::test]
    async fn nothing_of_an_older_format_is_erased() {
        let mut connection = crate::server_in_memory::connect().await;
        let (scope, owner) = (StorageScope::new("owners-test"), ComponentId::generate());
        let key = format!("ei:{{{}}}:0:node", scope.component_key(&owner));
        for (key, value) in [("drasi:storage-identity-format", 2), (&key, 1)] {
            let written: redis::RedisResult<()> = connection.set(key, value).await;
            written.unwrap();
        }
        let refused = erase(&connection, &scope, &owner).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("use an empty database or matching binaries"),
            "{refused}"
        );
        let kept: Option<u32> = connection.get(&key).await.unwrap();
        assert_eq!(kept, Some(1));
    }
}
