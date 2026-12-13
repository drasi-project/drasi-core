// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::plugins::output::reads::Fence;
use drasi_plugin_sdk::{__host::transport::export_operation, output_reads::Outcome, wire};
use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
};

struct Scenario {
    replies: Mutex<VecDeque<Vec<u8>>>,
    acknowledged: Arc<Mutex<Vec<u64>>>,
    released: Arc<AtomicUsize>,
}

unsafe extern "C" fn fake_release(state: *mut std::ffi::c_void) {
    let scenario = unsafe { Box::from_raw(state.cast::<Scenario>()) };
    scenario.released.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "C" fn fake_next(
    state: *mut std::ffi::c_void,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    let scenario = unsafe { &*state.cast::<Scenario>() };
    let request: WireNext =
        wire::decode(unsafe { std::slice::from_raw_parts(input.data, input.len) }).unwrap();
    scenario
        .acknowledged
        .lock()
        .unwrap()
        .push(request.acknowledged);
    let reply = scenario.replies.lock().unwrap().pop_front();
    let operation = match reply {
        Some(reply) => export_operation(async move { Ok(reply) }, None),
        None => export_operation(std::future::pending::<Result<Vec<u8>, Failure>>(), None),
    };
    unsafe { std::ptr::write(out, operation) };
    abi::Status::ok()
}

static VTABLE: ext::OutputFollowLeaseVtable = ext::OutputFollowLeaseVtable {
    header: abi::Header::new::<ext::OutputFollowLeaseVtable>(),
    release: Some(fake_release),
    next: Some(fake_next),
    snapshot_page: None,
};

struct Fixture {
    follow: PluginFollow,
    owner: GraphProducerIdentity,
    acknowledged: Arc<Mutex<Vec<u64>>>,
    released: Arc<AtomicUsize>,
}

/// Each call is another numbering of its output, as each start of a producer is.
fn next_incarnation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn producer(component: &str) -> GraphProducerIdentity {
    let owner = ComponentId::try_new("2b3ece9c-f37f-5c0d-a27c-3188619c6edc").unwrap();
    let component_id = if component == "component" {
        ComponentId::try_new("0b42dc44-5ffd-5636-8c14-64a9594fd816").unwrap()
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
        900 + logical,
        None,
    )
    .unwrap();
    GraphProducerProgress::annotate(&mut envelope, identity, logical).unwrap();
    envelope
}

fn fixture(replies: Vec<Vec<u8>>) -> Fixture {
    let owner = producer("component");
    let acknowledged = Arc::new(Mutex::new(Vec::new()));
    let released = Arc::new(AtomicUsize::new(0));
    let state = Box::into_raw(Box::new(Scenario {
        replies: Mutex::new(replies.into()),
        acknowledged: acknowledged.clone(),
        released: released.clone(),
    }));
    let lease = unsafe {
        LeaseHandle::new(ext::OutputFollowLeaseHandle {
            state: state.cast(),
            vtable: &VTABLE,
        })
    }
    .unwrap();
    let schema = GraphChangeCodec::schema();
    let codec = Arc::new(wire::codec(std::slice::from_ref(&schema)).unwrap());
    let context = Arc::new(Context {
        endpoint: OutputEndpoint::new(
            ComponentId::try_new("0b42dc44-5ffd-5636-8c14-64a9594fd816").unwrap(),
            PortId::try_new("out").unwrap(),
        ),
        capability: OutputCapability::SnapshotFollow,
        schema,
        codec,
        fence: Arc::new(Fence::new()),
    });
    Fixture {
        follow: PluginFollow {
            lease,
            context,
            generation: 0,
            cursor: OutputCursor::try_new(owner.clone(), 0).unwrap(),
            observed: 0,
        },
        owner,
        acknowledged,
        released,
    }
}

fn item(fixture: &Fixture, index: u64, envelope: &ChangeEnvelope) -> Vec<u8> {
    wire::encode(&Outcome::Ok(WireFollowItem {
        index,
        envelope: Cow::Owned(fixture.follow.context.codec.encode(envelope).unwrap()),
    }))
    .unwrap()
}

fn fixture_with_items(items: &[(u64, u64)]) -> Fixture {
    let fixture = fixture(Vec::new());
    let replies = items
        .iter()
        .map(|(index, logical)| item(&fixture, *index, &envelope(&fixture.owner, *logical)))
        .collect::<VecDeque<_>>();
    let state = unsafe { &*fixture.follow.lease.0.state.cast::<Scenario>() };
    *state.replies.lock().unwrap() = replies;
    fixture
}

#[tokio::test(flavor = "current_thread")]
async fn items_are_acknowledged_only_after_they_are_returned() {
    let mut fixture = fixture_with_items(&[(1, 1), (2, 3)]);
    let owner = fixture.owner.clone();
    assert_eq!(
        GraphProducerProgress::from_envelope(&fixture.follow.next().await.unwrap())
            .unwrap()
            .unwrap()
            .identity(),
        &owner
    );
    let second = fixture.follow.next().await.unwrap();
    assert_eq!(
        GraphProducerProgress::from_envelope(&second)
            .unwrap()
            .unwrap()
            .sequence(),
        3
    );
    assert_eq!(*fixture.acknowledged.lock().unwrap(), [0, 1]);
    assert_eq!(fixture.released.load(Ordering::SeqCst), 0);
    let released = fixture.released.clone();
    drop(fixture.follow);
    assert_eq!(released.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_rejected_reply_is_not_acknowledged_so_it_can_be_resent() {
    let mut fixture = fixture(Vec::new());
    let good = item(&fixture, 1, &envelope(&fixture.owner, 1));
    let state = unsafe { &*fixture.follow.lease.0.state.cast::<Scenario>() };
    // First reply is garbage, then the same item arrives again.
    *state.replies.lock().unwrap() = VecDeque::from([vec![0xc1], good]);
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Invalid(_))
    ));
    assert!(fixture.follow.next().await.is_ok());
    assert_eq!(*fixture.acknowledged.lock().unwrap(), [0, 0]);
}

#[tokio::test(flavor = "current_thread")]
async fn skipped_repeated_foreign_and_unordered_items_are_rejected() {
    for (name, items) in [
        ("skipped index", vec![(2u64, 1u64)]),
        ("repeated index", vec![(1, 1), (1, 2)]),
        ("unordered sequence", vec![(1, 2), (2, 2)]),
    ] {
        let mut fixture = fixture_with_items(&items);
        let mut failed = false;
        for _ in 0..items.len() {
            failed = fixture.follow.next().await.is_err();
        }
        assert!(failed, "{name} was accepted");
    }
    let mut fixture = fixture_with_items(&[]);
    let foreign = producer("component");
    let reply = item(&fixture, 1, &envelope(&foreign, 1));
    let state = unsafe { &*fixture.follow.lease.0.state.cast::<Scenario>() };
    state.replies.lock().unwrap().push_back(reply);
    let Err(OutputReadError::EpochChanged { requested, current }) = fixture.follow.next().await
    else {
        panic!("another epoch's output must be a typed epoch change")
    };
    assert_eq!((*requested, *current), (fixture.owner.clone(), foreign));
}

#[tokio::test(flavor = "current_thread")]
async fn typed_lease_errors_and_limits_are_preserved() {
    let mut fixture = fixture(Vec::new());
    let encode = |outcome: Outcome<()>| wire::encode(&outcome).unwrap();
    let state = unsafe { &*fixture.follow.lease.0.state.cast::<Scenario>() };
    for outcome in [
        Outcome::LeaseExpired,
        Outcome::Gap {
            requested: 4,
            oldest: None,
            latest: 9,
        },
        Outcome::Limit("too large".into()),
        Outcome::NotReady("busy".into()),
    ] {
        state.replies.lock().unwrap().push_back(encode(outcome));
    }
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::LeaseExpired)
    ));
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Gap {
            requested: 4,
            oldest: None,
            latest: 9
        })
    ));
    let Err(OutputReadError::Failed(error)) = fixture.follow.next().await else {
        panic!("a limit must stay an explicit failure")
    };
    assert!(error
        .downcast_ref::<drasi_plugin_sdk::output_reads::OutputReadLimit>()
        .is_some());
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::NotReady(_))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn retirement_ends_a_pending_next_and_every_later_one() {
    let mut fixture = fixture(Vec::new());
    let fence = fixture.follow.context.fence.clone();
    {
        let pending = fixture.follow.next();
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut pending)
                .await
                .is_err()
        );
        fence.advance();
        assert!(matches!(pending.await, Err(OutputReadError::Retired)));
    }
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Retired)
    ));
    fence.retire();
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Retired)
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn another_stream_and_an_exhausted_index_are_errors_not_panics() {
    let mut fixture = fixture(Vec::new());
    let other_stream = GraphProducerIdentity::new(
        "scope".into(),
        "graph".into(),
        ComponentId::try_new("0b42dc44-5ffd-5636-8c14-64a9594fd816").unwrap(),
        StreamId::try_new("component/other").unwrap(),
        fixture.owner.incarnation(),
        true,
    )
    .unwrap();
    let wrong = item(&fixture, 1, &envelope(&other_stream, 1));
    let right = item(&fixture, 1, &envelope(&fixture.owner, 1));
    let state = unsafe { &*fixture.follow.lease.0.state.cast::<Scenario>() };
    state.replies.lock().unwrap().push_back(wrong);
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Invalid(_))
    ));
    assert_eq!(fixture.follow.observed, 0);

    fixture.follow.observed = u64::MAX;
    state.replies.lock().unwrap().push_back(right);
    assert!(matches!(
        fixture.follow.next().await,
        Err(OutputReadError::Invalid(_))
    ));
    assert_eq!(fixture.follow.observed, u64::MAX);
}
