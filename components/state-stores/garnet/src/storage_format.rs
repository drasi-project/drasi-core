// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_core::interface::IndexError;
use redis::{aio::MultiplexedConnection, AsyncCommands};

const FORMAT_KEY: &str = "drasi:storage-identity-format";
const FORMAT_VERSION: u32 = 2;

/// The prefixes of the keys this crate writes. Every such key is
/// `<prefix>:{<partition>}…`, where the hash tag is the owner's storage key
/// ([`drasi_core::interface::StorageScope::component_key`]).
const KEY_PREFIXES: [&str; 10] = [
    "ei",
    "eai",
    "archive",
    "ari",
    "fqi",
    "ss",
    "outbox",
    "outbox_data",
    "live",
    "metadata",
];

/// The partition (hash tag) of a key this crate writes, or `None` for any
/// other key.
pub(crate) fn partition_of(key: &str) -> Option<&str> {
    let (prefix, rest) = key.split_once(":{")?;
    if !KEY_PREFIXES.contains(&prefix) {
        return None;
    }
    let (partition, _) = rest.split_once('}')?;
    Some(partition)
}

fn incompatible() -> IndexError {
    crate::failure::permanent(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "unsupported Garnet identity storage format; use an empty database or matching binaries",
    ))
}

pub(crate) async fn ensure_current(connection: &MultiplexedConnection) -> Result<(), IndexError> {
    let mut connection = connection.clone();
    let version: Option<u32> = connection
        .get(FORMAT_KEY)
        .await
        .map_err(crate::failure::redis)?;
    if let Some(version) = version {
        return if version == FORMAT_VERSION {
            Ok(())
        } else {
            Err(incompatible())
        };
    }
    let mut cursor = 0u64;
    loop {
        let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("COUNT")
            .arg(256)
            .query_async(&mut connection)
            .await
            .map_err(crate::failure::redis)?;
        if keys.iter().any(|key| partition_of(key).is_some()) {
            let version: Option<u32> = connection
                .get(FORMAT_KEY)
                .await
                .map_err(crate::failure::redis)?;
            return if version == Some(FORMAT_VERSION) {
                Ok(())
            } else {
                Err(incompatible())
            };
        }
        cursor = next;
        if cursor == 0 {
            break;
        }
    }
    let _: bool = connection
        .set_nx(FORMAT_KEY, FORMAT_VERSION)
        .await
        .map_err(crate::failure::redis)?;
    let version: u32 = connection
        .get(FORMAT_KEY)
        .await
        .map_err(crate::failure::redis)?;
    if version != FORMAT_VERSION {
        return Err(incompatible());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::partition_of;

    #[test]
    fn only_keys_this_crate_writes_have_a_partition() {
        for (key, partition) in [
            ("ei:{p}:0:a", Some("p")),
            ("outbox_data:{p}:query:61", Some("p")),
            ("live:{p}", Some("p")),
            ("ss:{p}:seq:source", Some("p")),
            ("other:{p}", None),
            ("ei:p", None),
            ("ei:{p", None),
            ("drasi:storage-identity-format", None),
        ] {
            assert_eq!(partition_of(key), partition, "{key}");
        }
    }
}
