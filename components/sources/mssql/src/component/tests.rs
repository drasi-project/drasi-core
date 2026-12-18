// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle, pause, stop, reconnect, erase and management against the
//! in-memory CDC database. Every wait is bounded so a regression fails
//! instead of hanging.

use super::*;
use drasi_mssql_common::capture::{
    memory::{lsn, MemoryDatabase},
    Cursor,
};
use drasi_plugin_sdk::contracts::{
    FailureKind, SourceProgressKey, SourceProgressProvider, SourceProgressSnapshot,
    SourceProgressUpdates,
};
use drasi_plugin_sdk::lifecycle::StopMode;
use drasi_plugin_sdk::lifecycle::{DisposeReason, OperationScope, StateIntent};
use drasi_plugin_sdk::types::interface::SourceCheckpoint;
use serde_json::json;
use std::future::Future;
use tokio::sync::watch;

const SOURCE_ID: &str = "585da1dd-2d7d-5cec-bcf7-e84ac13a88f8";
const OWNER: &str = "18f30619-401b-516d-805d-3b849c066b31";
const STEP: Duration = Duration::from_secs(10);

async fn step<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(STEP, future)
        .await
        .expect("test step timed out")
}

/// The source's single progress owner, as its query would publish it.
struct Progress {
    id: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl SourceProgressProvider for Progress {
    fn graph_id(&self) -> &str {
        "graph"
    }
    fn component_id(&self) -> &ComponentId {
        &self.id
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.state.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.state.subscribe()))
    }
}

/// The owner's state: `ready` and its committed cursor.
fn snapshot(ready: bool, cursor: Option<Cursor>) -> SourceProgressSnapshot {
    let mut state = SourceProgressSnapshot {
        ready,
        recovered: true,
        ..Default::default()
    };
    if let Some(cursor) = cursor {
        state.checkpoints.insert(
            SourceProgressKey::Source(ComponentId::try_new(SOURCE_ID).unwrap()),
            SourceCheckpoint::new(5, Some(cursor.encode().unwrap().into())),
        );
    }
    state
}

fn progress() -> Arc<Progress> {
    Arc::new(Progress {
        id: ComponentId::try_new(OWNER).unwrap(),
        state: watch::channel(Arc::new(snapshot(true, None))).0,
    })
}

struct Fixture {
    db: MemoryDatabase,
    progress: Arc<Progress>,
    source: MsSqlSource,
}

fn config(extra: serde_json::Value) -> MsSqlSourceConfig {
    let mut value = json!({
        "stream": "items/out", "database": "app", "user": "drasi", "password": "p",
        "pollIntervalMs": 5, "maxRows": 2, "reconnectBudgetMs": 5000
    });
    for (key, field) in extra.as_object().unwrap() {
        value[key] = field.clone();
    }
    MsSqlSourceConfig::from_value(&value).unwrap()
}

fn connectors(db: &MemoryDatabase) -> ConnectorFactory {
    let db = db.clone();
    Arc::new(move |_, _| Arc::new(db.clone()) as Arc<dyn CdcConnector>)
}

fn fixture_with(extra: serde_json::Value, identity_bound: bool) -> Fixture {
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    let progress = progress();
    let source = MsSqlSource::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        config(extra),
        SourceProgressView::new(progress.clone()),
        identity_bound,
        connectors(&db),
    )
    .unwrap();
    Fixture {
        db,
        progress,
        source,
    }
}

fn fixture() -> Fixture {
    fixture_with(json!({}), false)
}

fn scope(deadline: Option<Duration>) -> OperationScope {
    drasi_plugin_sdk::testing::contexts::scope_with_deadline("test", deadline)
}
fn start_ctx() -> StartContext {
    StartContext::new(scope(Some(STEP)), None)
}
fn pause_ctx(deadline: Duration) -> PauseContext {
    PauseContext::new(scope(Some(deadline)))
}
fn resume_ctx() -> ResumeContext {
    ResumeContext::new(scope(None))
}
fn stop_ctx(mode: StopMode, deadline: Duration) -> StopContext {
    StopContext::new(scope(Some(deadline)), mode)
}
fn dispose_ctx(intent: StateIntent, attempt: u32) -> DisposeContext {
    DisposeContext::new(scope(Some(STEP)), DisposeReason::Removal, intent, attempt).unwrap()
}

fn element_id(envelope: &OutputEnvelope) -> String {
    format!("{:?}", envelope.envelope.changes().operations()[0])
}

async fn next(source: &mut MsSqlSource) -> OutputEnvelope {
    step(source.next()).await.unwrap().expect("an envelope")
}

/// The CDC cursor of a progress-only record.
fn progress_cursor(envelope: &OutputEnvelope) -> Cursor {
    assert!(
        envelope.envelope.changes().operations().is_empty(),
        "expected a progress record"
    );
    Cursor::decode(
        envelope
            .envelope
            .system()
            .source_position()
            .expect("record position"),
    )
    .unwrap()
}

/// Publishes the owner's state, as its query would.
fn publish(f: &Fixture, state: SourceProgressSnapshot) {
    f.progress.state.send_replace(Arc::new(state));
}

/// Commits `cursor` for the owner, as its query would.
fn commit(f: &Fixture, cursor: Option<Cursor>) {
    publish(f, snapshot(true, cursor));
}

/// Starts a fresh source and commits its origin record for the owner, as
/// its query would; changes flow only after that.
async fn start_streaming(f: &mut Fixture) -> Cursor {
    step(f.source.start(&mut start_ctx())).await.unwrap();
    let origin = progress_cursor(&next(&mut f.source).await);
    commit(f, Some(origin.clone()));
    origin
}

async fn quiet(source: &mut MsSqlSource) -> bool {
    tokio::time::timeout(Duration::from_millis(100), source.next())
        .await
        .is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_every_change_once_across_pages_and_restarts_with_one_connection() {
    let mut f = fixture();
    let _origin = start_streaming(&mut f).await;
    assert!(
        step(f.source.start(&mut start_ctx())).await.is_err(),
        "second start refused"
    );
    for n in 1..=5 {
        f.db.change(7, 10 + n, 1, 2, n as i64, 0);
    }
    let mut seen = Vec::new();
    for _ in 0..5 {
        seen.push(element_id(&next(&mut f.source).await));
    }
    seen.dedup();
    assert_eq!(seen.len(), 5);
    assert_eq!(
        f.db.with(|s| s.connects),
        1,
        "one connection per activation"
    );
    let sequence = f.source.sequence();
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    assert_eq!(f.db.with(|s| (s.open_sessions, s.closed_sessions)), (0, 1));
    // Restart from the owner's committed cursor at LSN 13: replay 14, 15.
    let committed = Cursor::boundary(binding(&f).await, lsn(13));
    commit(&f, Some(committed));
    step(f.source.start(&mut start_ctx())).await.unwrap();
    next(&mut f.source).await;
    next(&mut f.source).await;
    assert!(
        quiet(&mut f.source).await,
        "nothing before the committed cursor replays"
    );
    assert!(
        f.source.sequence() > sequence,
        "sequences never repeat across activations"
    );
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
}

async fn binding(f: &Fixture) -> [u8; 32] {
    let mut session = f.db.connect().await.unwrap();
    let settings = f.source.settings().unwrap();
    Poller::open(session.as_mut(), &settings, SOURCE_ID)
        .await
        .unwrap()
        .catalog
        .binding
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_waits_for_the_in_flight_page_then_reads_nothing_until_resume() {
    let mut f = fixture();
    let _origin = start_streaming(&mut f).await;
    f.db.block();
    step(f.db.wait_blocked()).await;
    // The in-flight key read cannot finish before this deadline: the pause
    // is withdrawn and the source keeps running.
    let error = step(f.source.pause(&pause_ctx(Duration::from_millis(50))))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), FailureKind::Transient, "{error:#}");
    assert!(
        !f.source.pause.is_pause_requested(),
        "an expired pause is withdrawn"
    );
    f.db.release();
    step(f.source.pause(&pause_ctx(STEP))).await.unwrap();
    let queries = f.db.with(|s| s.key_queries);
    f.db.change(7, 20, 1, 2, 1, 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        f.db.with(|s| s.key_queries),
        queries,
        "no query runs while paused"
    );
    assert!(
        quiet(&mut f.source).await,
        "nothing is emitted while paused"
    );
    step(f.source.resume(&resume_ctx())).await.unwrap();
    next(&mut f.source).await;
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// A query blocked on an unresponsive server never holds a stop: `Drain`
/// abandons it at once and drops its connection, well within the deadline,
/// and the source restarts at its read cursor without losing a change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drain_stop_abandons_a_blocked_query_and_releases_its_connection() {
    let mut f = fixture();
    let origin = start_streaming(&mut f).await;
    f.db.change(7, 11, 1, 2, 1, 0);
    f.db.block();
    step(f.db.wait_blocked()).await;
    let started = Instant::now();
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the stop did not wait for the blocked query"
    );
    assert!(f.source.worker.is_none(), "nothing stays owned");
    assert_eq!(
        f.db.with(|s| (s.open_sessions, s.waiting)),
        (0, 0),
        "the blocked query and its connection are dropped"
    );
    f.db.release();
    commit(&f, Some(origin));
    step(f.source.start(&mut start_ctx())).await.unwrap();
    assert_eq!(
        lsn_of(&next(&mut f.source).await),
        lsn(11),
        "nothing is lost"
    );
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test]
async fn abort_stop_drops_the_connection_promptly_even_mid_query() {
    let mut f = fixture();
    let _origin = start_streaming(&mut f).await;
    f.db.block();
    step(f.db.wait_blocked()).await;
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    assert_eq!(f.db.with(|s| s.open_sessions), 0, "Abort drops the session");
    f.db.release();
    // The object starts again after Abort.
    step(f.source.start(&mut start_ctx())).await.unwrap();
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
}

#[tokio::test]
async fn cancelled_and_expired_starts_leave_nothing_running() {
    let mut f = fixture();
    let cancelled = scope(Some(STEP));
    cancelled.cancellation().cancel();
    let error = step(f.source.start(&mut StartContext::new(cancelled, None)))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), FailureKind::Cancelled);
    assert_eq!(f.db.with(|s| s.connects), 0);
    // An owner that never becomes ready: the start deadline expires.
    publish(&f, snapshot(false, None));
    let error = step(f.source.start(&mut StartContext::new(
        scope(Some(Duration::from_millis(50))),
        None,
    )))
    .await
    .unwrap_err();
    assert_eq!(error.kind(), FailureKind::Transient);
    assert!(f.source.worker.is_none());
    assert!(
        step(f.source.start(&mut start_ctx())).await.is_err(),
        "stop first"
    );
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    commit(&f, None);
    step(f.source.start(&mut start_ctx())).await.unwrap();
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transport_failures_reconnect_without_loss_and_permanent_failures_do_not() {
    let mut f = fixture();
    let _origin = start_streaming(&mut f).await;
    f.db.change(7, 11, 1, 2, 1, 0);
    next(&mut f.source).await;
    f.db.with(|s| {
        s.failing_queries = 2;
        s.failing_connects = 1;
    });
    f.db.change(7, 12, 1, 2, 2, 0);
    f.db.change(7, 13, 1, 2, 3, 0);
    let second = element_id(&next(&mut f.source).await);
    let third = element_id(&next(&mut f.source).await);
    assert_ne!(second, third);
    assert!(
        quiet(&mut f.source).await,
        "no duplicate after reconnecting"
    );
    assert!(f.db.with(|s| s.connects) >= 2, "the session was replaced");
    // A capture-instance change is typed and never reconnects.
    let connects = f.db.with(|s| s.connects);
    f.db.with(|s| {
        s.tables[0].capture.capture = "dbo_Items_v2".into();
        s.fingerprint += 1;
    });
    let error = step(f.source.next()).await.unwrap_err();
    assert!(
        matches!(
            drasi_plugin_sdk::contracts::source_failure(&error),
            Some(drasi_plugin_sdk::contracts::SourceFailure::SchemaChanged(_))
        ),
        "{error:#}"
    );
    assert_eq!(f.db.with(|s| s.connects), connects);
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_reconnect_budget_reports_the_transport_failure() {
    let mut f = fixture_with(json!({"reconnectBudgetMs": 0}), false);
    let _origin = start_streaming(&mut f).await;
    f.db.with(|s| s.failing_queries = 1);
    let error = step(f.source.next()).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("reconnectBudgetMs is 0"),
        "{error:#}"
    );
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// A stopping or restarting owner says "not ready": the source neither
/// fails nor waits for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_not_ready_owner_neither_holds_nor_fails_the_source() {
    let mut f = fixture();
    let origin = start_streaming(&mut f).await;
    publish(&f, snapshot(false, Some(origin.clone())));
    tokio::time::sleep(Duration::from_millis(30)).await;
    f.db.change(7, 20, 1, 2, 1, 0);
    assert_eq!(lsn_of(&next(&mut f.source).await), lsn(20));
    commit(&f, Some(origin));
    f.db.change(7, 21, 1, 2, 2, 0);
    assert_eq!(lsn_of(&next(&mut f.source).await), lsn(21));
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

/// The source numbers its changes above the reserved floor its port view
/// gave it at start. A floor raised while it runs does not move its
/// numbering (the view raises it from what the source sends), and a reset
/// during the activation fails the source instead of replaying under the old
/// cursor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_worker_numbers_above_its_starting_floor_and_fails_on_a_reset() {
    let mut f = fixture();
    let floor = 1_000;
    let mut reserved = snapshot(true, None);
    reserved
        .transport_sequences
        .insert(StreamId::try_new("items/out").unwrap(), floor);
    publish(&f, reserved);
    let origin = start_streaming(&mut f).await;
    f.db.change(7, 20, 1, 2, 1, 0);
    let change = next(&mut f.source).await;
    let sequence = change.envelope.system().sequence();
    assert!(
        sequence > floor,
        "numbering starts above the reserved floor"
    );
    let mut raised = snapshot(true, Some(origin.clone()));
    raised.transport_sequences.insert(
        StreamId::try_new("items/out").unwrap(),
        sequence + 1_000_000,
    );
    publish(&f, raised);
    tokio::time::sleep(Duration::from_millis(30)).await;
    f.db.change(7, 21, 1, 2, 2, 0);
    let next_change = next(&mut f.source).await;
    assert_eq!(
        next_change.envelope.system().sequence(),
        sequence + 1,
        "a floor raised while running does not move the numbering"
    );
    let mut reset = snapshot(true, Some(origin));
    reset.reset_generation += 1;
    publish(&f, reset);
    let error = step(f.source.next()).await.unwrap_err();
    assert!(format!("{error:#}").contains("reset"), "{error:#}");
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test]
async fn erase_removes_only_this_sources_orphan_markers_and_is_idempotent() {
    let mut f = fixture_with(json!({"barrierTable": "dbo.DrasiBarrier"}), false);
    let mine = markers::marker_prefix("graph", SOURCE_ID);
    let other = markers::marker_prefix("graph", OWNER);
    f.db.with(|s| {
        s.markers = Some(vec![
            markers::new_marker(&mine).unwrap(),
            markers::new_marker(&mine).unwrap().to_lowercase(),
            markers::new_marker(&other).unwrap(),
        ])
    });
    step(f.source.dispose(&dispose_ctx(StateIntent::Preserve, 1)))
        .await
        .unwrap();
    assert_eq!(f.db.with(|s| s.markers.as_ref().unwrap().len()), 3);
    for attempt in [1, 2] {
        step(f.source.dispose(&dispose_ctx(StateIntent::Erase, attempt)))
            .await
            .unwrap();
    }
    let left = f.db.with(|s| s.markers.clone().unwrap());
    assert_eq!(left.len(), 1);
    assert!(markers::owns(&other, &left[0]));
    // Without a barrier table the source owns nothing and connects nowhere.
    let mut plain = fixture();
    step(plain.source.dispose(&dispose_ctx(StateIntent::Erase, 1)))
        .await
        .unwrap();
    assert_eq!(plain.db.with(|s| s.connects), 0);
}

/// A provider-bound source reconstructed after a restart has never
/// started, so it holds no credentials of its own. An erasing dispose
/// connects with the credentials the host resolves for it; without them it
/// refuses (naming the manual cleanup) and never falls back to literals.
#[tokio::test]
async fn erase_authenticates_with_fresh_dispose_credentials_without_a_start() {
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    let mine = markers::marker_prefix("graph", SOURCE_ID);
    db.with(|s| s.markers = Some(vec![markers::new_marker(&mine).unwrap()]));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let connectors: ConnectorFactory = {
        let (db, seen) = (db.clone(), seen.clone());
        Arc::new(move |_, authentication: &Authentication| {
            seen.lock().unwrap().push(authentication.clone());
            Arc::new(db.clone()) as Arc<dyn CdcConnector>
        })
    };
    let mut source = MsSqlSource::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        config(json!({"barrierTable": "dbo.DrasiBarrier", "user": "", "password": null})),
        SourceProgressView::new(progress()),
        true,
        connectors,
    )
    .unwrap();
    let error = step(source.dispose(&dispose_ctx(StateIntent::Erase, 1)))
        .await
        .expect_err("no credentials to erase with");
    assert!(format!("{error:#}").contains("DELETE FROM"), "{error:#}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "connected without credentials"
    );
    let fresh =
        dispose_ctx(StateIntent::Erase, 2).with_credentials(Some(Credentials::UsernamePassword {
            username: "provider".into(),
            password: "fresh".into(),
        }));
    step(source.dispose(&fresh)).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        [Authentication::Sql {
            user: "provider".into(),
            password: "fresh".into(),
        }]
    );
    assert_eq!(db.with(|s| s.markers.as_ref().unwrap().len()), 0);
}

fn update(
    current: &MsSqlSourceConfig,
    proposed: &MsSqlSourceConfig,
    plan: &Assessment,
) -> ApplyUpdateRequest {
    let id = ComponentId::try_new(SOURCE_ID).unwrap();
    let request = drasi_plugin_sdk::testing::update_request(
        &crate::MsSqlChangesFactory,
        &id,
        current.to_value().unwrap(),
        proposed.to_value().unwrap(),
    );
    ApplyUpdateRequest {
        operation_id: "op".into(),
        request,
        plan: plan.plan().expect("supported plan"),
        live_facts: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_place_updates_need_a_completed_pause_and_restart_updates_a_stopped_source() {
    let mut f = fixture();
    let current = f.source.source_config().unwrap();
    let mut proposed = current.clone();
    proposed.settings.max_rows = 1;
    let request = update(&current, &proposed, &management::plan(&current, &proposed));
    step(f.source.start(&mut start_ctx())).await.unwrap();
    let pause = ApplyContext::new(scope(None), UpdateBoundary::Pause);
    assert!(
        step(f.source.apply(&pause, &request)).await.is_err(),
        "pause first"
    );
    step(f.source.pause(&pause_ctx(STEP))).await.unwrap();
    step(f.source.apply(&pause, &request)).await.unwrap();
    assert_eq!(f.source.configuration().unwrap()["maxRows"], 1);
    let stale = step(f.source.apply(&pause, &request)).await;
    assert!(
        stale.is_err(),
        "the current configuration no longer matches"
    );
    step(f.source.resume(&resume_ctx())).await.unwrap();
    let current = f.source.source_config().unwrap();
    let mut moved = current.clone();
    moved.settings.host = "sqlag-listener.corp".into();
    let restart = update(&current, &moved, &management::plan(&current, &moved));
    let stop = ApplyContext::new(scope(None), UpdateBoundary::Stop);
    assert!(
        step(f.source.apply(&stop, &restart)).await.is_err(),
        "stop first"
    );
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    step(f.source.apply(&stop, &restart)).await.unwrap();
    assert_eq!(
        f.source.configuration().unwrap()["host"],
        "sqlag-listener.corp"
    );
}

#[tokio::test]
async fn schema_reader_describes_while_alive_and_is_fenced_after_drop() {
    let f = fixture();
    let reader = f.source.source_schema_reader().unwrap();
    let again = f.source.source_schema_reader().unwrap();
    assert!(Arc::ptr_eq(&reader, &again), "stable at creation");
    let schema = step(reader.describe_schema()).await.unwrap().unwrap();
    assert_eq!(schema.nodes[0].label, "Items");
    drop(f);
    let error = step(reader.describe_schema()).await.unwrap_err();
    assert!(format!("{error:#}").contains("retired"));
}

#[tokio::test]
async fn activation_identities_replace_literals_and_tokens_are_access_tokens() {
    let mut f = fixture_with(json!({"user": "", "password": null}), true);
    assert!(
        step(f.source.start(&mut start_ctx())).await.is_err(),
        "needs credentials"
    );
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    let settings = f.source.settings().unwrap();
    let token = f
        .source
        .authentication(
            &settings,
            Some(Credentials::Token {
                username: String::new(),
                token: "eyJ".into(),
                expires_at_ms: None,
            }),
        )
        .unwrap();
    assert!(matches!(token, Authentication::AccessToken { .. }));
    let mut ctx = StartContext::new(
        scope(Some(STEP)),
        Some(Credentials::UsernamePassword {
            username: "provider".into(),
            password: "secret".into(),
        }),
    );
    step(f.source.start(&mut ctx)).await.unwrap();
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    let unbound = fixture();
    assert!(unbound
        .source
        .authentication(
            &settings,
            Some(Credentials::UsernamePassword {
                username: "u".into(),
                password: "p".into()
            })
        )
        .is_err());
}

#[test]
fn the_owner_resumes_at_its_cursor_and_fences_failures_resets_and_regressions() {
    let id = ComponentId::try_new(SOURCE_ID).unwrap();
    let stream = StreamId::try_new("items/out").unwrap();
    let at = |n: u64| Some(Cursor::boundary([7; 32], lsn(n)));
    let mut committed_progress = CommittedProgress::new(id.clone(), stream.clone());
    let fresh = committed_progress.observe(&snapshot(true, None)).unwrap();
    assert_eq!((fresh.committed, fresh.sequence), (None, 0));
    let mut committed = snapshot(true, at(4));
    committed.transport_sequences.insert(stream.clone(), 9);
    let observed = committed_progress.observe(&committed).unwrap();
    assert_eq!(observed.committed.unwrap().lsn, lsn(4));
    assert_eq!(observed.sequence, 9, "the transport floor");
    let not_ready = committed_progress.observe(&snapshot(false, at(4))).unwrap();
    assert_eq!(not_ready.sequence, 5, "the checkpoint's logical floor");
    assert!(
        committed_progress.observe(&snapshot(true, None)).is_err(),
        "a lost cursor"
    );
    let mut committed_progress = CommittedProgress::new(id.clone(), stream.clone());
    committed_progress.observe(&snapshot(true, at(4))).unwrap();
    assert!(
        committed_progress.observe(&snapshot(true, at(2))).is_err(),
        "regression"
    );
    let mut committed_progress = CommittedProgress::new(id.clone(), stream.clone());
    committed_progress.observe(&snapshot(true, at(3))).unwrap();
    let mut failed = snapshot(true, at(3));
    failed.failure = Some("x".into());
    assert!(committed_progress.observe(&failed).is_err(), "failure");
    let mut reset = snapshot(true, at(3));
    reset.reset_generation += 1;
    assert!(committed_progress.observe(&reset).is_err(), "reset");
    let mut committed_progress = CommittedProgress::new(id.clone(), stream);
    committed_progress.observe(&snapshot(true, at(3))).unwrap();
    let mut foreign = snapshot(true, None);
    foreign.checkpoints.insert(
        SourceProgressKey::Source(id),
        SourceCheckpoint::new(
            1,
            Some(Cursor::boundary([8; 32], lsn(3)).encode().unwrap().into()),
        ),
    );
    assert!(
        committed_progress.observe(&foreign).is_err(),
        "a cursor under another binding"
    );
}

/// A new source object over the same database and committed progress, as
/// after a process restart.
fn restarted(f: &Fixture, extra: serde_json::Value) -> MsSqlSource {
    MsSqlSource::new(
        ComponentId::try_new(SOURCE_ID).unwrap(),
        config(extra),
        SourceProgressView::new(f.progress.clone()),
        false,
        connectors(&f.db),
    )
    .unwrap()
}

fn lsn_of(envelope: &OutputEnvelope) -> [u8; 10] {
    Cursor::decode(
        envelope
            .envelope
            .system()
            .source_position()
            .expect("position"),
    )
    .unwrap()
    .lsn
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_origin_is_committed_first_and_survives_a_restart_with_a_new_source_object() {
    let mut f = fixture();
    f.db.with(|s| s.max_lsn = lsn(10));
    step(f.source.start(&mut start_ctx())).await.unwrap();
    let origin = progress_cursor(&next(&mut f.source).await);
    assert_eq!(
        origin.lsn,
        lsn(10),
        "startPosition current resolves the maximum LSN"
    );
    f.db.change(7, 11, 1, 2, 1, 0);
    assert!(
        quiet(&mut f.source).await,
        "no change is published before the owner committed the origin"
    );
    commit(&f, Some(origin));
    assert_eq!(lsn_of(&next(&mut f.source).await), lsn(11));
    // The process exits before the owner commits a change.
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    // The old object is gone, as after a process exit.
    let replacement = restarted(&f, json!({}));
    drop(std::mem::replace(&mut f.source, replacement));
    f.db.change(7, 12, 1, 2, 2, 0);
    f.db.with(|s| s.max_lsn = lsn(20));
    let mut source = restarted(&f, json!({}));
    step(source.start(&mut start_ctx())).await.unwrap();
    assert_eq!(lsn_of(&next(&mut source).await), lsn(11), "not re-resolved");
    assert_eq!(lsn_of(&next(&mut source).await), lsn(12), "downtime change");
    step(source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_before_the_owner_commits_the_origin_resolves_a_new_one() {
    let mut f = fixture();
    f.db.with(|s| s.max_lsn = lsn(10));
    step(f.source.start(&mut start_ctx())).await.unwrap();
    let origin = progress_cursor(&next(&mut f.source).await);
    assert_eq!(origin.lsn, lsn(10));
    f.db.change(7, 11, 1, 2, 1, 0);
    // The process dies before the owner commits the origin: nothing after it
    // was published.
    step(f.source.stop(&stop_ctx(StopMode::Abort, STEP)))
        .await
        .unwrap();
    // The old object is gone, as after a process exit.
    let replacement = restarted(&f, json!({}));
    drop(std::mem::replace(&mut f.source, replacement));
    f.db.with(|s| s.max_lsn = lsn(15));
    let mut source = restarted(&f, json!({}));
    step(source.start(&mut start_ctx())).await.unwrap();
    let origin = progress_cursor(&next(&mut source).await);
    assert_eq!(origin.lsn, lsn(15), "current is resolved again");
    f.db.change(7, 16, 1, 2, 2, 0);
    assert!(
        quiet(&mut source).await,
        "held until the owner commits the new origin"
    );
    commit(&f, Some(origin));
    assert_eq!(lsn_of(&next(&mut source).await), lsn(16));
    assert!(quiet(&mut source).await, "exactly the changes after it");
    step(source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_selected_tables_commit_progress_so_a_restart_survives_cdc_cleanup() {
    let mut f = fixture();
    f.source.set_idle_progress(Duration::from_millis(20));
    let origin = start_streaming(&mut f).await;
    // Unrelated tables keep the database busy; the selected table is idle.
    f.db.with(|s| s.max_lsn = lsn(40));
    let idle = progress_cursor(&next(&mut f.source).await);
    assert_eq!(idle.lsn, lsn(40));
    assert!(
        quiet(&mut f.source).await,
        "no further record until the maximum LSN moves again"
    );
    commit(&f, Some(idle));
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    // The old object is gone, as after a process exit.
    let replacement = restarted(&f, json!({}));
    drop(std::mem::replace(&mut f.source, replacement));
    f.db.cleanup(30);
    f.db.change(7, 41, 1, 2, 1, 0);
    let mut source = restarted(&f, json!({}));
    step(source.start(&mut start_ctx())).await.unwrap();
    assert_eq!(lsn_of(&next(&mut source).await), lsn(41));
    step(source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    // Without the idle record the committed origin is behind cleanup.
    commit(&f, Some(origin));
    let mut stranded = restarted(&f, json!({}));
    let error = step(stranded.start(&mut start_ctx())).await;
    let error = match error {
        Err(error) => format!("{error:#}"),
        Ok(()) => format!("{:#}", step(stranded.next()).await.unwrap_err()),
    };
    assert!(error.contains("CDC cleanup"), "{error}");
    let _ = step(stranded.stop(&stop_ctx(StopMode::Abort, STEP))).await;
}

mod conformance;
mod credentials;
mod subscribers;

/// A worker that outlives the stop deadline stays owned and the stop is
/// retryable, so a later stop joins it.
#[tokio::test]
async fn a_stop_past_its_deadline_keeps_the_worker_and_is_retryable() {
    let mut f = fixture();
    let (release, held) = tokio::sync::oneshot::channel::<()>();
    own_component_worker(&mut f.source.worker, async move {
        let _ = held.await;
        Ok(())
    })
    .unwrap();
    let error = step(
        f.source
            .stop(&stop_ctx(StopMode::Drain, Duration::from_millis(50))),
    )
    .await
    .expect_err("the held worker outlives the deadline");
    assert_eq!(error.kind(), FailureKind::Transient);
    assert!(f.source.worker.is_some(), "the worker stays owned");
    let _ = release.send(());
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .unwrap();
    assert!(f.source.worker.is_none());
}

async fn panics() -> Result<()> {
    panic!("the worker panicked")
}

/// The SDK reports a worker panic when it happens, so Stop does not report
/// it again; `next` reports it as the same retryable activation failure.
#[tokio::test]
async fn a_worker_panic_is_not_a_stop_failure_and_next_reports_it_retryable() {
    let mut f = fixture();
    own_component_worker(&mut f.source.worker, panics()).unwrap();
    step(f.source.stop(&stop_ctx(StopMode::Drain, STEP)))
        .await
        .expect("a reported panic is not a Stop failure");
    assert!(f.source.worker.is_none());

    let mut f = fixture();
    let (_, receiver) = tokio::sync::mpsc::channel(1);
    f.source.receiver = Some(receiver);
    own_component_worker(&mut f.source.worker, panics()).unwrap();
    let error = step(f.source.next())
        .await
        .expect_err("a panicked worker ends the output");
    assert_eq!(
        drasi_plugin_sdk::contracts::failure_kind(&error),
        Some(FailureKind::Transient),
        "{error:#}"
    );
}

/// Orphan pruning: through a live source, the markers of a removed source
/// (a candidate DrasiLib names) are listed and erased; a live source's and
/// a non-candidate's markers are never listed.
#[tokio::test]
async fn markers_of_a_removed_source_are_listed_and_erased_through_a_live_one() {
    use drasi_plugin_sdk::contracts::{OwnedStateEntry, OwnedStateQuery};
    use drasi_plugin_sdk::{wire::CreateRequest, Factory};
    let db = MemoryDatabase::new();
    let removed = ComponentId::generate();
    let unknown = ComponentId::generate();
    let prefix = |id: &str| markers::marker_prefix("graph", id);
    db.with(|s| {
        s.markers = Some(vec![
            markers::new_marker(&prefix(SOURCE_ID)).unwrap(),
            markers::new_marker(&prefix(removed.as_str())).unwrap(),
            markers::new_marker(&prefix(removed.as_str())).unwrap(),
            markers::new_marker(&prefix(unknown.as_str())).unwrap(),
        ])
    });
    let factory = crate::MsSqlChangesFactory;
    let configuration = json!({
        "stream": "items/out", "database": "app", "user": "drasi", "password": "p",
        "barrierTable": "dbo.DrasiBarrier"
    });
    let component = CreateRequest {
        id: ComponentId::try_new(SOURCE_ID).unwrap(),
        implementation: factory.metadata().implementation,
        configuration_version: 1,
        configuration,
        scope: Some(drasi_plugin_sdk::wire::Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 0,
        }),
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    };
    let query = OwnedStateQuery {
        live: vec![ComponentId::try_new(SOURCE_ID).unwrap()],
        candidates: vec![removed.clone(), ComponentId::generate()],
    };
    let entries = factory
        .list_markers(&component, &query, &connectors(&db))
        .await
        .unwrap();
    assert_eq!(
        entries,
        [OwnedStateEntry {
            key: prefix(removed.as_str()),
            owner: Some(removed.clone()),
        }]
    );
    let forged = OwnedStateEntry {
        key: prefix(SOURCE_ID),
        owner: Some(removed.clone()),
    };
    assert!(factory
        .erase_markers(&component, &forged, &connectors(&db))
        .await
        .is_err());
    for _ in 0..2 {
        factory
            .erase_markers(&component, &entries[0], &connectors(&db))
            .await
            .unwrap();
    }
    let left = db.with(|s| s.markers.clone().unwrap());
    assert_eq!(left.len(), 2);
    assert!(left
        .iter()
        .all(|token| !markers::owns(&prefix(removed.as_str()), token)));
    assert!(factory.metadata().capabilities.owned_state_inventory);
}
