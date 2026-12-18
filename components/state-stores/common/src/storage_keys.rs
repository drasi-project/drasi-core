// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The owner a stored partition belongs to. Both state stores name an
//! owner's partition by its storage key ([`StorageScope::component_key`]): a
//! RocksDB database directory and the hash tag of every Garnet key. A store's
//! inventory reads the scope and owner back from that key.

use drasi_core::{interface::StorageScope, ComponentId};

/// The scope and owner that a component key of a nonempty scope encodes, or
/// `None` for any other text, so a partition this crate's encoding did not
/// produce is never mistaken for one.
pub fn owner_of(key: &str) -> Option<(StorageScope, ComponentId)> {
    let mut rest = key.strip_prefix("drasi_scope_v1")?;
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
            return (scope.component_key(&owner) == key).then_some((scope, owner));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> ComponentId {
        ComponentId::try_new("00000000-0000-0000-0000-000000000007").unwrap()
    }

    #[test]
    fn component_keys_decode_to_their_scope_and_owner() {
        for scope in [
            StorageScope::new("computation").nested(&StorageScope::new("graph")),
            StorageScope::new("computation")
                .nested(&StorageScope::new("qos/5/inst/__drasi_lib_runtime__")),
            StorageScope::new("one"),
        ] {
            let key = scope.component_key(&owner());
            assert_eq!(owner_of(&key), Some((scope, owner())), "{key}");
        }
    }

    #[test]
    fn other_text_names_no_owner() {
        for key in [
            "",
            "other",
            "drasi_scope_v1",
            "drasi_scope_v1_3_6162",
            "drasi_scope_v1_2_zz_00000000-0000-0000-0000-000000000007",
            &owner().to_string(),
            &StorageScope::default().component_key(&owner()),
        ] {
            assert_eq!(owner_of(key), None, "{key}");
        }
    }
}
