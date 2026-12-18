// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::tests::scope;
use drasi_github_common::ids::ObjectKind;
use drasi_github_common::model::{self, RepositoryRef};
use drasi_plugin_sdk::types::models::SourceChange;
use serde_json::{json, Value};

const RETENTION: Retention = Retention { closed_ms: 1_000 };
const LARGE: u64 = 64 * 1024 * 1024;

fn source() -> ComponentId {
    ComponentId::try_new("70e337a1-4f44-5f7b-b47e-7452e3c9c2ed").unwrap()
}

fn repository() -> RepositoryRef {
    RepositoryRef {
        id: 1,
        full_name: "acme/widgets".into(),
    }
}

fn open(dir: &Path, max: u64) -> Arc<Store> {
    Store::open(&dir.join("github.redb"), &source(), &scope(), max).unwrap()
}

fn issue_json(number: u64, state: &str, title: &str) -> Value {
    json!({
        "id": 1000 + number, "number": number, "state": state, "title": title,
        "labels": [{"name": "bug"}], "user": {"login": "octo"}, "assignees": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z",
        "html_url": format!("https://github.com/acme/widgets/issues/{number}"),
    })
}

fn issue(number: u64, state: &str, title: &str) -> Put {
    crate::engine::put(
        model::issue(&repository(), &issue_json(number, state, title)).unwrap(),
        1,
    )
}

fn issue_id(number: u64) -> String {
    ObjectKind::Issue.element_id(1000 + number)
}

fn comment(id: u64, number: u64) -> Put {
    let comment = json!({
        "id": id, "body": "hello", "user": {"login": "octo"},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        "html_url": format!("https://github.com/acme/widgets/issues/{number}#issuecomment-{id}"),
    });
    crate::engine::put(
        model::issue_comment(&repository(), &comment, number, false).unwrap(),
        1,
    )
}

fn pull(number: u64, sha: &str, reviews: &[Value]) -> Put {
    let pull = json!({
        "id": 2000 + number, "number": number, "state": "open", "title": "change",
        "labels": [], "user": {"login": "octo"}, "draft": false,
        "head": {"ref": "topic", "sha": sha}, "base": {"ref": "main", "sha": "base"},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        "html_url": format!("https://github.com/acme/widgets/pull/{number}"),
    });
    crate::engine::put(
        model::pull_request(&repository(), &pull, reviews, &[], &[]).unwrap(),
        1,
    )
}

fn batch(puts: Vec<Put>) -> Batch {
    Batch {
        puts,
        ..Batch::default()
    }
}

fn removing(remove: Remove) -> Batch {
    Batch {
        removes: vec![remove],
        ..Batch::default()
    }
}

/// Every change of the journal's records after `after`, as `kind id`.
fn journal(store: &Store, after: u64) -> Vec<Vec<String>> {
    store
        .records(after, store.bounds().head, usize::MAX)
        .unwrap()
        .into_iter()
        .map(|record| {
            record
                .transaction
                .into_changes()
                .into_iter()
                .map(|change| match change {
                    SourceChange::Insert { element } => {
                        format!("insert {}", element.reference().element_id)
                    }
                    SourceChange::Replace { element } => {
                        format!("replace {}", element.reference().element_id)
                    }
                    SourceChange::Delete { metadata } => {
                        format!("delete {}", metadata.reference.element_id)
                    }
                    other => format!("{other:?}"),
                })
                .collect()
        })
        .collect()
}

#[test]
fn only_real_changes_are_journaled() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let applied = store
        .apply(batch(vec![issue(1, "open", "a")]), 10, RETENTION)
        .unwrap();
    assert_eq!(applied.sequence, Some(1));
    // The same state again changes nothing.
    let applied = store
        .apply(batch(vec![issue(1, "open", "a")]), 20, RETENTION)
        .unwrap();
    assert_eq!(applied.sequence, None);
    let applied = store
        .apply(batch(vec![issue(1, "open", "b")]), 30, RETENTION)
        .unwrap();
    assert_eq!(applied.sequence, Some(2));
    assert_eq!(
        journal(&store, 0),
        vec![
            vec![
                format!("insert {}", issue_id(1)),
                format!("insert in_repository:{}", issue_id(1))
            ],
            vec![format!("replace {}", issue_id(1))],
        ]
    );
    let remove = Remove::Number {
        repository: 1,
        number: 1,
        kind: "issue",
    };
    let applied = store.apply(removing(remove), 40, RETENTION).unwrap();
    assert_eq!(applied.sequence, Some(3));
    assert_eq!(
        journal(&store, 2),
        vec![vec![
            format!("delete in_repository:{}", issue_id(1)),
            format!("delete {}", issue_id(1))
        ]]
    );
    assert_eq!(store.element_count().unwrap(), 0);
}

/// A snapshot gives each element the time of its last change, the effective
/// time the live stream gave that change, so a query rebuilt from it keeps
/// its clocks (a held `for`).
#[test]
fn a_snapshot_gives_each_element_the_time_of_its_last_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let changed_at = |store: &Store| {
        let (_, elements) = store.snapshot(None).unwrap();
        elements
            .into_iter()
            .find(|(element, _)| element.id == issue_id(1))
            .map(|(_, at)| at)
            .unwrap()
    };
    store
        .apply(batch(vec![issue(1, "open", "a")]), 10, RETENTION)
        .unwrap();
    store
        .apply(batch(vec![issue(1, "open", "a")]), 20, RETENTION)
        .unwrap();
    assert_eq!(changed_at(&store), 10, "an unchanged write keeps the time");
    store
        .apply(batch(vec![issue(1, "open", "b")]), 30, RETENTION)
        .unwrap();
    assert_eq!(changed_at(&store), 30);
    let live: Vec<u64> = store
        .records(0, store.bounds().head, usize::MAX)
        .unwrap()
        .into_iter()
        .flat_map(|record| record.transaction.into_changes())
        .filter_map(|change| match change {
            SourceChange::Insert { element } | SourceChange::Replace { element }
                if *element.reference().element_id == *issue_id(1) =>
            {
                Some(element.metadata().effective_from)
            }
            _ => None,
        })
        .collect();
    assert_eq!(live, vec![10, 30]);
}

#[test]
fn a_number_names_only_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    store
        .apply(batch(vec![issue(1, "open", "a")]), 10, RETENTION)
        .unwrap();
    let remove = Remove::Number {
        repository: 1,
        number: 1,
        kind: "pull_request",
    };
    let applied = store.apply(removing(remove), 20, RETENTION).unwrap();
    assert_eq!(applied.sequence, None);
    assert!(store.element(&issue_id(1)).unwrap().is_some());
}

#[test]
fn a_handled_delivery_applies_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let delivery = |title: &str| Batch {
        delivery: Some("d-1".into()),
        puts: vec![issue(1, "open", title)],
        pending: vec![PendingRefresh {
            refresh: Refresh::Issue {
                repository: "acme/widgets".into(),
                number: 1,
            },
            repository: repository(),
            not_before: None,
        }],
        ..Batch::default()
    };
    let first = store.apply(delivery("a"), 10, RETENTION).unwrap();
    assert!(!first.duplicate);
    assert_eq!(first.pending.len(), 1);
    let again = store.apply(delivery("b"), 20, RETENTION).unwrap();
    assert!(again.duplicate);
    assert!(again.pending.is_empty());
    assert_eq!(store.bounds().head, 1);
    assert!(store.handled("d-1").unwrap());
    assert_eq!(store.pending().unwrap().len(), 1);
    // Forgotten after its retention, a delivery is new again.
    assert_eq!(store.forget_deliveries(15).unwrap(), 1);
    assert!(!store.handled("d-1").unwrap());
}

#[test]
fn queued_reads_and_cursors_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let pending = PendingRefresh {
        refresh: Refresh::Issue {
            repository: "acme/widgets".into(),
            number: 7,
        },
        repository: repository(),
        not_before: None,
    };
    let id = {
        let store = open(dir.path(), LARGE);
        let applied = store
            .apply(
                Batch {
                    pending: vec![pending.clone()],
                    cursors: vec![("app".into(), 42)],
                    ..Batch::default()
                },
                10,
                RETENTION,
            )
            .unwrap();
        applied.pending[0]
    };
    let store = open(dir.path(), LARGE);
    assert_eq!(store.pending().unwrap(), vec![(id, pending)]);
    assert_eq!(store.cursor("app").unwrap(), Some(42));
    let done = Batch {
        done: vec![id],
        ..Batch::default()
    };
    store.apply(done, 20, RETENTION).unwrap();
    assert!(store.pending().unwrap().is_empty());
}

#[test]
fn retired_records_are_gone_and_holds_keep_theirs() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    for title in ["a", "b", "c", "d"] {
        store
            .apply(batch(vec![issue(1, "open", title)]), 10, RETENTION)
            .unwrap();
    }
    let hold = store.hold(1).unwrap();
    store.retire(3).unwrap();
    // The hold keeps every record after 1.
    assert_eq!(store.bounds().retired, 1);
    assert_eq!(journal(&store, 1).len(), 3);
    drop(hold);
    store.retire(3).unwrap();
    assert_eq!(store.bounds().retired, 3);
    let error = store.records(1, 4, 10).err().unwrap();
    assert!(matches!(
        error.downcast_ref::<SourceFailure>(),
        Some(SourceFailure::PositionUnavailable(_))
    ));
    // Nothing behind the retired records, or past the head, can be held.
    assert!(store.hold(2).is_none());
    assert!(store.hold(3).is_some());
    assert!(store.hold(5).is_none());
}

#[test]
fn a_full_journal_refuses_writes_while_its_history_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let max = 4 * 1024;
    let store = open(dir.path(), max);
    let big = "x".repeat(1500);
    let mut written = 0;
    let refused = (0..10).find_map(|index| {
        let put = issue(1, "open", &format!("{big}{index}"));
        match store.apply(batch(vec![put]), 10, RETENTION) {
            Ok(_) => {
                written += 1;
                None
            }
            Err(error) => Some(error),
        }
    });
    let error = refused.expect("the journal fills");
    assert!(error.to_string().contains("full"), "{error:#}");
    assert!(written >= 1);
    // Unheld, the oldest sent records are released instead.
    let head = store.bounds().head;
    store.set_release(Release {
        unheld: true,
        cap: head,
    });
    store
        .apply(
            batch(vec![issue(1, "open", &format!("{big}again"))]),
            20,
            RETENTION,
        )
        .unwrap();
    assert!(store.bounds().retired > 0);
    assert!(store.bounds().bytes <= max);
    // A catch-up's hold stops the release.
    let retired = store.bounds().retired;
    let hold = store.hold(retired).unwrap();
    assert_eq!(store.release_to(0, u64::MAX).unwrap(), 0);
    drop(hold);
    assert!(store.release_to(0, u64::MAX).unwrap() > 0);
    assert_eq!(store.bounds().retired, store.bounds().head);
}

#[test]
fn admission_metadata_and_records_commit_or_roll_back_together_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let max = 4 * 1024;
    let admission = |title: &str| Batch {
        delivery: Some("atomic-delivery".into()),
        puts: vec![issue(1, "open", title)],
        pending: vec![PendingRefresh {
            refresh: Refresh::Issue {
                repository: "acme/widgets".into(),
                number: 1,
            },
            repository: repository(),
            not_before: None,
        }],
        cursors: vec![("repository-log".into(), 7)],
        ..Batch::default()
    };
    let store = open(dir.path(), max);
    let error = store
        .apply(admission(&"x".repeat(16 * 1024)), 10, RETENTION)
        .unwrap_err();
    assert!(error.to_string().contains("full"), "{error:#}");
    drop(store);
    let store = open(dir.path(), max);
    assert_eq!(store.bounds().head, 0);
    assert_eq!(store.element_count().unwrap(), 0);
    assert!(!store.handled("atomic-delivery").unwrap());
    assert!(store.pending().unwrap().is_empty());
    assert_eq!(store.cursor("repository-log").unwrap(), None);
    let applied = store.apply(admission("small"), 20, RETENTION).unwrap();
    assert!(!applied.duplicate);
    drop(store);
    let store = open(dir.path(), max);
    assert_eq!(store.bounds().head, 1);
    assert!(store.element(&issue_id(1)).unwrap().is_some());
    assert!(store.handled("atomic-delivery").unwrap());
    assert_eq!(store.pending().unwrap().len(), 1);
    assert_eq!(store.cursor("repository-log").unwrap(), Some(7));
}

#[test]
fn closed_objects_and_events_expire_and_comments_follow_their_issue() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let event = Put {
        key: "event:x".into(),
        elements: vec![model::GraphElement::node(
            "event:x".into(),
            &["GitHubEvent"],
            serde_json::Map::new(),
        )],
        shared: Vec::new(),
        facts: None,
        expiry: Expiry::At(500),
        read_at: 1,
    };
    store
        .apply(
            batch(vec![
                issue(1, "open", "a"),
                comment(77, 1),
                comment(78, 9),
                event,
            ]),
            100,
            RETENTION,
        )
        .unwrap();
    // The event, and the comment on an issue the source does not hold.
    let mut expired = store.expired(2_000).unwrap();
    expired.sort();
    assert_eq!(
        expired,
        vec![
            "event:x".to_owned(),
            ObjectKind::IssueComment.element_id(78)
        ]
    );
    // An open issue never expires; closed, it expires a retention after it
    // was first seen closed, and a later read does not push that back.
    assert!(!store.expired(u64::MAX).unwrap().contains(&issue_id(1)));
    store
        .apply(batch(vec![issue(1, "closed", "a")]), 200, RETENTION)
        .unwrap();
    store
        .apply(batch(vec![issue(1, "closed", "a2")]), 900, RETENTION)
        .unwrap();
    assert!(!store.expired(1_199).unwrap().contains(&issue_id(1)));
    assert!(store.expired(1_200).unwrap().contains(&issue_id(1)));
    // Removing the issue removes its comments.
    store
        .apply(removing(Remove::Key(issue_id(1))), 300, RETENTION)
        .unwrap();
    let comment = ObjectKind::IssueComment.element_id(77);
    assert!(store.element(&comment).unwrap().is_none());
}

#[test]
fn a_snapshot_selects_labels_and_puts_nodes_before_relations() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let review = json!({
        "id": 5, "state": "APPROVED", "user": {"login": "rev"},
        "submitted_at": "2026-01-01T00:00:00Z", "commit_id": "abc",
    });
    store
        .apply(
            batch(vec![issue(1, "open", "a"), pull(2, "abc", &[review])]),
            10,
            RETENTION,
        )
        .unwrap();
    let (head, all) = store.snapshot(None).unwrap();
    assert_eq!(head, 1);
    let first_relation = all
        .iter()
        .position(|(element, _)| element.is_relation())
        .unwrap();
    assert!(all[first_relation..]
        .iter()
        .all(|(element, _)| element.is_relation()));
    assert!(all.len() > 3);
    let labels = BootstrapLabels::new(["Issue"], Vec::<String>::new()).unwrap();
    let (_, issues) = store.snapshot(Some(&labels)).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].0.id, issue_id(1));
    // A node label selects nodes and a relation label relations, never the
    // other way round.
    let relation = all
        .iter()
        .find(|(element, _)| element.is_relation())
        .map(|(element, _)| element.labels[0].clone())
        .unwrap();
    let as_node = BootstrapLabels::new([relation.clone()], Vec::<String>::new()).unwrap();
    assert!(store.snapshot(Some(&as_node)).unwrap().1.is_empty());
    let as_relation = BootstrapLabels::new(Vec::<String>::new(), [relation.clone()]).unwrap();
    let (_, relations) = store.snapshot(Some(&as_relation)).unwrap();
    assert!(!relations.is_empty());
    assert!(relations
        .iter()
        .all(|(element, _)| element.is_relation() && element.labels.contains(&relation)));
    // Giving up part way says so.
    let mut given = 0;
    assert!(!store
        .snapshot_each(
            None,
            |_| {},
            |_, _| {
                given += 1;
                given < 2
            }
        )
        .unwrap());
    assert_eq!(given, 2);
}

#[test]
fn open_pull_requests_are_found_by_head_and_held_open_by_number() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    store
        .apply(
            batch(vec![pull(2, "abc", &[]), issue(3, "open", "x")]),
            10,
            RETENTION,
        )
        .unwrap();
    assert_eq!(store.pull_requests_with_head(1, "abc").unwrap(), vec![2]);
    assert!(store.pull_requests_with_head(1, "zzz").unwrap().is_empty());
    let mut held = store.held_open(1).unwrap();
    held.sort();
    assert_eq!(
        held,
        vec![("issue".to_owned(), 3), ("pull_request".to_owned(), 2)]
    );
}

#[test]
fn the_journal_reopens_where_it_was_and_belongs_to_one_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("github.redb");
    let (epoch, bounds) = {
        let store = open(dir.path(), LARGE);
        store
            .apply(batch(vec![issue(1, "open", "a")]), 10, RETENTION)
            .unwrap();
        store
            .apply(batch(vec![issue(2, "open", "b")]), 10, RETENTION)
            .unwrap();
        store.retire(1).unwrap();
        // The same file is shared within the process.
        assert!(Arc::ptr_eq(&store, &open(dir.path(), LARGE)));
        (store.epoch(), store.bounds())
    };
    let store = open(dir.path(), LARGE);
    assert_eq!(store.epoch(), epoch);
    assert_eq!(store.bounds(), bounds);
    assert_eq!(journal(&store, 1).len(), 1);
    let other = ComponentId::try_new("3f79afd1-493c-5244-9192-130ea10d824f").unwrap();
    assert!(Store::open(&path, &other, &scope(), LARGE).is_err());
    // A store this process has open is not erased.
    assert!(erase(&path, &source(), &scope(), Duration::ZERO).is_err());
    drop(store);
    assert!(Store::open(&path, &other, &scope(), LARGE).is_err());
    assert!(!erase(&path, &other, &scope(), Duration::ZERO).unwrap());
    assert!(erase(&path, &source(), &scope(), Duration::ZERO).unwrap());
    assert!(!path.exists());
    assert!(!erase(&path, &source(), &scope(), Duration::ZERO).unwrap());
}

#[test]
fn positions_order_within_one_journal() {
    let epoch = Uuid::new_v4();
    let policy = position_policy(&source());
    let one = position(epoch, 1).unwrap();
    let two = position(epoch, 2).unwrap();
    assert!(policy.is_after(&two, &one).unwrap());
    assert!(!policy.is_after(&one, &two).unwrap());
    let other = position(Uuid::new_v4(), 3).unwrap();
    assert!(policy.is_after(&other, &one).is_err());
    assert_eq!(position_of(&two).unwrap(), (epoch, 2));
    assert!(position_of(b"{}").is_err());
}

#[test]
fn a_journal_cannot_be_opened_or_erased_by_another_graph_or_instance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("github.redb");
    let store = open(dir.path(), LARGE);
    let mut another_instance = scope();
    another_instance.instance_id = "another".into();
    let mut another_graph = scope();
    another_graph.graph_id = "another".into();
    for other in [&another_instance, &another_graph] {
        assert!(Store::open(&path, &source(), other, LARGE).is_err());
        assert!(!erase(&path, &source(), other, Duration::ZERO).unwrap());
    }
    let mut next_activation = scope();
    next_activation.generation += 1;
    assert!(Arc::ptr_eq(
        &store,
        &Store::open(&path, &source(), &next_activation, LARGE).unwrap()
    ));
    drop(store);
    for other in [&another_instance, &another_graph] {
        assert!(Store::open(&path, &source(), other, LARGE).is_err());
        assert!(!erase(&path, &source(), other, Duration::ZERO).unwrap());
        assert!(path.exists());
    }
    assert!(erase(&path, &source(), &scope(), Duration::ZERO).unwrap());
}

/// Writes run at once in a burst: admissions, the reads they call for, and
/// retirement as subscribers confirm. Each record gets its own sequence, and
/// the bounds are published in order: the head never moves back, and what
/// is published is what is stored.
#[test]
fn concurrent_writes_number_every_record_once_and_publish_bounds_in_order() {
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (store, stop) = (store.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut last = 0;
            while !stop.load(Ordering::Acquire) {
                let head = store.bounds().head;
                assert!(head >= last, "the head moved back from {last} to {head}");
                last = head;
            }
        })
    };
    let retirer = {
        let (store, stop) = (store.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let head = store.bounds().head;
                store.retire(head.saturating_sub(3)).unwrap();
            }
        })
    };
    let writers: Vec<_> = (0..4u64)
        .map(|writer| {
            let store = store.clone();
            std::thread::spawn(move || {
                (1..=50u64)
                    .map(|n| {
                        store
                            .apply(
                                batch(vec![issue(writer * 100 + n, "open", "t")]),
                                10,
                                RETENTION,
                            )
                            .unwrap()
                            .sequence
                            .unwrap()
                    })
                    .collect::<Vec<u64>>()
            })
        })
        .collect();
    let mut sequences: Vec<u64> = writers
        .into_iter()
        .flat_map(|writer| writer.join().unwrap())
        .collect();
    stop.store(true, Ordering::Release);
    reader.join().unwrap();
    retirer.join().unwrap();
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=200).collect::<Vec<u64>>());
    let bounds = store.bounds();
    assert_eq!(bounds.head, 200);
    drop(store);
    assert_eq!(open(dir.path(), LARGE).bounds(), bounds);
}

#[test]
fn reopening_a_journal_waits_for_its_last_store_to_close() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("github.redb");
    drop(open(dir.path(), LARGE));
    // Each thread opens the journal and lets it go, so one often opens it
    // just as the other, its last holder, lets go.
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                for _ in 0..100 {
                    let store = Store::open(&path, &source(), &scope(), LARGE).unwrap();
                    assert_eq!(store.bounds().head, 0);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn erasing_waits_for_the_last_holder_to_let_go() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("github.redb");
    let store = open(dir.path(), LARGE);
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(store);
    });
    assert!(erase(&path, &source(), &scope(), CLOSE_WAIT).unwrap());
    holder.join().unwrap();
    assert!(!path.exists());
}

fn labeled_issue(number: u64, color: &str, read_at: u64) -> Put {
    let mut json = issue_json(number, "open", "t");
    json["user"] = json!({"id": 3, "login": "alice"});
    json["labels"] = json!([{"id": 555, "name": "bug", "color": color}]);
    crate::engine::put(model::issue(&repository(), &json).unwrap(), read_at)
}

#[test]
fn shared_nodes_last_while_something_holds_them_and_never_move_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    store
        .apply(
            batch(vec![
                labeled_issue(1, "red", 10),
                labeled_issue(2, "red", 10),
            ]),
            10,
            RETENTION,
        )
        .unwrap();
    assert!(store.element("user:3").unwrap().is_some());
    // Writing a holder again does not hold twice.
    store
        .apply(batch(vec![labeled_issue(1, "red", 11)]), 11, RETENTION)
        .unwrap();
    // A newer read changes the shared label; an older one does not move it back.
    store
        .apply(batch(vec![labeled_issue(2, "blue", 30)]), 30, RETENTION)
        .unwrap();
    store
        .apply(batch(vec![labeled_issue(1, "red", 20)]), 40, RETENTION)
        .unwrap();
    assert_eq!(
        store.element("label:555").unwrap().unwrap().properties["color"],
        "blue"
    );
    let removing = |number| Batch {
        removes: vec![Remove::Number {
            repository: 1,
            number,
            kind: "issue",
        }],
        ..Batch::default()
    };
    store.apply(removing(1), 50, RETENTION).unwrap();
    assert!(
        store.element("user:3").unwrap().is_some(),
        "issue 2 holds it"
    );
    assert!(store.element("label:555").unwrap().is_some());
    store.apply(removing(2), 60, RETENTION).unwrap();
    assert!(store.element("user:3").unwrap().is_none());
    assert!(store.element("label:555").unwrap().is_none());
    assert_eq!(store.element_count().unwrap(), 0);
}

fn link(prefix: &str, holder: &str, relation: model::GraphElement) -> Put {
    Put {
        key: link_key(prefix, holder),
        elements: vec![relation],
        shared: Vec::new(),
        facts: None,
        expiry: Expiry::Link,
        read_at: 1,
    }
}

#[test]
fn links_and_comments_wait_for_their_holder_and_go_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let holder = issue_id(1);
    let parent = model::sub_issue_of(1001, 999);
    // Before the issue is held, its link and comment expire like orphans,
    // and the comment names no issue.
    store
        .apply(
            batch(vec![link(LINKS[1], &holder, parent.clone()), comment(9, 1)]),
            10,
            RETENTION,
        )
        .unwrap();
    let later = 10 + RETENTION.closed_ms;
    assert_eq!(store.expired(later).unwrap().len(), 2);
    assert!(store
        .element("comments_on:issue_comment:9")
        .unwrap()
        .is_none());
    // Once it is held, they stay with it, and the comment names it.
    store
        .apply(batch(vec![issue(1, "open", "a")]), 20, RETENTION)
        .unwrap();
    assert!(store.expired(later).unwrap().is_empty());
    let named = store
        .element("comments_on:issue_comment:9")
        .unwrap()
        .unwrap();
    assert_eq!(named.to.as_deref(), Some(holder.as_str()));
    assert!(store.element(&parent.id).unwrap().is_some());
    let removing = Batch {
        removes: vec![Remove::Key(holder)],
        ..Batch::default()
    };
    store.apply(removing, 30, RETENTION).unwrap();
    assert!(store.element(&parent.id).unwrap().is_none());
    assert_eq!(store.element_count().unwrap(), 0);
}

#[test]
fn a_repository_goes_with_everything_of_it_and_a_held_milestone_stays() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), LARGE);
    let repository_json = json!({"id": 1, "full_name": "acme/widgets", "name": "widgets",
        "owner": {"id": 9, "login": "acme", "type": "Organization"}});
    let repository_put = crate::engine::put(model::repository(&repository_json).unwrap(), 1);
    let milestone = json!({"id": 61, "number": 2, "title": "v2", "state": "open"});
    let mut planned = issue_json(1, "open", "a");
    planned["milestone"] = milestone.clone();
    let planned = crate::engine::put(model::issue(&repository(), &planned).unwrap(), 1);
    let mut closed = milestone.clone();
    closed["state"] = json!("closed");
    let read = |milestone: &Value| {
        crate::engine::put(model::milestone(&repository(), milestone).unwrap(), 2)
    };
    store
        .apply(
            batch(vec![
                repository_put,
                planned,
                read(&milestone),
                comment(9, 1),
            ]),
            10,
            RETENTION,
        )
        .unwrap();
    assert!(store.element("organization:9").unwrap().is_some());
    // A closed milestone's fragment expires; an issue still names it.
    store
        .apply(batch(vec![read(&closed)]), 20, RETENTION)
        .unwrap();
    let later = 20 + RETENTION.closed_ms;
    assert_eq!(
        store.expired(later).unwrap(),
        vec!["milestone:61".to_owned()]
    );
    store
        .apply(
            Batch {
                removes: vec![Remove::Key("milestone:61".into())],
                ..Batch::default()
            },
            later,
            RETENTION,
        )
        .unwrap();
    assert_eq!(
        store.element("milestone:61").unwrap().unwrap().properties["state"],
        "closed"
    );
    store
        .apply(
            Batch {
                removes: vec![Remove::Repository(1)],
                ..Batch::default()
            },
            later,
            RETENTION,
        )
        .unwrap();
    assert_eq!(store.element_count().unwrap(), 0);
}
