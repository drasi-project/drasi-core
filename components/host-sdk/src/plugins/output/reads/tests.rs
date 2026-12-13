// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::{
    __host::transport::export_operation,
    output_reads::{WireFrame, WireRecord},
    wire,
};
use std::{borrow::Cow, collections::BTreeMap, sync::atomic::AtomicUsize};

#[test]
fn update_fence_blocks_reads_until_metadata_is_refreshed() -> anyhow::Result<()> {
    let fence = Arc::new(Fence::new());
    let readers = PluginOutputReads {
        fence: fence.clone(),
        readers: OutputReaders::default(),
        queries: BTreeMap::new(),
    };
    let (before, _) = fence.enter()?;
    readers.begin_update();
    assert!(matches!(fence.enter(), Err(OutputReadError::NotReady(_))));
    assert!(!fence.is_current(before));
    readers.refresh_queries(&BTreeMap::new(), ComponentUpdateData::Preserve)?;
    readers.finish_update();
    let (after, _) = fence.enter()?;
    assert_ne!(before, after);
    assert!(fence.is_current(after));
    readers.retire();
    readers.finish_update();
    assert!(matches!(fence.enter(), Err(OutputReadError::Retired)));
    Ok(())
}

struct Scenario {
    reply: Vec<u8>,
    released: Arc<AtomicUsize>,
}

unsafe extern "C" fn fake_release(state: *mut std::ffi::c_void) {
    let scenario = unsafe { Box::from_raw(state.cast::<Scenario>()) };
    scenario.released.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn fake_request(
    state: *mut std::ffi::c_void,
    _code: u32,
    _input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    let reply = unsafe { &*state.cast::<Scenario>() }.reply.clone();
    unsafe { std::ptr::write(out, export_operation(async move { Ok(reply) }, None)) };
    abi::Status::ok()
}

static VTABLE: ext::OutputReadVtable = ext::OutputReadVtable {
    header: abi::Header::new::<ext::OutputReadVtable>(),
    release: Some(fake_release),
    request: Some(fake_request),
    transfer: None,
};

pub(crate) fn reader(reply: Vec<u8>, capability: OutputCapability) -> (Reader, Arc<AtomicUsize>) {
    let released = Arc::new(AtomicUsize::new(0));
    let state = Box::into_raw(Box::new(Scenario {
        reply,
        released: released.clone(),
    }));
    let handle = unsafe {
        ReadHandle::new(ext::OutputReadHandle {
            state: state.cast(),
            vtable: &VTABLE,
        })
    }
    .unwrap();
    let schema = GraphChangeCodec::schema();
    let codec = Arc::new(wire::codec(std::slice::from_ref(&schema)).unwrap());
    (
        Reader {
            handle,
            context: Context {
                endpoint: OutputEndpoint::new(
                    ComponentId::try_new("0a1c171a-8016-56dc-957c-1ccd5c7e2cf3").unwrap(),
                    PortId::try_new("out").unwrap(),
                ),
                capability,
                schema,
                codec,
                fence: Arc::new(Fence::new()),
            },
        },
        released,
    )
}

/// Each call is another numbering of its output, as each start of a producer is.
fn next_incarnation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn producer(component: &str) -> GraphProducerIdentity {
    let owner = ComponentId::try_new("b74c84a1-457f-5f17-8e90-599086fc4c64").unwrap();
    let component_id = if component == "component" {
        ComponentId::try_new("0a1c171a-8016-56dc-957c-1ccd5c7e2cf3").unwrap()
    } else {
        ComponentId::derive_owned(&owner, component).unwrap()
    };
    GraphProducerIdentity::new(
        "scope".into(),
        "graph".into(),
        component_id,
        StreamId::try_new(format!("{component}/out")).unwrap(),
        next_incarnation(),
        true,
    )
    .unwrap()
}

fn query_provider() -> PluginQueryProvider {
    let (reader, _) = reader(Vec::new(), OutputCapability::Snapshot);
    PluginQueryProvider {
        reader,
        observations: false,
        recovery_views: false,
        description: RwLock::new(drasi_contracts::QueryDescription {
            graph_id: "graph".into(),
            query: "MATCH (n) RETURN n".into(),
            language: GraphQueryLanguage::Cypher,
            execution: QueryExecutionSettings::default(),
            output_stream: StreamId::try_new("component/out").unwrap(),
            outbox_capacity: std::num::NonZeroUsize::new(8).unwrap(),
            bootstrap: false,
            auto_reset: false,
            volatile: false,
            configuration_hash: 17,
        }),
    }
}

fn query_envelope(
    producer: &GraphProducerIdentity,
    scope: &str,
    hash: u64,
    generation: u64,
) -> ChangeEnvelope {
    let component = producer.component_id();
    let mut envelope = QueryChangeCodec::encode_evaluation(
        None,
        component,
        SystemMetadata::new(producer.stream().clone(), 1),
        &ResultNodeProjector::try_new("dataset", None).unwrap(),
        &[
            drasi_core::evaluation::context::QueryPartEvaluationContext::Adding {
                after: BTreeMap::from([("value".into(), serde_json::json!(1).into())]),
                row_signature: 1,
            },
        ],
        QueryOutputMetadata {
            query_id: component.clone(),
            input_origin: None,
            timestamp: "2026-01-01T00:00:00Z".parse().unwrap(),
            metadata: Default::default(),
            profiling: None,
        },
    )
    .unwrap()
    .unwrap();
    QueryRecoveryIdentity::try_new(producer.graph_id(), component.clone(), hash, None)
        .unwrap()
        .with_construction_scope(scope)
        .unwrap()
        .annotate(&mut envelope, component)
        .unwrap();
    QueryChangeCodec::set_generation(&mut envelope, component, generation).unwrap();
    GraphProducerProgress::annotate(&mut envelope, producer, 1).unwrap();
    envelope
}

#[test]
fn query_replay_rejects_mismatched_metadata_and_transport_sequences() {
    let provider = query_provider();
    let owner = producer("component");
    let after = OutputCursor::try_new(owner.clone(), 0).unwrap();
    let replay = |envelope| {
        OutputReplay::try_new(after.clone(), after.at_sequence(1), vec![envelope]).unwrap()
    };
    let valid = query_envelope(&owner, "scope", 17, 3);
    assert!(provider.validate_replay(&replay(valid.clone()), 3).is_ok());
    for (name, envelope) in [
        ("configuration", query_envelope(&owner, "scope", 18, 3)),
        ("scope", query_envelope(&owner, "another-scope", 17, 3)),
        ("generation", query_envelope(&owner, "scope", 17, 4)),
        ("transport sequence", valid.reemit(77).unwrap()),
    ] {
        assert!(
            matches!(
                provider.validate_replay(&replay(envelope), 3),
                Err(OutputReadError::Invalid(_))
            ),
            "{name} was accepted"
        );
    }
}

#[test]
fn query_view_rejects_incoherent_heads_and_configuration() {
    let provider = query_provider();
    let head = OutputCursor::try_new(producer("component"), 0).unwrap();
    let reply = |snapshot_head: &OutputCursor, replay_head: &OutputCursor, hash| {
        wire::encode(&Outcome::Ok(WireQueryView {
            snapshot: WireSnapshot {
                cursor: WireCursor::new(snapshot_head),
                dataset: "dataset".into(),
                schema: GraphChangeCodec::schema().descriptor().clone(),
                records: Vec::new(),
            },
            retained: WireReplay {
                after: WireCursor::new(replay_head),
                head: WireCursor::new(replay_head),
                envelopes: Vec::new(),
            },
            generation: 3,
            config_hash: hash,
        }))
        .unwrap()
    };
    let (_, view) = provider.view_from(&reply(&head, &head, 17)).unwrap();
    assert_eq!(view.snapshot.generation, 3);
    assert_eq!(view.config_hash, 17);
    assert_eq!(view.incarnation, None);
    for bytes in [
        reply(&head, &head.at_sequence(1), 17),
        reply(&head, &head, 18),
        reply(
            &head,
            &OutputCursor::try_new(producer("component"), 0).unwrap(),
            17,
        ),
    ] {
        assert!(matches!(
            provider.view_from(&bytes),
            Err(OutputReadError::Invalid(_))
        ));
    }
}

fn envelope(identity: &GraphProducerIdentity, logical: u64) -> ChangeEnvelope {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    let mut envelope = GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("s", &logical.to_string()),
                    labels: Arc::from(Vec::<Arc<str>>::new()),
                    effective_from: 1,
                },
                properties: ElementPropertyMap::from(serde_json::json!({})),
            },
        },
        identity.stream().clone(),
        500 + logical,
        None,
    )
    .unwrap();
    GraphProducerProgress::annotate(&mut envelope, identity, logical).unwrap();
    envelope
}

fn element_record(name: &str) -> Record {
    use drasi_core::models::{ElementMetadata, ElementReference};
    GraphChangeCodec::element_record(&drasi_contracts::ElementImage::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("s", name),
            labels: Arc::from(Vec::<Arc<str>>::new()),
            effective_from: 1,
        },
        properties: BTreeMap::new(),
    })
    .unwrap()
}

fn wire_record(record: &Record, image: u32) -> WireRecord<'_> {
    WireRecord {
        namespace: Cow::Borrowed(record.identity().namespace()),
        identity: Cow::Borrowed(&record.identity().value()[..]),
        image,
        payload: Cow::Borrowed(&record.payload()[..]),
    }
}

fn snapshot_bytes(
    owner: &GraphProducerIdentity,
    schema: SchemaDescriptor,
    records: Vec<WireRecord<'_>>,
) -> Vec<u8> {
    wire::encode(&Outcome::Ok(WireSnapshot {
        cursor: WireCursor::new(&OutputCursor::try_new(owner.clone(), 4).unwrap()),
        dataset: "dataset".into(),
        schema,
        records,
    }))
    .unwrap()
}

#[test]
fn handle_is_released_exactly_once_even_after_rejected_replies() {
    let (reader, released) = reader(Vec::new(), OutputCapability::Snapshot);
    assert!(reader.snapshot_from(&[0xc1]).is_err());
    assert_eq!(released.load(Ordering::SeqCst), 0);
    drop(reader);
    assert_eq!(released.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_and_malformed_producer_buffers_are_explicit_errors() {
    let (oversized, released) = reader(
        vec![0u8; ext::MAX_READ_BYTES + 1],
        OutputCapability::Snapshot,
    );
    assert!(matches!(
        oversized.read(ext::operation::SNAPSHOT, &[]).await,
        Err(OutputReadError::Invalid(_))
    ));
    drop(oversized);
    assert_eq!(released.load(Ordering::SeqCst), 1);

    let (garbage, _) = reader(vec![0xc1, 0xff, 0x00], OutputCapability::Snapshot);
    let bytes = garbage.read(ext::operation::SNAPSHOT, &[]).await.unwrap();
    assert!(matches!(
        garbage.snapshot_from(&bytes),
        Err(OutputReadError::Invalid(_))
    ));
    let owner = producer("component");
    let record = element_record("a");
    let valid = snapshot_bytes(
        &owner,
        GraphChangeCodec::schema().descriptor().clone(),
        vec![wire_record(&record, 0)],
    );
    assert!(garbage.snapshot_from(&valid).is_ok());
    for cut in [1, valid.len() / 2, valid.len() - 1] {
        assert!(
            matches!(
                garbage.snapshot_from(&valid[..cut]),
                Err(OutputReadError::Invalid(_))
            ),
            "a truncated snapshot must not be accepted"
        );
    }
    let mut trailing = valid.clone();
    trailing.push(0xc0);
    assert!(garbage.snapshot_from(&trailing).is_err());
}

#[test]
fn snapshot_rejects_inconsistent_records_schema_and_owner() {
    let (reader, _) = reader(Vec::new(), OutputCapability::Snapshot);
    let owner = producer("component");
    let schema = GraphChangeCodec::schema().descriptor().clone();
    let (first, second) = (element_record("a"), element_record("b"));

    let complete = snapshot_bytes(
        &owner,
        schema.clone(),
        vec![wire_record(&first, 0), wire_record(&second, 0)],
    );
    let snapshot = reader.snapshot_from(&complete).unwrap();
    assert_eq!(snapshot.records().len(), 2);
    assert_eq!(snapshot.records().get(first.identity()), Some(&first));
    assert_eq!(snapshot.cursor().sequence(), 4);

    let duplicate = snapshot_bytes(
        &owner,
        schema.clone(),
        vec![wire_record(&first, 0), wire_record(&first, 0)],
    );
    let patch = snapshot_bytes(&owner, schema.clone(), vec![wire_record(&first, 1)]);
    let foreign_owner = snapshot_bytes(&producer("other"), schema.clone(), Vec::new());
    let other_schema = SchemaDescriptor::try_new(
        SchemaId::try_new("other.schema").unwrap(),
        SchemaVersion::try_new(1).unwrap(),
        "none",
        Bytes::from_static(b"definition"),
    )
    .unwrap();
    let foreign_schema = snapshot_bytes(&owner, other_schema, Vec::new());
    let too_many = snapshot_bytes(
        &owner,
        schema.clone(),
        (0..=ext::MAX_SNAPSHOT_RECORDS)
            .map(|_| wire_record(&first, 0))
            .collect(),
    );
    for (name, bytes) in [
        ("duplicate identity", duplicate),
        ("patch image", patch),
        ("another component's cursor", foreign_owner),
        ("another schema", foreign_schema),
        ("too many records", too_many),
    ] {
        assert!(
            matches!(
                reader.snapshot_from(&bytes),
                Err(OutputReadError::Invalid(_))
            ),
            "{name} was accepted"
        );
    }
}

fn replay_bytes(
    reader: &Reader,
    after: &OutputCursor,
    head: &OutputCursor,
    envelopes: &[ChangeEnvelope],
) -> Vec<u8> {
    wire::encode(&Outcome::Ok(WireReplay {
        after: WireCursor::new(after),
        head: WireCursor::new(head),
        envelopes: envelopes
            .iter()
            .map(|envelope| WireFrame {
                envelope: Cow::Owned(reader.codec.encode(envelope).unwrap()),
            })
            .collect(),
    }))
    .unwrap()
}

#[test]
fn replay_requires_logical_progress_and_the_complete_tail() {
    let (reader, _) = reader(Vec::new(), OutputCapability::Replay);
    let owner = producer("component");
    let after = OutputCursor::try_new(owner.clone(), 0).unwrap();
    let head = after.at_sequence(2);
    let (first, second) = (envelope(&owner, 1), envelope(&owner, 2));

    let complete = replay_bytes(&reader, &after, &head, &[first.clone(), second.clone()]);
    let replay = reader.replay_from(&complete, &after).unwrap();
    assert_eq!(replay.envelopes().len(), 2);
    // Transport sequences are independent of the committed cursor.
    assert_eq!(replay.envelopes()[0].system().sequence(), 501);

    let empty_at_head = replay_bytes(&reader, &head, &head, &[]);
    assert!(reader.replay_from(&empty_at_head, &head).is_ok());

    let missing_tail = replay_bytes(&reader, &after, &head, &[]);
    let partial_tail = replay_bytes(&reader, &after, &head, std::slice::from_ref(&first));
    let wrong_cursor = replay_bytes(&reader, &after, &head, &[first, second]);
    let foreign = envelope(&producer("other"), 1);
    let foreign_head = replay_bytes(&reader, &after, &head, &[foreign]);
    for (name, bytes, requested) in [
        ("missing tail", missing_tail, &after),
        ("partial tail", partial_tail, &after),
        (
            "another requested cursor",
            wrong_cursor,
            &after.at_sequence(1),
        ),
        ("foreign producer", foreign_head, &after),
    ] {
        assert!(
            matches!(
                reader.replay_from(&bytes, requested),
                Err(OutputReadError::Invalid(_))
            ),
            "{name} was accepted"
        );
    }
}

#[test]
fn typed_replay_errors_must_describe_the_requested_cursor() {
    let (reader, _) = reader(Vec::new(), OutputCapability::Replay);
    let owner = producer("component");
    let after = OutputCursor::try_new(owner.clone(), 3).unwrap();
    let encode = |outcome: Outcome<()>| wire::encode(&outcome).unwrap();

    let gap = reader.replay_from(
        &encode(Outcome::Gap {
            requested: 3,
            oldest: Some(5),
            latest: 9,
        }),
        &after,
    );
    assert!(matches!(
        gap,
        Err(OutputReadError::Gap {
            requested: 3,
            oldest: Some(5),
            latest: 9
        })
    ));
    let other_gap = reader.replay_from(
        &encode(Outcome::Gap {
            requested: 1,
            oldest: None,
            latest: 9,
        }),
        &after,
    );
    assert!(matches!(other_gap, Err(OutputReadError::Invalid(_))));

    let changed = producer("component");
    let epoch = reader.replay_from(
        &encode(Outcome::EpochChanged {
            requested: owner.clone(),
            current: changed.clone(),
        }),
        &after,
    );
    let Err(OutputReadError::EpochChanged { requested, current }) = epoch else {
        panic!("epoch change must stay typed")
    };
    assert_eq!((*requested, *current), (owner.clone(), changed));
    let inconsistent = reader.replay_from(
        &encode(Outcome::EpochChanged {
            requested: producer("component"),
            current: owner,
        }),
        &after,
    );
    assert!(matches!(inconsistent, Err(OutputReadError::Invalid(_))));
}
