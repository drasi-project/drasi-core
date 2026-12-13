// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;
use std::num::NonZeroUsize;

fn component() -> ComponentId {
    ComponentId::try_new("00000000000000000000000000000001").expect("fixture UUID")
}

#[test]
fn entries_are_tagged_by_their_camel_case_kind() {
    let entries = [
        (
            ResourceEntry::MemoryIndexes {
                enable_archive: false,
            },
            json!({"kind": "memoryIndexes"}),
        ),
        (
            ResourceEntry::MemoryIndexes {
                enable_archive: true,
            },
            json!({"kind": "memoryIndexes", "enableArchive": true}),
        ),
        (
            ResourceEntry::Indexes {
                provider: ProviderReference::Instance("disk".into()),
                implementation: None,
                configuration_version: Some(2),
                temporary: true,
            },
            json!({"kind": "indexes", "provider": "disk", "configurationVersion": 2,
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
        (
            ResourceEntry::DeliveryProgress {
                component: component(),
            },
            json!({"kind": "deliveryProgress", "component": component().as_str()}),
        ),
        (
            ResourceEntry::DeliveryReaction(DeliveryReaction {
                failure_scope: drasi_core_types::interface::FailureMode::PowerLoss,
                max_streams: NonZeroUsize::MIN,
                receipts_per_stream: NonZeroUsize::MIN,
            }),
            json!({"kind": "deliveryReaction", "failureScope": "powerLoss",
                "maxStreams": 1, "receiptsPerStream": 1}),
        ),
        (
            ResourceEntry::Qos {
                channel: QosChannelSettings {
                    stream: crate::data::StreamId::try_new("source/out").expect("stream"),
                    capacity: NonZeroUsize::MIN,
                    durable: true,
                    retention: QosRetention::PruneOldest,
                    max_entry_bytes: None,
                },
                provider: Some("disk".into()),
                recovery: None,
            },
            json!({"kind": "qos", "provider": "disk", "channel": {"stream": "source/out",
                "capacity": 1, "durable": true, "retention": "pruneOldest"}}),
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
        json!({"kind": "memoryIndexes", "archive": true}),
        json!({"kind": "deliveryReaction", "failureScope": "processRestart",
            "maxStreams": 1, "receiptsPerStream": 1, "extra": 1}),
        json!({"kind": "qos", "channel": {"stream": "s", "capacity": 1, "durable": false,
            "retention": "backpressure", "limit": 1}}),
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
    assert!(!custom.resolved_by_drasi_lib());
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

#[test]
fn only_drasi_lib_objects_are_resolved_by_drasi_lib() {
    assert!(ResourceEntry::Inspection {}.resolved_by_drasi_lib());
    assert!(ResourceEntry::ConfigurationJournal {}.resolved_by_drasi_lib());
    assert!(ResourceEntry::Scheduling {
        component: component()
    }
    .resolved_by_drasi_lib());
    assert!(ResourceEntry::QueryRecovery {
        component: component(),
        port: crate::data::PortId::try_new("out").expect("port"),
    }
    .resolved_by_drasi_lib());
    assert!(!ResourceEntry::QueryCatalog {}.resolved_by_drasi_lib());
    assert_eq!(ResourceEntry::QueryCatalog {}.kind_name(), "queryCatalog");
}

#[test]
fn qos_entry_size_limit_defaults_to_the_journal_constant() {
    let mut channel = QosChannelSettings {
        stream: crate::data::StreamId::try_new("s").expect("stream"),
        capacity: NonZeroUsize::MIN,
        durable: false,
        retention: QosRetention::Backpressure,
        max_entry_bytes: None,
    };
    assert_eq!(channel.entry_byte_limit().get(), 64 * 1024 * 1024);
    channel.max_entry_bytes = NonZeroUsize::new(1024);
    assert_eq!(channel.entry_byte_limit().get(), 1024);
}
