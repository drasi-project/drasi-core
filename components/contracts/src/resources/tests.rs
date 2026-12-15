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
        (
            ResourceEntry::DeliveryReaction(DeliveryReaction {
                max_streams: NonZeroUsize::MIN,
                receipts_per_stream: NonZeroUsize::MIN,
            }),
            json!({"kind": "deliveryReaction", "maxStreams": 1, "receiptsPerStream": 1}),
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
        json!({"kind": "memoryStateStore", "archive": true}),
        json!({"kind": "deliveryReaction", "maxStreams": 1, "receiptsPerStream": 1, "extra": 1}),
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
fn failure_scope_is_refused_as_an_unknown_field() {
    let channel = json!({"stream": "s", "capacity": 1, "durable": true,
        "retention": "backpressure"});
    for (accepted, recovery) in [
        (
            json!({"kind": "deliveryReaction", "maxStreams": 1, "receiptsPerStream": 1}),
            None,
        ),
        (
            json!({"kind": "qos", "channel": channel,
                "recovery": {"kind": "replay", "receiptCapacity": 1}}),
            Some("recovery"),
        ),
        (
            json!({"kind": "qos", "channel": channel, "recovery": {"kind": "admission",
                "component": "00000000-0000-0000-0000-000000000001",
                "maxProducers": 1, "receiptsPerProducer": 1}}),
            Some("recovery"),
        ),
    ] {
        serde_json::from_value::<ResourceEntry>(accepted.clone()).expect("accepted");
        let mut refused = accepted;
        let target = match recovery {
            Some(key) => &mut refused[key],
            None => &mut refused,
        };
        target["failureScope"] = json!("processRestart");
        let error = serde_json::from_value::<ResourceEntry>(refused.clone())
            .expect_err("failureScope must be refused");
        assert!(
            error.to_string().contains("unknown field `failureScope`"),
            "{refused}: {error}"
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
    assert!(!ResourceEntry::Middleware {}.resolved_by_drasi_lib());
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
