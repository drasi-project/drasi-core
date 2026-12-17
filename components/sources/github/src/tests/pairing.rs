// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source paired with its subscribers' bootstrap providers through its
//! coordinator: a new subscriber's snapshot at the journal head (after a
//! fresh read of GitHub), deliveries during it, a snapshot while the source
//! is stopped, a returning subscriber's catch-up, and the coordinator's
//! ownership and retirement.

use super::*;
use crate::coordinator::Coordinator;
use drasi_plugin_sdk::contracts::{
    BootstrapLabels, BootstrapPreparation, BootstrapWatermark, SourceCatchUp,
};
use drasi_plugin_sdk::{
    PluginSourceBootstrapCoordinator, ServiceBindings, SourceBootstrapLiveProgress,
    SourceBootstrapProgress,
};
use futures::StreamExt;

fn coordinator(request: &CreateRequest, port: &SourceProgressView) -> Arc<Coordinator> {
    Arc::new(
        Coordinator::new(
            request,
            parse(request).unwrap(),
            SourceBootstrapProgress::Single(port.clone()),
        )
        .unwrap(),
    )
}

fn source(
    coordinator: &Coordinator,
    request: &CreateRequest,
    port: &SourceProgressView,
) -> Result<GitHubSource> {
    coordinator.source(
        request,
        drasi_plugin_sdk::ControlSender::default(),
        SourceBootstrapLiveProgress::Single(port.clone()),
        ServiceBindings::none(),
    )
}

/// A new subscriber's snapshot: its changes and its handover.
async fn snapshot(
    coordinator: &Coordinator,
    query: &str,
    state: &State,
) -> (Vec<Change>, BootstrapWatermark) {
    let (_, progress) = View::new(query);
    let provider = coordinator.open(&id(query), progress, None).unwrap();
    assert_eq!(
        provider.prepare(Some(state)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let read = provider.snapshot(Some(state)).await.unwrap();
    let envelopes: Vec<ChangeEnvelope> = read.changes.map(|change| change.unwrap()).collect().await;
    let mut watermarks = provider.complete_snapshot().await.unwrap();
    if let Some(completed) = provider.completion_state().unwrap() {
        state.write(completed).await.unwrap();
    }
    provider.stop().await.unwrap();
    assert_eq!(watermarks.len(), 1);
    (
        envelopes.iter().flat_map(changes).collect(),
        watermarks.remove(0),
    )
}

/// Elements by ID: labels and properties.
type Graph = BTreeMap<String, (Vec<String>, BTreeMap<String, Value>)>;

fn apply(graph: &mut Graph, changes: impl IntoIterator<Item = Change>) {
    for change in changes {
        if change.kind == "delete" {
            graph.remove(&change.id);
        } else {
            graph.insert(change.id, (change.labels, change.properties));
        }
    }
}

fn store(dir: &Path) -> Arc<crate::store::Store> {
    crate::store::Store::open(
        &dir.join("github.redb"),
        &id(SOURCE_ID),
        crate::config::DEFAULT_MAX_JOURNAL_BYTES,
    )
    .unwrap()
}

/// What the source holds now.
fn held(dir: &Path) -> Graph {
    let mut graph = Graph::new();
    let (_, elements) = store(dir).snapshot(None).unwrap();
    apply(
        &mut graph,
        elements.into_iter().map(|(element, _)| {
            Change::of(SourceChange::Insert {
                element: element.to_element(SOURCE_ID, 0),
            })
        }),
    );
    graph
}

/// The journal's records after `after`, in order.
fn journal_after(dir: &Path, after: u64) -> Vec<Change> {
    let store = store(dir);
    store
        .records(after, store.bounds().head, usize::MAX)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|record| record.transaction.into_changes())
        .map(Change::of)
        .collect()
}

fn guid() -> String {
    Uuid::new_v4().to_string()
}

/// The paired kit, with the paired factory rebuilt from the protocol in
/// `drasi-github-common`, as the bootstrap crate builds it. An initialized
/// source that is not running serves its journal, so `session` reads a
/// journal an earlier source filled: all of it, and its issues alone.
pub(super) async fn paired_conformance(fake: &Arc<FakeGitHub>, dir: &Path) -> Result<()> {
    use drasi_plugin_sdk::testing::{PairedBootstrapConformance, SnapshotExpectation};
    let paired = drasi_plugin_sdk::PairedBootstrapFactory::new(
        "drasi.bootstrap-provider/github-coordinated",
        drasi_github_common::coordination_protocol(),
    );
    let pairing = PairedBootstrapConformance::new(&paired, &GitHubSourceFactory, SOURCE_ID)?;
    let config = configuration(dir, fake, free_port(), json!({}));
    pairing.declaration(&config).await?;
    pairing.coordinator_rules(&config).await?;
    let mut running = Running::start(&config).await;
    let issue = fake.open_issue(REPO, "journaled", &octocat());
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    running.stop().await;
    drop(running);
    let journal = held(dir);
    let issues = journal
        .values()
        .filter(|(labels, _)| labels.iter().any(|label| label == "Issue"))
        .count();
    assert_eq!(issues, 1);
    pairing
        .session(
            &config,
            &[
                SnapshotExpectation {
                    labels: None,
                    records: journal.len(),
                },
                SnapshotExpectation {
                    labels: Some(BootstrapLabels::new(["Issue"], Vec::<String>::new())?),
                    records: issues,
                },
            ],
        )
        .await?;
    pairing
        .handover(&config, &Probe { fake: fake.clone() })
        .await
}

#[tokio::test]
async fn a_new_subscriber_snapshots_githubs_current_state_at_the_journal_head() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let mut running = Running::run(source(&coordinator, &request, &view).unwrap(), port).await;
    let issue = fake.open_issue(REPO, "delivered", &octocat());
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    // A pull request GitHub never delivered: the snapshot reads it.
    let pull = fake.open_pull_request(REPO, "undelivered", &octocat(), "topic", &"a".repeat(40));
    let state = State::default();
    let (elements, handover) = snapshot(&coordinator, FIRST, &state).await;
    assert!(has(&elements, &issue_node(&issue), |_| true));
    assert!(has(&elements, &pull_node(&pull), |change| {
        change.property("title") == "undelivered"
    }));
    let head = store(dir.path()).bounds().head;
    assert_eq!(handover.sequence, head);
    assert_eq!(handover.source_id, Some(id(SOURCE_ID)));
    let (epoch, position) =
        crate::store::position_of(handover.position.as_deref().unwrap()).unwrap();
    assert_eq!((epoch, position), (store(dir.path()).epoch(), head));
    // What the read changed is journaled for every subscriber, too.
    running
        .until(|changes| has(changes, &pull_node(&pull), |_| true))
        .await;
    // Live changes follow the handover.
    let later = fake.open_issue(REPO, "later", &octocat());
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": later}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    running
        .until(|changes| has(changes, &issue_node(&later), |_| true))
        .await;
    let (sequence, _) = running
        .sent
        .iter()
        .find(|(_, changes)| has(changes, &issue_node(&later), |_| true))
        .unwrap();
    assert!(*sequence > handover.sequence);
    // A later subscriber's snapshot holds it, at a later head.
    let (elements, later_handover) = snapshot(&coordinator, SECOND, &State::default()).await;
    assert!(has(&elements, &issue_node(&later), |_| true));
    assert!(later_handover.sequence >= *sequence);
    // A completed handover is not replaced by another snapshot.
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    assert!(provider.prepare(Some(&state)).await.is_err());
    // Nor is an unfinished one saved for another graph, source or stream.
    let mut elsewhere: Value =
        serde_json::from_slice(&state.read().await.unwrap().unwrap()).unwrap();
    elsewhere["completed"] = json!(false);
    elsewhere["binding"] = json!("another binding");
    let other = State::default();
    other
        .write(Bytes::from(serde_json::to_vec(&elsewhere).unwrap()))
        .await
        .unwrap();
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    let refused = provider.prepare(Some(&other)).await.unwrap_err();
    assert!(format!("{refused:#}").contains("binding"), "{refused:#}");
}

#[tokio::test]
async fn deliveries_during_a_snapshot_are_neither_lost_nor_reordered() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let mut running = Running::run(source(&coordinator, &request, &view).unwrap(), port).await;
    let first = fake.open_issue(REPO, "first", &octocat());
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": first}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    running
        .until(|changes| has(changes, &issue_node(&first), |_| true))
        .await;
    // The snapshot's read of GitHub is held while deliveries arrive.
    let held_read = fake.hold_next();
    let snapshotting = {
        let coordinator = coordinator.clone();
        tokio::spawn(async move {
            let state = State::default();
            snapshot(&coordinator, FIRST, &state).await
        })
    };
    timeout(WAIT, async {
        while fake.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let second = fake.open_issue(REPO, "second", &octocat());
    let payload = fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": second}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    let labeled = fake.label_issue(REPO, 1, "bug");
    let payload = fake.payload(REPO, Some("labeled"), &octocat(), json!({"issue": labeled}));
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    held_read.notify_one();
    let (elements, handover) = timeout(WAIT, snapshotting).await.unwrap().unwrap();
    // The subscriber's graph: its snapshot, then the journal after its handover.
    running
        .until(|changes| {
            has(changes, &issue_node(&second), |_| true)
                && has(changes, &issue_node(&first), |change| {
                    change.property("labels") == &json!(["bug"])
                })
        })
        .await;
    let mut graph = Graph::new();
    apply(&mut graph, elements);
    apply(&mut graph, journal_after(dir.path(), handover.sequence));
    assert_eq!(graph, held(dir.path()));
    assert_eq!(graph[&issue_node(&first)].1["labels"], json!(["bug"]));
    assert!(graph.contains_key(&issue_node(&second)));
}

#[tokio::test]
async fn a_snapshot_while_the_source_is_stopped_serves_its_journal_and_the_start_read_follows() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let issue = fake.open_issue(REPO, "before", &octocat());
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(
        dir.path(),
        &fake,
        0,
        json!({"readOnStart": true}),
    ));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let mut source = source(&coordinator, &request, &view).unwrap();
    source.initialize(&contexts::initialize()).await.unwrap();
    let (elements, handover) = snapshot(&coordinator, FIRST, &State::default()).await;
    assert!(elements.is_empty());
    assert_eq!(handover.sequence, 0);
    let mut running = Running::run(source, port).await;
    running
        .until(|changes| {
            has(changes, &issue_node(&issue), |change| {
                change.kind == "insert"
            })
        })
        .await;
    assert!(running.sent[0].0 > handover.sequence);
}

#[tokio::test]
async fn an_interrupted_snapshot_never_completes_or_affects_a_later_one() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let issues: Vec<Value> = ["a", "b", "c"]
        .iter()
        .map(|title| fake.open_issue(REPO, title, &octocat()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(
        dir.path(),
        &fake,
        0,
        json!({"readOnStart": true}),
    ));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let mut running = Running::run(source(&coordinator, &request, &view).unwrap(), port).await;
    running
        .until(|changes| {
            issues
                .iter()
                .all(|issue| has(changes, &issue_node(issue), |_| true))
        })
        .await;
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    let state = State::default();
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let mut stale = provider.snapshot(Some(&state)).await.unwrap().changes;
    stale.next().await.unwrap().unwrap();
    // Unfinished: nothing completes.
    assert!(provider.completion_state().is_err());
    assert!(provider.complete_snapshot().await.is_err());
    // Stop, with the stream still held, stops and joins its reader.
    provider.stop().await.unwrap();
    assert!(stale.next().await.is_none_or(|item| item.is_err()));
    // The next read completes, and dropping the stale stream does not stop it.
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let read = provider.snapshot(Some(&state)).await.unwrap();
    drop(stale);
    let envelopes: Vec<ChangeEnvelope> = read.changes.map(|change| change.unwrap()).collect().await;
    let elements: Vec<Change> = envelopes.iter().flat_map(changes).collect();
    assert!(issues
        .iter()
        .all(|issue| has(&elements, &issue_node(issue), |_| true)));
    provider.complete_snapshot().await.unwrap();
    assert!(provider.completion_state().unwrap().is_some());
    provider.stop().await.unwrap();
    running.stop().await;
}

/// A snapshot its subscriber does not read within the deadline fails, and
/// never completes: the reader, ahead of the subscriber by at most its
/// buffer, stops at the deadline.
#[tokio::test]
async fn a_snapshot_not_read_in_time_fails_and_never_completes() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    // An issue is at least three elements: more than the reader buffers.
    let issues: Vec<Value> = (0..100)
        .map(|number| fake.open_issue(REPO, &format!("issue {number}"), &octocat()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(
        dir.path(),
        &fake,
        0,
        json!({"readOnStart": true}),
    ));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = Arc::new(
        Coordinator::new(
            &request,
            parse(&request).unwrap(),
            SourceBootstrapProgress::Single(view.clone()),
        )
        .unwrap()
        .with_read_deadline(Duration::from_millis(300)),
    );
    let mut running = Running::run(source(&coordinator, &request, &view).unwrap(), port).await;
    running
        .until(|changes| {
            issues
                .iter()
                .all(|issue| has(changes, &issue_node(issue), |_| true))
        })
        .await;
    let (_, progress) = View::new(FIRST);
    let provider = coordinator.open(&id(FIRST), progress, None).unwrap();
    let state = State::default();
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let read = provider.snapshot(Some(&state)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let items: Vec<Result<ChangeEnvelope>> = read.changes.collect().await;
    let failure = items.last().unwrap().as_ref().expect_err("the read fails");
    assert!(
        format!("{failure:#}").contains("was not read within 0.3 seconds"),
        "{failure:#}"
    );
    assert!(items.len() < held(dir.path()).len());
    assert!(provider.complete_snapshot().await.is_err());
    assert!(provider.completion_state().is_err());
    provider.stop().await.unwrap();
    running.stop().await;
}

#[tokio::test]
async fn a_returning_subscriber_catches_up_after_its_position_or_resets() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (port, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let mut running = Running::run(source(&coordinator, &request, &view).unwrap(), port).await;
    let mut nodes = Vec::new();
    let mut open = |title: &str| {
        let issue = fake.open_issue(REPO, title, &octocat());
        nodes.push(issue_node(&issue));
        fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}))
    };
    let first = open("first");
    assert_eq!(running.deliver("issues", &guid(), &first).await, 202);
    let state = State::default();
    let (_, handover) = snapshot(&coordinator, FIRST, &state).await;
    let saved = state.read().await.unwrap();
    // Missed while the subscriber was stopped.
    let second = open("second");
    let third = open("third");
    assert_eq!(running.deliver("issues", &guid(), &second).await, 202);
    assert_eq!(running.deliver("issues", &guid(), &third).await, 202);
    let wanted = nodes.clone();
    running
        .until(|changes| wanted.iter().all(|node| has(changes, node, |_| true)))
        .await;
    let head = store(dir.path()).bounds().head;
    let after = SourceCatchUp {
        source: id(SOURCE_ID),
        sequence: handover.sequence,
        position: handover.position.clone(),
    };
    let catch_up = |after: SourceCatchUp| {
        let (subscriber, progress) = View::new(FIRST);
        subscriber.confirm(store(dir.path()).epoch(), after.sequence);
        coordinator
            .open_catch_up(&id(FIRST), progress, None, &after)
            .unwrap()
    };
    let provider = catch_up(after.clone());
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let read = provider.snapshot(Some(&state)).await.unwrap();
    let envelopes: Vec<ChangeEnvelope> = read.changes.map(|change| change.unwrap()).collect().await;
    let sequences: Vec<u64> = envelopes.iter().map(sequence).collect();
    assert_eq!(
        sequences,
        ((handover.sequence + 1)..=head).collect::<Vec<_>>()
    );
    let caught: Vec<Change> = envelopes.iter().flat_map(changes).collect();
    assert!(has(&caught, &nodes[2], |_| true));
    let watermarks = provider.complete_snapshot().await.unwrap();
    assert_eq!(watermarks[0].sequence, head);
    // The subscriber's saved state is unchanged by a catch-up.
    assert_eq!(provider.completion_state().unwrap(), saved);
    provider.stop().await.unwrap();
    // Once the records after its position are retired, it resets instead.
    running.port.confirm(store(dir.path()).epoch(), head);
    timeout(WAIT, async {
        while store(dir.path()).bounds().retired < head {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let provider = catch_up(after.clone());
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::ResetRequired
    );
    // A position in another journal resets too.
    let elsewhere = SourceCatchUp {
        position: Some(crate::store::position(Uuid::new_v4(), handover.sequence).unwrap()),
        ..after
    };
    let provider = catch_up(elsewhere);
    assert_eq!(
        provider.prepare(Some(&state)).await.unwrap(),
        BootstrapPreparation::ResetRequired
    );
}

#[tokio::test]
async fn one_source_owns_the_coordinator_until_it_is_retired() {
    let fake = FakeGitHub::start().await;
    let dir = tempfile::tempdir().unwrap();
    let request = request(configuration(dir.path(), &fake, 0, json!({})));
    let (_, view) = View::new(SOURCE_ID);
    let coordinator = coordinator(&request, &view);
    let first = source(&coordinator, &request, &view).unwrap();
    assert!(source(&coordinator, &request, &view).is_err());
    drop(first);
    // The live progress must be the source's own.
    let (_, other) = View::new(FIRST);
    assert!(source(&coordinator, &request, &other).is_err());
    let mut second = source(&coordinator, &request, &view).unwrap();
    coordinator.stop().await.unwrap();
    let (_, progress) = View::new(FIRST);
    assert!(coordinator.open(&id(FIRST), progress, None).is_err());
    assert!(second.start(&mut contexts::start()).await.is_err());
}
