// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Several subscribers on one running source, against the in-memory CDC
//! database: the source reads its port view (the oldest position its running
//! subscribers saved), a crash resumes there, a returning subscriber catches
//! up from CDC history on its own session, and lost history resets only that
//! subscriber. Nothing here restarts, delays or renumbers the live source
//! for the other subscribers.

use super::*;
use drasi_mssql_common::capture::catch_up::next_record;
use drasi_plugin_sdk::contracts::{BootstrapPreparation, SourceCatchUp};
use drasi_plugin_sdk::PluginSourceBootstrapCoordinator;

/// A subscriber as the graph's input progress keeps it: it takes a change
/// only when the source's ordering rule puts it after its saved position,
/// whose number must then be above its saved number.
struct Subscriber {
    saved: SourceCheckpoint,
    received: Vec<[u8; 10]>,
}

impl Subscriber {
    fn at(saved: SourceCheckpoint) -> Self {
        Self {
            saved,
            received: Vec::new(),
        }
    }

    fn from(envelope: &OutputEnvelope) -> Self {
        Self::at(checkpoint(envelope))
    }

    fn offer(&mut self, policy: &InputPositionPolicy, envelope: &OutputEnvelope) {
        self.offer_record(policy, &envelope.envelope);
    }

    fn offer_record(
        &mut self,
        policy: &InputPositionPolicy,
        record: &drasi_plugin_sdk::contracts::ChangeEnvelope,
    ) {
        let position = record.system().source_position().expect("position");
        let saved = self
            .saved
            .source_position
            .as_deref()
            .expect("saved position");
        if !policy.is_after(position, saved).unwrap() {
            return;
        }
        assert!(
            record.system().sequence() > self.saved.sequence,
            "a new position never regresses the subscriber's numbering"
        );
        self.saved = SourceCheckpoint::new(record.system().sequence(), Some(position.clone()));
        if !record.changes().operations().is_empty() {
            self.received.push(Cursor::decode(position).unwrap().lsn);
        }
    }
}

fn checkpoint(envelope: &OutputEnvelope) -> SourceCheckpoint {
    SourceCheckpoint::new(
        envelope.envelope.system().sequence(),
        envelope.envelope.system().source_position().cloned(),
    )
}

fn source_id() -> ComponentId {
    ComponentId::try_new(SOURCE_ID).unwrap()
}

/// The source's port view, as the graph publishes it: the oldest saved
/// position of the running subscribers and the reserved number floor.
fn view(oldest: &SourceCheckpoint, floor: u64) -> SourceProgressSnapshot {
    let mut state = snapshot(true, None);
    state
        .checkpoints
        .insert(SourceProgressKey::Source(source_id()), oldest.clone());
    state
        .transport_sequences
        .insert(StreamId::try_new("items/out").unwrap(), floor);
    state
}

/// Rebuilds the deleted group-minimum and crash-between-first-commits cases
/// as subscribers. Two subscribers saved different positions and a third
/// subscribed late with a snapshot. After a crash the source resumes at the
/// oldest saved position (the view's confirmation), numbering above the
/// reserved floor; each subscriber takes exactly the changes after its own
/// position, so the one further ahead sees no repeat and the late one skips
/// what its snapshot covered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_crash_each_subscriber_resumes_exactly_at_its_own_position() {
    let mut f = fixture();
    let origin = start_streaming(&mut f).await;
    for n in 1..=5 {
        f.db.change(7, 10 + n, 1, 2, n as i64, n as i64);
    }
    let mut live = Vec::new();
    for _ in 0..5 {
        live.push(next(&mut f.source).await);
    }
    let policy = f.source.input_position_policy().expect("ordering rule");
    let mut behind = Subscriber::from(&live[1]);
    let mut ahead = Subscriber::from(&live[4]);
    let binding = Cursor::decode(&origin.encode().unwrap()).unwrap().binding;
    let mut late = Subscriber::at(SourceCheckpoint::new(
        0,
        Some(Cursor::boundary(binding, lsn(14)).encode().unwrap().into()),
    ));
    let floor = live[4].envelope.system().sequence();
    publish(&f, view(&behind.saved, floor));
    // The process dies.
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    let replacement = restarted(&f, json!({}));
    drop(std::mem::replace(&mut f.source, replacement));
    f.db.change(7, 16, 1, 2, 6, 6);
    let mut source = restarted(&f, json!({}));
    step(source.start(&mut start_ctx())).await.unwrap();
    for _ in 0..4 {
        let envelope = next(&mut source).await;
        assert!(
            envelope.envelope.system().sequence() > floor,
            "numbered above the floor"
        );
        for subscriber in [&mut behind, &mut ahead, &mut late] {
            subscriber.offer(&policy, &envelope);
        }
    }
    assert!(quiet(&mut source).await, "resumed at the oldest position");
    assert_eq!(behind.received, [lsn(13), lsn(14), lsn(15), lsn(16)]);
    assert_eq!(
        ahead.received,
        [lsn(16)],
        "no repeat for the subscriber ahead"
    );
    assert_eq!(
        late.received,
        [lsn(15), lsn(16)],
        "the snapshot's rows are skipped"
    );
    step(source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

struct Subscribed {
    f: Fixture,
    coordinator: crate::coordinator::Coordinator,
}

/// A running source with a barrier table whose port view is its own, and its
/// coordinator over the same in-memory database.
async fn subscribed() -> Subscribed {
    let mut f = fixture_with(json!({"barrierTable": "dbo.DrasiBarrier"}), false);
    let view = Arc::new(Progress {
        id: source_id(),
        state: watch::channel(Arc::new(snapshot(true, None))).0,
    });
    f.progress = view.clone();
    f.source = restarted(&f, json!({"barrierTable": "dbo.DrasiBarrier"}));
    let mut request = drasi_plugin_sdk::testing::create_request(
        &crate::MsSqlChangesFactory,
        &source_id(),
        f.source.configuration().unwrap(),
    );
    request.scope = Some(drasi_plugin_sdk::wire::Scope {
        instance_id: "instance".into(),
        graph_id: "graph".into(),
        generation: 1,
    });
    let coordinator = crate::coordinator::Coordinator::new(
        &request,
        f.source.source_config().unwrap(),
        drasi_plugin_sdk::SourceBootstrapProgress::Single(SourceProgressView::new(view)),
    )
    .unwrap()
    .with_connectors(connectors(&f.db));
    Subscribed { f, coordinator }
}

fn reader(id: &ComponentId) -> SourceProgressView {
    SourceProgressView::new(Arc::new(Progress {
        id: id.clone(),
        state: watch::channel(Arc::new(snapshot(true, None))).0,
    }))
}

fn after(saved: &SourceCheckpoint) -> SourceCatchUp {
    SourceCatchUp::new(source_id(), saved)
}

/// A returning subscriber catches up from CDC history on its own session
/// while the live source keeps streaming to its siblings: the live source is
/// never restarted, delayed or renumbered. The catch-up replays the same
/// changes the live stream carried, numbered on from the subscriber's saved
/// sequence (never past the live numbering), up to the head it took at its
/// start; the subscriber then takes the live stream after that head.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_returning_subscriber_catches_up_while_the_source_streams_on_to_its_siblings() {
    let Subscribed { mut f, coordinator } = subscribed().await;
    let _origin = start_streaming(&mut f).await;
    for n in 1..=5 {
        f.db.change(7, 10 + n, 1, 2, n as i64, n as i64);
    }
    let mut live = Vec::new();
    for _ in 0..5 {
        live.push(next(&mut f.source).await);
    }
    let policy = f.source.input_position_policy().expect("ordering rule");
    let connects = f.db.with(|s| s.connects);
    // The subscriber stopped after the second change; its sibling ran on.
    let returning = ComponentId::try_new("c0bd2d4a-6b3c-5a0e-9f0f-3d3a0b1f2c11").unwrap();
    let mut subscriber = Subscriber::from(&live[1]);
    let mut sibling = Subscriber::from(&live[4]);
    let provider = coordinator
        .open_catch_up(
            &returning,
            reader(&returning),
            None,
            &after(&subscriber.saved),
        )
        .unwrap();
    assert_eq!(
        step(provider.prepare(None)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let mut replay = step(provider.snapshot(None)).await.unwrap();
    let first = step(next_record(&mut replay)).await.unwrap().unwrap();
    // Mid catch-up, the live source streams new changes to the sibling
    // without waiting.
    f.db.change(7, 16, 1, 2, 6, 6);
    f.db.change(7, 17, 1, 2, 7, 7);
    let later = [next(&mut f.source).await, next(&mut f.source).await];
    for envelope in &later {
        sibling.offer(&policy, envelope);
    }
    assert_eq!(sibling.received, [lsn(16), lsn(17)]);
    let mut records = vec![first];
    while let Some(record) = step(next_record(&mut replay)).await {
        records.push(record.unwrap());
    }
    for (record, original) in records.iter().zip(&live[2..]) {
        assert_eq!(
            record.system().source_position(),
            original.envelope.system().source_position()
        );
        assert_eq!(
            format!("{:?}", record.changes().operations()),
            format!("{:?}", original.envelope.changes().operations()),
            "the same change as the live stream carried"
        );
        assert!(record.system().sequence() <= original.envelope.system().sequence());
        subscriber.offer_record(&policy, record);
    }
    assert_eq!(subscriber.received, [lsn(13), lsn(14), lsn(15)]);
    let watermark = step(provider.complete_snapshot()).await.unwrap().remove(0);
    subscriber.saved = SourceCheckpoint::new(watermark.sequence, watermark.position.clone());
    // Its edge then carries the live stream: only what is after the head.
    for envelope in live.iter().chain(&later) {
        subscriber.offer(&policy, envelope);
    }
    assert_eq!(
        subscriber.received,
        [lsn(13), lsn(14), lsn(15), lsn(16), lsn(17)],
        "every change once"
    );
    step(provider.stop()).await.unwrap();
    drop(replay);
    assert_eq!(
        f.db.with(|s| (s.connects - connects, s.open_sessions)),
        (1, 1),
        "the catch-up used and closed its own session; the live one is untouched"
    );
    f.db.change(7, 18, 1, 2, 8, 8);
    assert_eq!(lsn_of(&next(&mut f.source).await), lsn(18));
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// When CDC cleanup passed a returning subscriber's position, its catch-up
/// asks for a reset (that subscriber alone resets or fails, as its recovery
/// policy says); a sibling's catch-up and the live source are unaffected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_history_resets_only_the_subscriber_that_needs_it() {
    let Subscribed { mut f, coordinator } = subscribed().await;
    let _origin = start_streaming(&mut f).await;
    for n in 1..=5 {
        f.db.change(7, 10 + n, 1, 2, n as i64, n as i64);
    }
    let mut live = Vec::new();
    for _ in 0..5 {
        live.push(next(&mut f.source).await);
    }
    f.db.cleanup(14);
    let (stale, recent) = (
        ComponentId::try_new("c0bd2d4a-6b3c-5a0e-9f0f-3d3a0b1f2c11").unwrap(),
        ComponentId::try_new("d1ce3e5b-7c4d-5b1f-8a10-4e4b1c2a3d22").unwrap(),
    );
    let gone = coordinator
        .open_catch_up(&stale, reader(&stale), None, &after(&checkpoint(&live[0])))
        .unwrap();
    assert_eq!(
        step(gone.prepare(None)).await.unwrap(),
        BootstrapPreparation::ResetRequired
    );
    let kept = coordinator
        .open_catch_up(
            &recent,
            reader(&recent),
            None,
            &after(&checkpoint(&live[3])),
        )
        .unwrap();
    assert_eq!(
        step(kept.prepare(None)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let mut replay = step(kept.snapshot(None)).await.unwrap();
    let record = step(next_record(&mut replay)).await.unwrap().unwrap();
    assert_eq!(
        Cursor::decode(record.system().source_position().unwrap())
            .unwrap()
            .lsn,
        lsn(15)
    );
    assert!(step(next_record(&mut replay)).await.is_none());
    for provider in [gone, kept] {
        step(provider.stop()).await.unwrap();
    }
    f.db.change(7, 16, 1, 2, 6, 6);
    assert_eq!(
        lsn_of(&next(&mut f.source).await),
        lsn(16),
        "the source streams on"
    );
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// The coordinator catches up only the subscriber whose own progress it is
/// given, and only for its own source.
#[tokio::test]
async fn catch_up_serves_only_the_subscriber_and_source_it_names() {
    let Subscribed { f, coordinator } = subscribed().await;
    assert!(coordinator.catches_up());
    let subscriber = ComponentId::try_new("c0bd2d4a-6b3c-5a0e-9f0f-3d3a0b1f2c11").unwrap();
    let other = ComponentId::try_new("d1ce3e5b-7c4d-5b1f-8a10-4e4b1c2a3d22").unwrap();
    let saved = SourceCheckpoint::new(
        1,
        Some(Cursor::boundary([7; 32], lsn(1)).encode().unwrap().into()),
    );
    assert!(coordinator
        .open_catch_up(&subscriber, reader(&other), None, &after(&saved))
        .is_err());
    let foreign = SourceCatchUp::new(other.clone(), &saved);
    assert!(coordinator
        .open_catch_up(&subscriber, reader(&subscriber), None, &foreign)
        .is_err());
    coordinator
        .open_catch_up(&subscriber, reader(&subscriber), None, &after(&saved))
        .unwrap();
    assert_eq!(f.db.with(|s| s.connects), 0, "opening performs no I/O");
}

/// Subscribing and unsubscribing only move the source's view: when the
/// oldest subscriber unsubscribes, the confirmation jumps ahead to the next
/// one; a new subscriber is held by the graph where the view stood. The
/// running source never restarts, fails, waits or renumbers for either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribing_and_unsubscribing_never_disturb_the_running_source() {
    let mut f = fixture();
    let _origin = start_streaming(&mut f).await;
    let mut emitted = Vec::new();
    for n in 1..=3 {
        f.db.change(7, 10 + n, 1, 2, n as i64, n as i64);
        emitted.push(next(&mut f.source).await);
    }
    let floor = emitted[2].envelope.system().sequence();
    // Two subscribers: the oldest saved the first change.
    publish(&f, view(&checkpoint(&emitted[0]), floor));
    f.db.change(7, 14, 1, 2, 4, 4);
    emitted.push(next(&mut f.source).await);
    // The oldest unsubscribes: the view confirms the other's position.
    publish(&f, view(&checkpoint(&emitted[2]), floor));
    f.db.change(7, 15, 1, 2, 5, 5);
    emitted.push(next(&mut f.source).await);
    // A new query subscribes; the graph holds the view where it stood.
    publish(&f, view(&checkpoint(&emitted[2]), floor));
    f.db.change(7, 16, 1, 2, 6, 6);
    emitted.push(next(&mut f.source).await);
    let sequences: Vec<_> = emitted
        .iter()
        .map(|envelope| envelope.envelope.system().sequence())
        .collect();
    assert!(
        sequences.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "one activation, numbered without a gap: {sequences:?}"
    );
    assert_eq!(
        emitted.iter().map(lsn_of).collect::<Vec<_>>(),
        (11..=16).map(lsn).collect::<Vec<_>>()
    );
    assert_eq!(
        f.db.with(|s| s.connects),
        1,
        "never reconnected or restarted"
    );
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}
