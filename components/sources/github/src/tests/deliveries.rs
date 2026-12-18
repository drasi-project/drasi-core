// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The listener and deliveries: recorded payloads with valid signatures,
//! refusals, late, repeated and out-of-order deliveries, reads of current
//! state, delivery-log recovery, Pause, restart and retention.

use super::*;
use drasi_github_common::ids::{label, ObjectKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const RECORDED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/recorded.json"
));

fn guid() -> String {
    Uuid::new_v4().to_string()
}

fn event_nodes(changes: &[Change]) -> Vec<&Change> {
    changes
        .iter()
        .filter(|change| change.kind != "delete")
        .filter(|change| {
            change
                .labels
                .iter()
                .any(|label| label == label::GITHUB_EVENT)
        })
        .collect()
}

fn opened(fake: &FakeGitHub, issue: &Value) -> Value {
    fake.payload(REPO, Some("opened"), &octocat(), json!({"issue": issue}))
}

#[tokio::test]
async fn recorded_deliveries_become_moments_and_reads_of_current_state() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let sha = "ec26c3e57ca3a959ca5aad62de7213c562f8c821";
    let issue = fake.open_issue(REPO, "Spelling error in the README file", &octocat());
    let comment = fake.comment(REPO, 1, &octocat(), "You are totally right!");
    let pull = fake.open_pull_request(REPO, "Update the README", &octocat(), "changes", sha);
    let review = fake.review(REPO, 2, &User::new(2, "reviewer"), "APPROVED");
    let run = fake.workflow_run(REPO, None, "Build", sha, "completed", Some("success"));
    let check = fake.check_run(REPO, sha, "Octocoders-linter", "completed", Some("success"));
    // The recorded payloads, with the identities of the fake's objects.
    let mut recorded: Value = serde_json::from_str(RECORDED).unwrap();
    recorded["issues"]["issue"]["id"] = issue["id"].clone();
    recorded["issue_comment"]["issue"]["id"] = issue["id"].clone();
    recorded["issue_comment"]["comment"]["id"] = comment["id"].clone();
    recorded["pull_request"]["pull_request"]["id"] = pull["id"].clone();
    recorded["pull_request_review"]["pull_request"]["id"] = pull["id"].clone();
    recorded["pull_request_review"]["review"]["id"] = review["id"].clone();
    recorded["workflow_run"]["workflow_run"]["id"] = run["id"].clone();
    recorded["check_run"]["check_run"]["id"] = check["id"].clone();
    let payload = |event: &str| fake.payload(REPO, None, &octocat(), recorded[event].clone());
    assert_eq!(
        running.deliver("ping", &guid(), &payload("ping")).await,
        200
    );
    let events = [
        ("issues", "IssuesEvent", Some("opened")),
        ("issue_comment", "IssueCommentEvent", Some("created")),
        ("pull_request", "PullRequestEvent", Some("labeled")),
        (
            "pull_request_review",
            "PullRequestReviewEvent",
            Some("submitted"),
        ),
        ("workflow_run", "WorkflowRunEvent", Some("completed")),
        ("push", "PushEvent", None),
    ];
    for (event, _, _) in events {
        assert_eq!(
            running.deliver(event, &guid(), &payload(event)).await,
            202,
            "{event}"
        );
    }
    assert_eq!(
        running
            .deliver("check_run", &guid(), &payload("check_run"))
            .await,
        202
    );
    let comment_node = ObjectKind::IssueComment.element_id(comment["id"].as_u64().unwrap());
    let run_node = ObjectKind::WorkflowRun.element_id(run["id"].as_u64().unwrap());
    let all = running
        .until(|changes| {
            event_nodes(changes).len() == events.len()
                && has(changes, &issue_node(&issue), |_| true)
                && has(changes, &comment_node, |_| true)
                && has(changes, &run_node, |_| true)
                && has(changes, &pull_node(&pull), |change| {
                    change.property("checks") == "passed"
                        && change.property("reviewDecision") == "approved"
                })
        })
        .await;
    for (event, event_label, action) in events {
        let moment = event_nodes(&all)
            .into_iter()
            .find(|change| change.property("event") == event)
            .unwrap_or_else(|| panic!("no moment of {event}"));
        assert!(
            moment.labels.iter().any(|label| label == event_label),
            "{moment:?}"
        );
        assert_eq!(moment.property("action"), &json!(action), "{event}");
        assert_eq!(moment.property("repository"), REPO);
        assert_eq!(moment.property("sender"), "octocat");
    }
    // The objects are as GitHub's REST API has them, not as the payloads did.
    let issue_now = running.last(&issue_node(&issue)).unwrap();
    assert_eq!(
        issue_now.property("title"),
        "Spelling error in the README file"
    );
    assert_eq!(issue_now.property("labels"), &json!([]));
    assert!(fake.count("GET", "/check-runs") > 0);
}

#[tokio::test]
async fn the_listener_refuses_what_it_cannot_trust() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    fake.add_repository("other/elsewhere");
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({"maxPayloadBytes": 4096}),
    ))
    .await;
    let issue = fake.open_issue(REPO, "a", &octocat());
    let payload = opened(&fake, &issue);
    let (headers, body) = testing::signed_delivery("not the secret", "issues", &guid(), &payload);
    assert_eq!(running.post(&headers, body).await.0, 401);
    let (mut headers, body) = testing::signed_delivery(SECRET, "issues", &guid(), &payload);
    headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case(drasi_github_common::webhook::EVENT_HEADER));
    assert_eq!(running.post(&headers, body).await.0, 400);
    let (headers, body) = testing::signed_delivery(SECRET, "issues", "not a delivery id", &payload);
    assert_eq!(running.post(&headers, body).await.0, 400);
    let body = b"not json".to_vec();
    let headers = vec![
        ("x-github-event".to_owned(), "issues".to_owned()),
        ("x-github-delivery".to_owned(), guid()),
        (
            "x-hub-signature-256".to_owned(),
            drasi_github_common::webhook::signature(SECRET.as_bytes(), &body),
        ),
    ];
    assert_eq!(running.post(&headers, body).await.0, 400);
    let large = fake.payload(
        REPO,
        Some("opened"),
        &octocat(),
        json!({"issue": issue, "padding": "x".repeat(8192)}),
    );
    assert_eq!(running.deliver("issues", &guid(), &large).await, 413);
    // A repository the source does not serve is acknowledged and ignored.
    let elsewhere = fake.open_issue("other/elsewhere", "b", &octocat());
    let ignored = fake.payload(
        "other/elsewhere",
        Some("opened"),
        &octocat(),
        json!({"issue": elsewhere}),
    );
    assert_eq!(running.deliver("issues", &guid(), &ignored).await, 202);
    let health = test_client()
        .get(running.url.replace("/webhook", "/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 200);
    // A delivery is admitted once; its redelivery changes nothing.
    let delivery = guid();
    assert_eq!(running.deliver("issues", &delivery, &payload).await, 202);
    assert_eq!(running.deliver("issues", &delivery, &payload).await, 200);
    let all = running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    assert_eq!(event_nodes(&all).len(), 1);
    assert_eq!(event_nodes(&all)[0].property("delivery"), &json!(delivery));
    assert!(!has(&all, &issue_node(&elsewhere), |_| true));
    assert_eq!(running.sent[0].0, 1, "nothing was journaled before");
}

#[tokio::test]
async fn late_repeated_and_out_of_order_deliveries_never_move_an_object_backwards() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let created = fake.open_issue(REPO, "first", &octocat());
    let node = issue_node(&created);
    let first = opened(&fake, &created);
    let edited = fake.change_issue(REPO, 1, |issue| issue["title"] = "second".into());
    let second = fake.payload(REPO, Some("edited"), &octocat(), json!({"issue": edited}));
    let labeled = fake.label_issue(REPO, 1, "bug");
    let third = fake.payload(REPO, Some("labeled"), &octocat(), json!({"issue": labeled}));
    // GitHub delivers them out of order, and one twice.
    let (one, two, three) = (guid(), guid(), guid());
    assert_eq!(running.deliver("issues", &three, &third).await, 202);
    assert_eq!(running.deliver("issues", &one, &first).await, 202);
    assert_eq!(running.deliver("issues", &two, &second).await, 202);
    assert_eq!(running.deliver("issues", &one, &first).await, 200);
    let all = running
        .until(|changes| {
            event_nodes(changes).len() == 3
                && changes
                    .iter()
                    .rfind(|change| change.id == node)
                    .is_some_and(|change| change.property("labels") == &json!(["bug"]))
        })
        .await;
    // Every state sent is GitHub's current one: never "first".
    for change in all.iter().filter(|change| change.id == node) {
        assert_eq!(change.property("title"), "second", "{change:?}");
    }
    // A late delivery about an object since deleted does not bring it back.
    fake.delete_issue(REPO, 1);
    let deleted = fake.payload(REPO, Some("deleted"), &octocat(), json!({"issue": labeled}));
    assert_eq!(running.deliver("issues", &guid(), &deleted).await, 202);
    assert_eq!(running.deliver("issues", &guid(), &second).await, 202);
    running
        .until(|changes| {
            event_nodes(changes).len() == 5 && has(changes, &node, |change| change.kind == "delete")
        })
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(running.last(&node).unwrap().kind, "delete");
}

#[tokio::test]
async fn checks_and_reviews_follow_the_pull_requests_head() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let head = "a".repeat(40);
    let pull = fake.open_pull_request(REPO, "change", &octocat(), "topic", &head);
    let node = pull_node(&pull);
    let opened = fake.payload(
        REPO,
        Some("opened"),
        &octocat(),
        json!({"pull_request": pull, "number": 1}),
    );
    assert_eq!(running.deliver("pull_request", &guid(), &opened).await, 202);
    running
        .until(|changes| has(changes, &node, |change| change.property("checks") == "none"))
        .await;
    // A check on the head names no pull request; it is found by its head.
    let check = fake.check_run(REPO, &head, "build", "completed", Some("failure"));
    let completed = fake.payload(
        REPO,
        Some("completed"),
        &octocat(),
        json!({"check_run": check}),
    );
    assert_eq!(running.deliver("check_run", &guid(), &completed).await, 202);
    let check_node = ObjectKind::CheckRun.element_id(check["id"].as_u64().unwrap());
    running
        .until(|changes| {
            has(changes, &node, |change| {
                change.property("checks") == "failed"
                    && change.property("failedChecks") == &json!(["build"])
            }) && has(changes, &check_node, |_| true)
        })
        .await;
    let review = fake.review(REPO, 1, &User::new(2, "reviewer"), "APPROVED");
    let submitted = fake.payload(
        REPO,
        Some("submitted"),
        &octocat(),
        json!({"review": review, "pull_request": pull}),
    );
    assert_eq!(
        running
            .deliver("pull_request_review", &guid(), &submitted)
            .await,
        202
    );
    running
        .until(|changes| {
            has(changes, &node, |change| {
                change.property("reviewDecision") == "approved"
            })
        })
        .await;
    assert_eq!(running.last(&node).unwrap().property("checks"), "failed");
    // A new head leaves the old head's checks behind.
    let moved = fake.change_pull_request(REPO, 1, |pull| {
        pull["head"]["sha"] = "c".repeat(40).into();
    });
    let synchronized = fake.payload(
        REPO,
        Some("synchronize"),
        &octocat(),
        json!({"pull_request": moved}),
    );
    assert_eq!(
        running
            .deliver("pull_request", &guid(), &synchronized)
            .await,
        202
    );
    running
        .until(|changes| has(changes, &check_node, |change| change.kind == "delete"))
        .await;
    assert_eq!(running.last(&node).unwrap().property("checks"), "none");
}

#[tokio::test]
async fn a_failed_read_is_retried_until_github_answers() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "a", &octocat());
    fake.fail("GET", "/issues/1", 502, &[], 1);
    fake.fail("GET", "/issues/1", 429, &[("retry-after", "1")], 1);
    assert_eq!(
        running
            .deliver("issues", &guid(), &opened(&fake, &issue))
            .await,
        202
    );
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    assert!(fake.count("GET", "/issues/1") >= 3);
}

/// Sends a signed `issues` delivery's request head and the first `sent`
/// bytes of its body to the source's listener; returns the connection and
/// the rest of the body.
async fn partial_delivery(
    running: &Running,
    payload: &Value,
    sent: usize,
) -> (tokio::net::TcpStream, Vec<u8>) {
    let (headers, body) = testing::signed_delivery(SECRET, "issues", &guid(), payload);
    let address = running.source.bound_address().expect("listening");
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let mut head = format!(
        "POST /webhook HTTP/1.1\r\nhost: {address}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in &headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&body[..sent]).await.unwrap();
    (stream, body[sent..].to_vec())
}

/// A draining Stop lets the delivery being read finish: it is admitted and
/// answered 202 although its body arrives after the Stop began.
#[tokio::test]
async fn a_draining_stop_finishes_the_delivery_in_flight() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "in flight", &octocat());
    let (mut stream, rest) = partial_delivery(&running, &opened(&fake, &issue), 10).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let finish = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        stream.write_all(&rest).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    });
    running.stop().await;
    let answer = finish.await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 202"), "{answer}");
    assert!(answer.contains(r#""admitted":true"#), "{answer}");
}

/// A Stop that reaches its deadline while a delivery is still being read is
/// retryable and keeps the activation; a later Stop finishes it.
#[tokio::test]
async fn a_stop_past_its_deadline_is_retryable_and_keeps_its_workers() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "never finished", &octocat());
    let (stream, _) = partial_delivery(&running, &opened(&fake, &issue), 10).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let short = drasi_plugin_sdk::lifecycle::StopContext::new(
        contexts::scope_with_deadline("stop", Some(Duration::from_millis(300))),
        StopMode::Drain,
    );
    let error = running.source.stop(&short).await.expect_err("expired");
    assert!(error.is_retryable(), "{error:#}");
    assert!(running.source.bound_address().is_some());
    running
        .source
        .stop(&contexts::stop(StopMode::Abort))
        .await
        .unwrap();
    assert!(running.source.bound_address().is_none());
    drop(stream);
}

/// Neither the token the source reads with nor the webhook secret is
/// written to the journal.
#[tokio::test]
async fn credentials_and_secrets_never_reach_the_journal() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let token = format!("ghp_{}", Uuid::new_v4().simple());
    fake.add_token(&token, &octocat());
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({"token": token}),
    ))
    .await;
    let issue = fake.open_issue(REPO, "read with the token", &octocat());
    assert_eq!(
        running
            .deliver("issues", &guid(), &opened(&fake, &issue))
            .await,
        202
    );
    // The issue node comes from a read made with the token.
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    running.stop().await;
    drop(running);
    let journal = std::fs::read(dir.path().join("github.redb")).unwrap();
    let holds = |text: &str| {
        journal
            .windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    // What the journal holds is stored as written, so a secret would show.
    assert!(holds("read with the token"));
    for secret in [token.as_str(), SECRET] {
        assert!(!holds(secret), "{secret} reached the journal");
    }
}

#[tokio::test]
async fn a_recreated_source_numbers_above_its_ports_floor() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let (port, view) = View::new(SOURCE_ID);
    let source = new_source(&configuration(dir.path(), &fake, 0, json!({})), view);
    let floors = BTreeMap::from([(PortId::output(), 1_000)]);
    let mut running = Running::run_from(
        source,
        port,
        contexts::start().with_output_sequence_floors(floors),
    )
    .await;
    let issue = fake.open_issue(REPO, "a", &octocat());
    assert_eq!(
        running
            .deliver("issues", &guid(), &opened(&fake, &issue))
            .await,
        202
    );
    let output = running.source.next().await.unwrap().expect("an output");
    assert!(output.envelope.system().sequence() > 1_000);
    running.stop().await;
}

#[tokio::test]
async fn failed_deliveries_are_recovered_from_the_delivery_log_page_by_page() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let log = "repo:acme/widgets:5";
    fake.log_successes(log, 3);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({
            "deliveryLogs": [{"repository": REPO, "hookId": 5}],
            "deliveryCheckIntervalMs": 100,
        }),
    ))
    .await;
    // The first check marks where the log stands; what came before is
    // covered by reading the repositories.
    timeout(WAIT, async {
        while fake.count("GET", "/hooks/5/deliveries") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // GitHub failed to deliver an issue's opening, then delivered 150 others.
    let issue = fake.open_issue(REPO, "lost", &octocat());
    let payload = opened(&fake, &issue);
    let lost = guid();
    fake.log_delivery(log, &lost, "issues", &payload, 502);
    fake.log_successes(log, 150);
    let all = running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    assert_eq!(event_nodes(&all)[0].property("delivery"), &json!(lost));
    // The recovered delivery is handled: its redelivery changes nothing.
    assert_eq!(running.deliver("issues", &lost, &payload).await, 200);
}

#[tokio::test]
async fn a_delivery_log_past_its_page_limit_reads_the_repositories_again() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let log = "repo:acme/widgets:5";
    fake.log_successes(log, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({
            "deliveryLogs": [{"repository": REPO, "hookId": 5}],
            "deliveryCheckIntervalMs": 100,
            "maxPages": 1,
        }),
    ))
    .await;
    timeout(WAIT, async {
        while fake.count("GET", "/hooks/5/deliveries") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Changed while the log moved past what one page reaches.
    let issue = fake.open_issue(REPO, "seen by reading", &octocat());
    fake.log_successes(log, 250);
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    assert!(fake.count("GET", "repos/acme/widgets/issues") > 0);
}

#[tokio::test]
async fn pause_refuses_deliveries_and_holds_the_output() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "a", &octocat());
    let payload = opened(&fake, &issue);
    running.source.pause(&contexts::pause()).await.unwrap();
    let (headers, body) = testing::signed_delivery(SECRET, "issues", &guid(), &payload);
    let (status, retry) = running.post(&headers, body).await;
    assert_eq!(status, 503);
    assert!(retry.is_some());
    assert!(
        timeout(Duration::from_millis(300), running.source.next())
            .await
            .is_err(),
        "nothing is sent while paused"
    );
    running.source.resume(&contexts::resume()).await.unwrap();
    assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
}

#[tokio::test]
async fn a_pause_waits_for_the_reads_in_flight() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let issue = fake.open_issue(REPO, "held", &octocat());
    let read = format!("repos/{REPO}/issues/{}", issue["number"]);
    let held = fake.hold("GET", &read);
    assert_eq!(
        running
            .deliver("issues", &guid(), &opened(&fake, &issue))
            .await,
        202
    );
    timeout(WAIT, async {
        while fake.count("GET", &read) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // The read is in flight: no Pause is acknowledged before it ends, and an
    // expired one leaves the source running.
    let short = PauseContext::new(contexts::scope_with_deadline(
        "pause",
        Some(Duration::from_millis(300)),
    ));
    let expired = running.source.pause(&short).await.unwrap_err();
    assert_eq!(expired.kind(), FailureKind::Transient, "{expired:?}");
    held.notify_one();
    running.source.pause(&contexts::pause()).await.unwrap();
    let reads = fake.requests().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fake.requests().len(),
        reads,
        "nothing reads GitHub while paused"
    );
    running.source.resume(&contexts::resume()).await.unwrap();
    running
        .until(|changes| has(changes, &issue_node(&issue), |_| true))
        .await;
    running.stop().await;
}

#[tokio::test]
async fn a_worker_failure_reaches_next_once_and_stop_still_succeeds() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    // A checkpoint that is no journal position: following the subscribers'
    // progress fails.
    running.port.set(|snapshot| {
        snapshot.checkpoints.insert(
            key(),
            drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
                1,
                Some(Bytes::from_static(b"x")),
            ),
        );
    });
    let failure = timeout(WAIT, running.source.next())
        .await
        .expect("the failure reaches next")
        .unwrap_err();
    assert!(
        format!("{failure:#}").contains("subscribers' progress"),
        "{failure:#}"
    );
    running.stop().await;
    // With the checkpoint gone, the object starts again.
    running.port.set(|snapshot| snapshot.checkpoints.clear());
    running.source.start(&mut contexts::start()).await.unwrap();
    running.stop().await;
}

#[tokio::test]
async fn a_restart_resumes_after_what_subscribers_confirmed_and_rereads_when_asked() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let configuration = configuration(dir.path(), &fake, 0, json!({}));
    let mut running = Running::start(&configuration).await;
    let mut nodes = Vec::new();
    for title in ["a", "b", "c"] {
        let issue = fake.open_issue(REPO, title, &octocat());
        assert_eq!(
            running
                .deliver("issues", &guid(), &opened(&fake, &issue))
                .await,
            202
        );
        nodes.push(issue_node(&issue));
    }
    running
        .until(|changes| nodes.iter().all(|node| has(changes, node, |_| true)))
        .await;
    let sent: Vec<u64> = running.sent.iter().map(|(sequence, _)| *sequence).collect();
    assert_eq!(sent, (1..=sent.len() as u64).collect::<Vec<_>>());
    let store = crate::store::Store::open(
        &dir.path().join("github.redb"),
        &id(SOURCE_ID),
        &scope(),
        crate::config::DEFAULT_MAX_JOURNAL_BYTES,
    )
    .unwrap();
    let epoch = store.epoch();
    drop(store);
    // The subscribers confirmed the first two records; the rest are sent again.
    running.port.confirm(epoch, 2);
    running.stop().await;
    let port = running.port.clone();
    drop(running);
    let view = SourceProgressView::new(port.clone());
    let mut restarted = Running::run(new_source(&configuration, view), port).await;
    restarted
        .until(|changes| has(changes, &nodes[2], |_| true))
        .await;
    assert_eq!(restarted.sent.first().unwrap().0, 3);
    // A returning subscriber asks to re-read from what it confirmed.
    let resent = restarted.sent.len();
    restarted
        .port
        .set(|snapshot| snapshot.reread_generation += 1);
    let wanted = resent;
    timeout(WAIT, async {
        while restarted.sent.len() < resent + wanted {
            let output = restarted.source.next().await.unwrap().unwrap();
            restarted
                .sent
                .push((sequence(&output.envelope), changes(&output.envelope)));
        }
    })
    .await
    .unwrap();
    assert_eq!(restarted.sent[resent].0, 3);
    // Retirement follows what the subscribers confirmed.
    restarted.port.confirm(epoch, 4);
    let store = crate::store::Store::open(
        &dir.path().join("github.redb"),
        &id(SOURCE_ID),
        &scope(),
        crate::config::DEFAULT_MAX_JOURNAL_BYTES,
    )
    .unwrap();
    timeout(WAIT, async {
        while store.bounds().retired < 4 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moments_expire_after_their_retention() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({"eventRetentionMs": 200, "retentionCheckIntervalMs": 50}),
    ))
    .await;
    let issue = fake.open_issue(REPO, "a", &octocat());
    let delivery = guid();
    assert_eq!(
        running
            .deliver("issues", &delivery, &opened(&fake, &issue))
            .await,
        202
    );
    let moment = drasi_github_common::ids::event(&delivery);
    running
        .until(|changes| has(changes, &moment, |change| change.kind == "delete"))
        .await;
    // The issue stays: open objects never expire.
    assert_ne!(running.last(&issue_node(&issue)).unwrap().kind, "delete");
}
