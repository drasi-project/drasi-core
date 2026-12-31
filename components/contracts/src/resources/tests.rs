// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;

#[test]
fn entries_are_tagged_by_their_camel_case_kind() {
    let entries = [
        (
            ResourceEntry::MemoryStateStore {
                enable_archive: false,
            },
            json!({"kind": "memoryStateStore"}),
        ),
        (
            ResourceEntry::MemoryStateStore {
                enable_archive: true,
            },
            json!({"kind": "memoryStateStore", "enableArchive": true}),
        ),
        (
            ResourceEntry::StateStore {
                provider: ProviderReference::Instance("disk".into()),
                implementation: None,
                configuration_version: Some(2),
                temporary: true,
            },
            json!({"kind": "stateStore", "provider": "disk", "configurationVersion": 2,
                "temporary": true}),
        ),
        (
            ResourceEntry::Processing {
                publication: QueryPublicationMode::NonAtomic,
            },
            json!({"kind": "processing", "publication": "nonAtomic"}),
        ),
        (
            ResourceEntry::Configuration {},
            json!({"kind": "configuration"}),
        ),
    ];
    for (entry, expected) in entries {
        assert_eq!(serde_json::to_value(&entry).expect("serialize"), expected);
        assert_eq!(
            serde_json::from_value::<ResourceEntry>(expected).expect("deserialize"),
            entry
        );
    }
}

#[test]
fn unknown_fields_and_kinds_are_refused() {
    for refused in [
        json!({"kind": "configuration", "secrets": {"token": "literal"}}),
        json!({"kind": "memoryStateStore", "archive": true}),
        json!({"kind": "qos"}),
        json!({"kind": "sharedQos"}),
        json!({"kind": "sharedStorage"}),
        json!({"kind": "retainedHistory"}),
        json!({"kind": "deliveryReaction"}),
        json!({"kind": "unknownKind"}),
    ] {
        assert!(
            serde_json::from_value::<ResourceEntry>(refused.clone()).is_err(),
            "{refused} must be refused"
        );
    }
}

#[test]
fn custom_kinds_must_be_qualified() {
    let custom = ResourceEntry::custom("acme.storage/vault", json!({"anything": [1]}))
        .expect("qualified name");
    assert_eq!(custom.kind_name(), "acme.storage/vault");
    assert_eq!(
        serde_json::to_value(&custom).expect("serialize"),
        json!({"kind": "custom", "name": "acme.storage/vault", "config": {"anything": [1]}})
    );
    for name in ["vault", "/vault", "acme/", "acme/a/b", "acme/a b", ""] {
        assert_eq!(
            ResourceEntry::custom(name, json!({})),
            Err(ResourceEntryError::UnqualifiedCustomKind { name: name.into() })
        );
    }
    let deserialized: ResourceEntry =
        serde_json::from_value(json!({"kind": "custom", "name": "unqualified"}))
            .expect("structure");
    assert!(deserialized.validate().is_err());
}
