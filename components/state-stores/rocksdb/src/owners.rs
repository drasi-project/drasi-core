// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owners of a RocksDB root: one database directory per scope and
//! owner. A directory named by its storage key maps back to its owner; a
//! key longer than one path segment is hashed
//! ([`crate::plugin::storage_directory`]), so the root keeps an owner
//! manifest for those: an append-only file of JSON lines, each one short
//! enough to be appended atomically, so processes sharing a root never lose
//! each other's entries. A torn last line is ignored.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{BufRead, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use drasi_contracts::sync::MutexExt;
use drasi_core::interface::IndexError;
use drasi_core_types::{ComponentId, StorageScope};

pub(crate) const LONG_IDENTIFIERS: &str = ".drasi-long-identifiers-v1";
pub(crate) const MANIFEST: &str = ".drasi-owner-manifest-v1";

enum Line {
    Add {
        directory: String,
        scope: StorageScope,
        owner: ComponentId,
    },
    Remove {
        directory: String,
    },
}

impl Line {
    fn encode(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&match self {
            Self::Add {
                directory,
                scope,
                owner,
            } => {
                serde_json::json!({"add": {"directory": directory, "scope": scope, "owner": owner}})
            }
            Self::Remove { directory } => serde_json::json!({"remove": {"directory": directory}}),
        })
    }

    fn decode(line: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let (operation, fields) = value.as_object()?.iter().next()?;
        let directory = fields.get("directory")?.as_str()?.to_owned();
        match operation.as_str() {
            "add" => Some(Self::Add {
                directory,
                scope: serde_json::from_value(fields.get("scope")?.clone()).ok()?,
                owner: serde_json::from_value(fields.get("owner")?.clone()).ok()?,
            }),
            "remove" => Some(Self::Remove { directory }),
            _ => None,
        }
    }
}

/// The hashed directories this process has recorded, per root, so a
/// database opened again appends nothing.
fn recorded() -> &'static Mutex<HashMap<PathBuf, BTreeSet<String>>> {
    static RECORDED: OnceLock<Mutex<HashMap<PathBuf, BTreeSet<String>>>> = OnceLock::new();
    RECORDED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn append(root: &Path, line: &Line) -> std::io::Result<()> {
    // The leading newline ends a line a crash may have torn.
    let mut bytes = vec![b'\n'];
    bytes.extend(line.encode().map_err(std::io::Error::other)?);
    bytes.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(MANIFEST))?;
    file.write_all(&bytes)?;
    file.sync_all()
}

/// The hashed directories of `root` and their owners, as the manifest
/// records them.
pub(crate) fn read(root: &Path) -> std::io::Result<BTreeMap<String, (StorageScope, ComponentId)>> {
    let file = match std::fs::File::open(root.join(MANIFEST)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let mut owners = BTreeMap::new();
    for line in std::io::BufReader::new(file).lines() {
        let Some(line) = Line::decode(&line?) else {
            continue;
        };
        match line {
            Line::Add {
                directory,
                scope,
                owner,
            } => {
                owners.insert(directory, (scope, owner));
            }
            Line::Remove { directory } => {
                owners.remove(&directory);
            }
        }
    }
    Ok(owners)
}

/// Records the owner of a hashed directory before its database is created.
pub(crate) fn record(
    root: &Path,
    directory: &str,
    scope: &StorageScope,
    owner: &ComponentId,
) -> Result<(), IndexError> {
    let mut recorded = recorded()
        .lock_checked("RocksDB owner manifest")
        .map_err(IndexError::other)?;
    let known = recorded.entry(root.to_path_buf()).or_default();
    if known.contains(directory) {
        return Ok(());
    }
    if read(root).map_err(IndexError::other)?.get(directory)
        != Some(&(scope.clone(), owner.clone()))
    {
        append(
            root,
            &Line::Add {
                directory: directory.to_owned(),
                scope: scope.clone(),
                owner: owner.clone(),
            },
        )
        .map_err(IndexError::other)?;
    }
    known.insert(directory.to_owned());
    Ok(())
}

/// Removes a hashed directory's entry once its database is gone.
pub(crate) fn forget(root: &Path, directory: &str) -> Result<(), IndexError> {
    let mut recorded = recorded()
        .lock_checked("RocksDB owner manifest")
        .map_err(IndexError::other)?;
    if let Some(known) = recorded.get_mut(root) {
        known.remove(directory);
    }
    if read(root)
        .map_err(IndexError::other)?
        .contains_key(directory)
    {
        append(
            root,
            &Line::Remove {
                directory: directory.to_owned(),
            },
        )
        .map_err(IndexError::other)?;
    }
    Ok(())
}

/// The scope and owner a plain directory name encodes
/// ([`StorageScope::component_key`]), or `None` for any other name.
pub(crate) fn decode(name: &str) -> Option<(StorageScope, ComponentId)> {
    let mut rest = name.strip_prefix("drasi_scope_v1")?;
    let mut segments = Vec::new();
    loop {
        let tail = rest.strip_prefix('_')?;
        if let Ok(owner) = ComponentId::try_new(tail) {
            let scope =
                segments
                    .into_iter()
                    .fold(None::<StorageScope>, |scope, segment: String| {
                        let inner = StorageScope::new(segment);
                        Some(match scope {
                            Some(scope) => scope.nested(&inner),
                            None => inner,
                        })
                    })?;
            return (scope.component_key(&owner) == name).then_some((scope, owner));
        }
        let (length, after) = tail.split_once('_')?;
        let length: usize = length.parse().ok()?;
        let hex = after.get(..length.checked_mul(2)?)?;
        let bytes = (0..length)
            .map(|index| u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        segments.push(String::from_utf8(bytes).ok()?);
        rest = &after[hex.len()..];
    }
}

/// Every database directory of `root`: its scope and owner where known,
/// else its path relative to the root.
pub(crate) fn list(
    root: &Path,
) -> std::io::Result<(Vec<(StorageScope, ComponentId)>, Vec<String>)> {
    let mut owners = Vec::new();
    let mut unmapped = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((owners, unmapped))
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == LONG_IDENTIFIERS {
            continue;
        }
        match decode(&name) {
            Some(owner) => owners.push(owner),
            None => unmapped.push(name),
        }
    }
    let manifest = read(root)?;
    match std::fs::read_dir(root.join(LONG_IDENTIFIERS)) {
        Ok(entries) => {
            for entry in entries {
                let name = entry?.file_name().to_string_lossy().into_owned();
                match manifest.get(&name) {
                    Some(owner) => owners.push(owner.clone()),
                    None => unmapped.push(format!("{LONG_IDENTIFIERS}/{name}")),
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    owners.sort();
    unmapped.sort();
    Ok((owners, unmapped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(value: u128) -> ComponentId {
        ComponentId::from_uuid(uuid::Uuid::from_u128(value))
    }

    #[test]
    fn plain_directory_names_decode_to_their_scope_and_owner() {
        for scope in [
            StorageScope::new("computation").nested(&StorageScope::new("graph")),
            StorageScope::new("computation")
                .nested(&StorageScope::new("qos/5/inst/__drasi_lib_runtime__")),
            StorageScope::new("one"),
        ] {
            let key = scope.component_key(&owner(7));
            assert_eq!(decode(&key), Some((scope, owner(7))), "{key}");
        }
        for name in [
            "",
            "other",
            "drasi_scope_v1",
            "drasi_scope_v1_3_6162",
            "drasi_scope_v1_2_zz_00000000-0000-0000-0000-000000000007",
            &owner(7).to_string(),
        ] {
            assert_eq!(decode(name), None, "{name}");
        }
    }

    #[test]
    fn the_manifest_records_removes_and_survives_a_torn_line() {
        let root = tempfile::tempdir().unwrap();
        let scope = StorageScope::new("long");
        record(root.path(), "a", &scope, &owner(1)).unwrap();
        record(root.path(), "a", &scope, &owner(1)).unwrap();
        record(root.path(), "b", &scope, &owner(2)).unwrap();
        let text = std::fs::read_to_string(root.path().join(MANIFEST)).unwrap();
        assert_eq!(
            text.lines().filter(|line| !line.is_empty()).count(),
            2,
            "a repeated record appends nothing"
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(root.path().join(MANIFEST))
            .unwrap()
            .write_all(b"{\"add\":{\"direc")
            .unwrap();
        forget(root.path(), "a").unwrap();
        let read = read(root.path()).unwrap();
        assert_eq!(
            read.into_iter().collect::<Vec<_>>(),
            [("b".to_owned(), (scope, owner(2)))]
        );
    }
}
