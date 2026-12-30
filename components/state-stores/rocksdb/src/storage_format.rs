// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    io::Write,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use drasi_core::interface::IndexError;
use drasi_core_types::{ComponentId, StorageScope};
use serde_json::Value;

use crate::IndexDb;

const ROOT_MARKER: &str = ".drasi-rocksdb-identity-format";
const STAGED_PREFIX: &str = ".drasi-rocksdb-identity-format.staged-";
/// The format of a root and, as [`VERSION`], of each of its databases. Both
/// change with any change to the stored keys or values:
///
/// - 3: sorted-set keys hold the value as an order-preserving `f64`.
/// - 2: sorted-set keys held a truncated value that misordered negative
///   fractions; such keys cannot be converted.
const ROOT_FORMAT: &[u8] = b"drasi-rocksdb-identity-v3\n";
const DATABASE_MARKER: &[u8] = b"\0drasi:storage-identity-format";
const VERSION: u32 = 3;

const REBUILD: &str =
    "delete that directory to rebuild its data, or use the Drasi version that wrote it";

fn incompatible(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())
}

pub(crate) fn prepare_root(root: &Path) -> Result<(), IndexError> {
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(root)?;
        let marker = root.join(ROOT_MARKER);
        let validate = |bytes: Vec<u8>| {
            if bytes == ROOT_FORMAT {
                Ok(())
            } else {
                let format = |bytes| String::from_utf8_lossy(bytes).trim_end().to_owned();
                Err(incompatible(format!(
                    "unsupported RocksDB storage format '{}' in {}: this version reads only '{}'; {REBUILD}",
                    format(&bytes),
                    root.display(),
                    format(ROOT_FORMAT),
                )))
            }
        };
        match std::fs::read(&marker) {
            Ok(bytes) => return validate(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for entry in std::fs::read_dir(root)? {
            let name = entry?.file_name();
            // A concurrent preparer's staged marker is not existing storage.
            let staged = name
                .to_str()
                .is_some_and(|name| name.starts_with(STAGED_PREFIX));
            if name != ROOT_MARKER && !staged {
                return match std::fs::read(&marker) {
                    Ok(bytes) => validate(bytes),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(incompatible(
                        "unversioned RocksDB storage; use an empty directory or matching binaries",
                    )),
                    Err(error) => Err(error),
                };
            }
        }
        // Publish the marker atomically: a concurrent preparer either finds
        // no marker or the complete one, never a created-but-unwritten file.
        // Every preparer stages the same constant, so a replacing rename is
        // harmless.
        static STAGED: AtomicU64 = AtomicU64::new(0);
        let staged = root.join(format!(
            "{STAGED_PREFIX}{}-{}",
            std::process::id(),
            STAGED.fetch_add(1, Ordering::Relaxed)
        ));
        let published = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged)?;
            file.write_all(ROOT_FORMAT)?;
            file.sync_all()?;
            std::fs::rename(&staged, &marker)?;
            std::fs::File::open(root)?.sync_all()
        })();
        if published.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        published?;
        validate(std::fs::read(marker)?)
    })();
    result.map_err(IndexError::other)
}

pub(crate) fn verify_database(
    db: &IndexDb,
    scope: &StorageScope,
    component: &ComponentId,
    columns: &[String],
) -> Result<(), IndexError> {
    let expected = serde_json::to_vec(&(VERSION, scope, component)).map_err(IndexError::other)?;
    match db.get(DATABASE_MARKER).map_err(IndexError::other)? {
        Some(stored) if stored == expected => return Ok(()),
        Some(stored) => {
            let version =
                serde_json::from_slice::<(u32, Value, Value)>(&stored).map(|(version, ..)| version);
            if let Ok(version) = version {
                if version != VERSION {
                    return Err(IndexError::other(incompatible(format!(
                        "the RocksDB database directory of component {component} has storage format {version}: this version reads only {VERSION}; {REBUILD}"
                    ))));
                }
            }
            return Err(IndexError::other(incompatible(
                "RocksDB identity format or owner does not match the requested scope and component",
            )));
        }
        None => {}
    }
    for column in columns {
        let cf = db.cf_handle(column).ok_or(IndexError::CorruptedData)?;
        if db
            .iterator_cf(&cf, rocksdb::IteratorMode::Start)
            .next()
            .transpose()
            .map_err(IndexError::other)?
            .is_some()
        {
            return Err(IndexError::other(incompatible(
                "nonempty RocksDB database has no current identity format",
            )));
        }
    }
    let mut options = rocksdb::WriteOptions::default();
    options.set_sync(true);
    db.put_opt(DATABASE_MARKER, expected, &options)
        .map_err(IndexError::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Queries sharing a RocksDB root are initialized concurrently; none may
    /// observe the marker between its creation and its contents.
    #[test]
    fn concurrent_preparers_never_observe_a_partial_root_marker() {
        for _ in 0..50 {
            let root = tempfile::tempdir().unwrap();
            let barrier = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                let workers: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            barrier.wait();
                            prepare_root(root.path())
                        })
                    })
                    .collect();
                for worker in workers {
                    worker.join().unwrap().expect("prepare shared root");
                }
            });
            assert_eq!(
                std::fs::read(root.path().join(ROOT_MARKER)).unwrap(),
                ROOT_FORMAT
            );
            let entries: Vec<_> = std::fs::read_dir(root.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(
                entries,
                [std::ffi::OsString::from(ROOT_MARKER)],
                "no staged file remains"
            );
        }
    }

    #[test]
    fn a_different_root_format_is_still_refused() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(ROOT_MARKER),
            b"drasi-rocksdb-identity-v1\n",
        )
        .unwrap();
        assert!(prepare_root(root.path()).is_err());
    }
}
