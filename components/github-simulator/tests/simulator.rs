// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The simulator as a host sees it: its binary, its REST and control APIs,
//! and the webhook deliveries it sends to a receiver on loopback.

#![allow(clippy::unwrap_used)]

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
    Router,
};
use drasi_github_common::{reader::queries, webhook};
use drasi_github_simulator::{Config, Simulator};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    sync::{
        atomic::{AtomicU16, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const CONTROL: &str = "sim-control-token";
const TOKEN: &str = "sim-token";
const REPOSITORY_SECRET: &str = "repository-secret";
const APP_SECRET: &str = "app-secret";

/// What a receiver got: event, delivery GUID, hook ID, signature, body.
#[derive(Clone, Debug)]
struct Received {
    event: String,
    guid: String,
    hook: String,
    signature: String,
    body: Vec<u8>,
}

impl Received {
    fn payload(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// A webhook receiver on loopback that answers `status`.
struct Receiver {
    url: String,
    received: Arc<Mutex<Vec<Received>>>,
    status: Arc<AtomicU16>,
}

impl Receiver {
    async fn start() -> Self {
        let received: Arc<Mutex<Vec<Received>>> = Arc::default();
        let status = Arc::new(AtomicU16::new(202));
        let router = Router::new()
            .route(
                "/webhook",
                post(
                    |State((received, status)): State<(
                        Arc<Mutex<Vec<Received>>>,
                        Arc<AtomicU16>,
                    )>,
                     headers: HeaderMap,
                     body: Bytes| async move {
                        let header = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned()
                        };
                        received.lock().unwrap().push(Received {
                            event: header("x-github-event"),
                            guid: header("x-github-delivery"),
                            hook: header("x-github-hook-id"),
                            signature: header("x-hub-signature-256"),
                            body: body.to_vec(),
                        });
                        StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap()
                    },
                ),
            )
            .with_state((received.clone(), status.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/webhook", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            url,
            received,
            status,
        }
    }

    fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }
}

fn config(receiver: &Receiver) -> Config {
    Config::from_json(
        &json!({
            "users": [{"id": 1, "login": "octocat"}, {"id": 2, "login": "reviewer"}],
            "tokens": {TOKEN: "octocat"},
            "repositories": [{"fullName": "acme/widgets", "defaultBranch": "trunk",
                              "workflows": [{"file": "ci.yml", "inputs": ["reason"]}]}],
            "webhooks": [
                {"url": receiver.url, "secret": REPOSITORY_SECRET,
                 "hook": {"repository": "acme/widgets", "hookId": 7}},
                {"url": receiver.url, "secret": APP_SECRET, "hook": {"app": true}},
            ],
        })
        .to_string(),
    )
    .unwrap()
}

/// A client of the simulator's two APIs.
struct Client {
    http: reqwest::Client,
    api: String,
}

impl Client {
    fn new(simulator: &Simulator) -> Self {
        Self {
            http: drasi_http_common::client::builder()
                .unwrap()
                .build()
                .unwrap(),
            api: simulator.api_url().to_owned(),
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut request = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.api))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// A control request that must succeed.
    async fn control(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, value) = self
            .call(method, &format!("control/{path}"), CONTROL, Some(body))
            .await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {value}"
        );
        value
    }

    async fn api(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(method, path, TOKEN, body).await
    }
}

fn verified(received: &Received) -> bool {
    [REPOSITORY_SECRET, APP_SECRET]
        .iter()
        .any(|secret| webhook::verify(secret.as_bytes(), Some(&received.signature), &received.body))
}

#[tokio::test]
async fn the_binary_prints_its_urls_first_and_serves_both_apis() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(
        &path,
        json!({"repositories": [{"fullName": "acme/widgets"}]}).to_string(),
    )
    .unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_drasi-github-simulator"))
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let urls: Value = serde_json::from_str(&first).unwrap();
    let api = urls["apiUrl"].as_str().unwrap().to_owned();
    assert_eq!(urls["controlUrl"], format!("{api}control/"));
    let http = drasi_http_common::client::builder()
        .unwrap()
        .build()
        .unwrap();
    let get = |path: String, token: &'static str| {
        let http = http.clone();
        async move {
            http.get(path)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    assert_eq!(get(format!("{api}repos/acme/widgets"), TOKEN).await, 200);
    assert_eq!(get(format!("{api}control/state"), CONTROL).await, 200);
    assert_eq!(get(format!("{api}control/state"), TOKEN).await, 401);
    assert_eq!(get(format!("{api}repos/acme/widgets"), CONTROL).await, 401);
    child.kill().unwrap();
    child.wait().unwrap();
    let checked = std::process::Command::new(env!("CARGO_BIN_EXE_drasi-github-simulator"))
        .args(["--check-config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(checked.status.success());
    std::fs::write(&path, r#"{"listen": "0.0.0.0:0"}"#).unwrap();
    let refused = std::process::Command::new(env!("CARGO_BIN_EXE_drasi-github-simulator"))
        .args(["--check-config", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!refused.status.success());
}

#[tokio::test]
async fn changes_queue_signed_deliveries_that_are_sent_only_on_request() {
    let receiver = Receiver::start().await;
    let simulator = Simulator::start(config(&receiver)).await.unwrap();
    let client = Client::new(&simulator);
    let opened = client
        .control(
            "POST",
            "repos/acme/widgets/issues",
            json!({"title": "Crash", "body": "It crashes", "labels": ["bug"]}),
        )
        .await;
    // One delivery for each webhook covering the repository.
    assert_eq!(opened["deliveries"].as_array().unwrap().len(), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(receiver.received().is_empty(), "nothing is sent on its own");
    let sent = client.control("POST", "webhooks/deliver", json!({})).await;
    assert_eq!(sent["deliveries"].as_array().unwrap().len(), 2);
    let received = receiver.received();
    assert_eq!(received.len(), 2);
    for delivery in &received {
        assert!(verified(delivery), "{delivery:?}");
        assert_eq!(delivery.event, "issues");
        assert_eq!(delivery.payload()["action"], "opened");
        assert_eq!(delivery.payload()["issue"]["labels"][0]["name"], "bug");
        assert_eq!(
            delivery.payload()["repository"]["full_name"],
            "acme/widgets"
        );
        assert!(uuid::Uuid::parse_str(&delivery.guid).is_ok());
    }
    let hooks: Vec<&str> = received
        .iter()
        .map(|delivery| delivery.hook.as_str())
        .collect();
    assert!(hooks.contains(&"7"));
    // Each attempt is in its webhook's delivery log, which the REST API serves.
    let (status, log) = client
        .api("GET", "repos/acme/widgets/hooks/7/deliveries", None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(log.as_array().unwrap().len(), 1);
    assert_eq!(
        (&log[0]["event"], &log[0]["status_code"]),
        (&json!("issues"), &json!(202))
    );
    // The object is in the REST API too.
    let (_, issue) = client.api("GET", "repos/acme/widgets/issues/1", None).await;
    assert_eq!(issue["body"], "It crashes");
    // A REST dispatch queues the workflow run GitHub starts.
    let (status, _) = client
        .api(
            "POST",
            "repos/acme/widgets/actions/workflows/ci.yml/dispatches",
            Some(json!({"ref": "trunk", "inputs": {"reason": "test"}})),
        )
        .await;
    assert_eq!(status, 204);
    let queued = client.control("GET", "webhooks", json!({})).await;
    let pending: Vec<&Value> = queued["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|delivery| delivery["state"] == "pending")
        .collect();
    assert_eq!(pending.len(), 2);
    assert!(pending
        .iter()
        .all(|delivery| delivery["event"] == "workflow_run"));
}

#[tokio::test]
async fn every_event_the_github_source_handles_can_be_produced() {
    let receiver = Receiver::start().await;
    let simulator = Simulator::start(config(&receiver)).await.unwrap();
    let client = Client::new(&simulator);
    let issue = client
        .control(
            "POST",
            "repos/acme/widgets/issues",
            json!({"title": "Crash"}),
        )
        .await["object"]
        .clone();
    let number = issue["number"].as_u64().unwrap();
    client
        .control(
            "PATCH",
            &format!("repos/acme/widgets/issues/{number}"),
            json!({"title": "Crash on start", "state": "closed"}),
        )
        .await;
    client
        .control(
            "POST",
            &format!("repos/acme/widgets/issues/{number}/comments"),
            json!({"body": "Seen it"}),
        )
        .await;
    let pull = client
        .control(
            "POST",
            "repos/acme/widgets/pulls",
            json!({"title": "Fix", "head": "fix", "headSha": "a".repeat(40)}),
        )
        .await["object"]
        .clone();
    let pull_number = pull["number"].as_u64().unwrap();
    client
        .control(
            "POST",
            &format!("repos/acme/widgets/issues/{pull_number}/labels"),
            json!({"labels": ["ready"]}),
        )
        .await;
    client
        .control(
            "POST",
            &format!("repos/acme/widgets/pulls/{pull_number}/reviews"),
            json!({"state": "approved", "sender": "reviewer"}),
        )
        .await;
    client
        .control("POST", "repos/acme/widgets/check-runs", json!({"name": "build", "headSha": "a".repeat(40), "status": "completed", "conclusion": "success"}))
        .await;
    client
        .control(
            "POST",
            &format!("repos/acme/widgets/statuses/{}", "a".repeat(40)),
            json!({"context": "ci/lint", "state": "success"}),
        )
        .await;
    let run = client
        .control(
            "POST",
            "repos/acme/widgets/runs",
            json!({"workflow": "ci.yml", "headSha": "a".repeat(40), "status": "in_progress"}),
        )
        .await["object"]
        .clone();
    client
        .control(
            "PATCH",
            &format!("repos/acme/widgets/runs/{}", run["id"]),
            json!({"status": "completed", "conclusion": "failure"}),
        )
        .await;
    client
        .control(
            "PATCH",
            &format!("repos/acme/widgets/pulls/{pull_number}"),
            json!({"headSha": "b".repeat(40)}),
        )
        .await;
    client
        .control(
            "PATCH",
            &format!("repos/acme/widgets/pulls/{pull_number}"),
            json!({"merged": true}),
        )
        .await;
    client
        .control(
            "POST",
            "repos/acme/widgets/push",
            json!({"commits": [{"message": "Merge the fix"}]}),
        )
        .await;
    client.control("POST", "webhooks/deliver", json!({})).await;
    // The repository webhook's copies, in order.
    let received: Vec<(String, Value)> = receiver
        .received()
        .into_iter()
        .filter(|delivery| delivery.hook == "7")
        .map(|delivery| (delivery.event.clone(), delivery.payload()))
        .collect();
    let seen: Vec<String> = received
        .iter()
        .map(|(event, payload)| match payload["action"].as_str() {
            Some(action) => format!("{event}.{action}"),
            None => event.clone(),
        })
        .collect();
    assert_eq!(
        seen,
        [
            "issues.opened",
            "issues.edited",
            "issues.closed",
            "issue_comment.created",
            "pull_request.opened",
            "pull_request.labeled",
            "pull_request_review.submitted",
            "check_run.completed",
            "status",
            "workflow_run.in_progress",
            "workflow_run.completed",
            "pull_request.synchronize",
            "pull_request.closed",
            "push",
        ]
    );
    let find = |name: &str| {
        received
            .iter()
            .find(|(event, payload)| {
                format!("{event}.{}", payload["action"].as_str().unwrap_or_default()) == name
            })
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(find("issues.edited")["changes"]["title"]["from"], "Crash");
    assert_eq!(find("pull_request.labeled")["label"]["name"], "ready");
    assert_eq!(
        find("pull_request_review.submitted")["review"]["state"],
        "approved"
    );
    assert_eq!(
        find("pull_request_review.submitted")["sender"]["login"],
        "reviewer"
    );
    assert_eq!(
        find("check_run.completed")["check_run"]["pull_requests"][0]["number"],
        pull_number
    );
    assert_eq!(find("pull_request.closed")["pull_request"]["merged"], true);
    assert_eq!(find("issue_comment.created")["issue"]["number"], number);
    let push = received
        .iter()
        .find(|(event, _)| event == "push")
        .unwrap()
        .1
        .clone();
    assert_eq!(push["ref"], "refs/heads/trunk");
    assert_eq!(push["head_commit"]["message"], "Merge the fix");
    // The REST API agrees with what was delivered.
    let (_, read) = client
        .api(
            "GET",
            &format!("repos/acme/widgets/pulls/{pull_number}/reviews"),
            None,
        )
        .await;
    assert_eq!(read[0]["state"], "APPROVED");
    let (_, runs) = client
        .api(
            "GET",
            &format!("repos/acme/widgets/commits/{}/check-runs", "a".repeat(40)),
            None,
        )
        .await;
    assert_eq!(runs["check_runs"][0]["conclusion"], "success");
}

/// A GraphQL operation of the reader's, against the simulator.
async fn graphql(client: &Client, (operation, query): (&str, &str), variables: Value) -> Value {
    let mut variables = variables;
    variables["owner"] = "acme".into();
    variables["name"] = "widgets".into();
    let (status, answer) = client
        .api(
            "POST",
            "graphql",
            Some(json!({"operationName": operation, "query": query, "variables": variables})),
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    assert!(answer.get("errors").is_none(), "{answer}");
    answer["data"]["repository"].clone()
}

#[tokio::test]
async fn the_graphs_objects_links_and_events_can_be_produced() {
    let receiver = Receiver::start().await;
    let simulator = Simulator::start(config(&receiver)).await.unwrap();
    let client = Client::new(&simulator);
    let owner = client
        .control("PUT", "owners/acme", json!({"type": "User"}))
        .await;
    assert_eq!(owner, json!({"owner": "acme", "type": "User"}));
    let (_, repository) = client.api("GET", "repos/acme/widgets", None).await;
    assert_eq!(repository["owner"]["type"], "User");
    let issue = |title: &'static str| {
        let client = &client;
        async move {
            client
                .control("POST", "repos/acme/widgets/issues", json!({"title": title}))
                .await["object"]
                .clone()
        }
    };
    let (epic, part) = (issue("Epic").await, issue("Part").await);
    let pull = client
        .control(
            "POST",
            "repos/acme/widgets/pulls",
            json!({"title": "Fix", "body": "Fixes #1", "head": "fix"}),
        )
        .await["object"]
        .clone();
    let pull_number = pull["number"].as_u64().unwrap();
    let milestone = client
        .control(
            "POST",
            "repos/acme/widgets/milestones",
            json!({"title": "v1", "dueOn": "2026-12-20T00:00:00Z"}),
        )
        .await["object"]
        .clone();
    for number in [2, pull_number] {
        client
            .control(
                "PUT",
                &format!("repos/acme/widgets/issues/{number}/milestone"),
                json!({"milestone": milestone["number"]}),
            )
            .await;
    }
    client
        .control(
            "PATCH",
            "repos/acme/widgets/milestones/1",
            json!({"state": "closed"}),
        )
        .await;
    let comment = client
        .control(
            "POST",
            &format!("repos/acme/widgets/pulls/{pull_number}/review-comments"),
            json!({"body": "Rename this.", "path": "src/lib.rs", "line": 12, "sender": "reviewer"}),
        )
        .await["object"]
        .clone();
    let reply = client
        .control(
            "POST",
            &format!(
                "repos/acme/widgets/review-comments/{}/replies",
                comment["id"]
            ),
            json!({"body": "Done."}),
        )
        .await["object"]
        .clone();
    assert_eq!(reply["in_reply_to_id"], comment["id"]);
    client
        .control(
            "PATCH",
            &format!("repos/acme/widgets/review-comments/{}", comment["id"]),
            json!({"body": "Rename this, please."}),
        )
        .await;
    let release = client
        .control(
            "POST",
            "repos/acme/widgets/releases",
            json!({"tag": "v1.0.0", "sha": "c".repeat(40)}),
        )
        .await["object"]
        .clone();
    let added = client
        .control(
            "POST",
            "repos/acme/widgets/issues/1/sub-issues",
            json!({"issue": 2}),
        )
        .await;
    assert_eq!(added["object"]["sub_issue"]["id"], part["id"]);
    // A Development-panel link has no webhook.
    let link = client
        .control(
            "POST",
            &format!("repos/acme/widgets/pulls/{pull_number}/links"),
            json!({"issue": 2}),
        )
        .await;
    assert_eq!(link["deliveries"], json!([]));
    assert_eq!(link["object"]["closes"], json!([part["id"], epic["id"]]));
    client.control("POST", "webhooks/deliver", json!({})).await;
    let received: Vec<(String, Value)> = receiver
        .received()
        .into_iter()
        .filter(|delivery| delivery.hook == "7")
        .map(|delivery| {
            (
                format!(
                    "{}.{}",
                    delivery.event,
                    delivery.payload()["action"].as_str().unwrap_or_default()
                ),
                delivery.payload(),
            )
        })
        .collect();
    let seen: Vec<&str> = received.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        seen,
        [
            "issues.opened",
            "issues.opened",
            "pull_request.opened",
            "milestone.created",
            "issues.milestoned",
            "pull_request.milestoned",
            "milestone.closed",
            "pull_request_review.submitted",
            "pull_request_review_comment.created",
            "pull_request_review.submitted",
            "pull_request_review_comment.created",
            "pull_request_review_comment.edited",
            "release.created",
            "release.published",
            "sub_issues.sub_issue_added",
        ]
    );
    let payload = |name: &str| {
        received
            .iter()
            .find(|(seen, _)| seen == name)
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(payload("issues.milestoned")["milestone"]["title"], "v1");
    assert_eq!(payload("milestone.closed")["milestone"]["state"], "closed");
    let review = payload("pull_request_review.submitted");
    assert_eq!(review["review"]["state"], "commented");
    let created = payload("pull_request_review_comment.created");
    assert_eq!(
        created["comment"]["pull_request_review_id"],
        review["review"]["id"]
    );
    assert_eq!(created["pull_request"]["number"], pull_number);
    assert_eq!(
        payload("pull_request_review_comment.edited")["changes"]["body"]["from"],
        "Rename this."
    );
    assert_eq!(
        payload("release.published")["release"]["tag_name"],
        "v1.0.0"
    );
    let sub_issue = payload("sub_issues.sub_issue_added");
    assert_eq!(sub_issue["parent_issue"]["id"], epic["id"]);
    assert_eq!(sub_issue["sub_issue"]["number"], 2);
    // The REST reads agree.
    let (_, parent) = client
        .api("GET", "repos/acme/widgets/issues/2/parent", None)
        .await;
    assert_eq!(parent["id"], epic["id"]);
    let (_, comments) = client
        .api(
            "GET",
            &format!("repos/acme/widgets/pulls/{pull_number}/comments"),
            None,
        )
        .await;
    assert_eq!(comments.as_array().unwrap().len(), 2);
    let (_, read) = client
        .api("GET", "repos/acme/widgets/milestones/1", None)
        .await;
    assert_eq!(
        (&read["state"], &read["open_issues"]),
        (&json!("closed"), &json!(2))
    );
    let (_, latest) = client
        .api("GET", "repos/acme/widgets/releases/latest", None)
        .await;
    assert_eq!(latest["id"], release["id"]);
    // So do the GraphQL reads: the link and the description's "Fixes #1".
    let closing = graphql(
        &client,
        queries::CLOSING_ISSUES,
        json!({"number": pull_number}),
    )
    .await;
    let full_id = |object: &Value| json!({"fullDatabaseId": object["id"].to_string()});
    assert_eq!(
        closing["pullRequest"]["closingIssuesReferences"]["nodes"],
        json!([full_id(&part), full_id(&epic)])
    );
    let links = graphql(&client, queries::OPEN_PULL_REQUEST_LINKS, json!({})).await;
    assert_eq!(
        links["pullRequests"]["nodes"][0]["reviewThreads"]["totalCount"], 1,
        "a reply is in its comment's thread"
    );
    let parents = graphql(&client, queries::OPEN_ISSUE_PARENTS, json!({})).await;
    assert_eq!(parents["issues"]["nodes"][1]["parent"], full_id(&epic));
    let commit = graphql(&client, queries::RELEASE_COMMIT, json!({"tag": "v1.0.0"})).await;
    assert_eq!(commit["release"]["tagCommit"]["oid"], "c".repeat(40));
    // Undoing each change.
    let before = receiver.received().len();
    client
        .control(
            "DELETE",
            &format!("repos/acme/widgets/review-comments/{}", reply["id"]),
            json!({}),
        )
        .await;
    client
        .control(
            "DELETE",
            "repos/acme/widgets/issues/1/sub-issues/2",
            json!({}),
        )
        .await;
    let unlinked = client
        .control(
            "DELETE",
            &format!("repos/acme/widgets/pulls/{pull_number}/links/2"),
            json!({}),
        )
        .await;
    assert_eq!(unlinked["object"]["closes"], json!([epic["id"]]));
    client
        .control("DELETE", "repos/acme/widgets/milestones/1", json!({}))
        .await;
    client
        .control(
            "DELETE",
            &format!("repos/acme/widgets/releases/{}", release["id"]),
            json!({}),
        )
        .await;
    client.control("POST", "webhooks/deliver", json!({})).await;
    let undone: Vec<String> = receiver.received()[before..]
        .iter()
        .filter(|delivery| delivery.hook == "7")
        .map(|delivery| {
            format!(
                "{}.{}",
                delivery.event,
                delivery.payload()["action"].as_str().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        undone,
        [
            "pull_request_review_comment.deleted",
            "sub_issues.sub_issue_removed",
            "milestone.deleted",
            "release.deleted",
        ]
    );
    let (status, _) = client
        .api("GET", "repos/acme/widgets/issues/2/parent", None)
        .await;
    assert_eq!(status, 404);
    let (_, issue) = client.api("GET", "repos/acme/widgets/issues/2", None).await;
    assert_eq!(issue["milestone"], Value::Null);
    let (status, _) = client
        .api("GET", "repos/acme/widgets/releases/latest", None)
        .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn deliveries_are_held_released_dropped_replayed_and_failed_on_request() {
    let receiver = Receiver::start().await;
    let mut config = config(&receiver);
    config.webhooks.truncate(1);
    let simulator = Simulator::start(config).await.unwrap();
    let client = Client::new(&simulator);
    let ids = |value: &Value| -> Vec<u64> {
        value["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_u64().unwrap())
            .collect()
    };
    let first = ids(&client
        .control("POST", "repos/acme/widgets/issues", json!({"title": "One"}))
        .await)[0];
    let second = ids(&client
        .control("POST", "repos/acme/widgets/issues", json!({"title": "Two"}))
        .await)[0];
    // Held: not sent with the others.
    assert_eq!(
        client
            .control("POST", &format!("webhooks/{first}/hold"), json!({}))
            .await["state"],
        "held"
    );
    client.control("POST", "webhooks/deliver", json!({})).await;
    assert_eq!(receiver.received().len(), 1);
    assert_eq!(receiver.received()[0].payload()["issue"]["title"], "Two");
    // Released: sent next, after the later one.
    client
        .control("POST", &format!("webhooks/{first}/release"), json!({}))
        .await;
    client
        .control("POST", &format!("webhooks/{first}/deliver"), json!({}))
        .await;
    assert_eq!(receiver.received()[1].payload()["issue"]["title"], "One");
    // A sent delivery is not sent again without a replay.
    let (status, _) = client
        .call(
            "POST",
            &format!("control/webhooks/{first}/deliver"),
            CONTROL,
            None,
        )
        .await;
    assert_eq!(status, 409);
    // Replayed with the same GUID, as GitHub redelivers; or with a new one.
    let replay = client
        .control("POST", &format!("webhooks/{second}/replay"), json!({}))
        .await;
    let fresh = client
        .control(
            "POST",
            &format!("webhooks/{second}/replay"),
            json!({"newGuid": true}),
        )
        .await;
    client.control("POST", "webhooks/deliver", json!({})).await;
    let received = receiver.received();
    assert_eq!(received[2].guid, received[0].guid);
    assert_ne!(received[3].guid, received[0].guid);
    assert_eq!(replay["redelivery"], true);
    assert_eq!(fresh["redelivery"], false);
    // Dropped: never sent, never logged.
    let dropped = ids(&client
        .control(
            "POST",
            "repos/acme/widgets/issues",
            json!({"title": "Lost"}),
        )
        .await)[0];
    client
        .control("POST", &format!("webhooks/{dropped}/drop"), json!({}))
        .await;
    // Failed before reaching the receiver: logged as a failed attempt.
    let failed = ids(&client
        .control(
            "POST",
            "repos/acme/widgets/issues",
            json!({"title": "Failed"}),
        )
        .await)[0];
    client
        .control("POST", "webhooks/fail-next", json!({}))
        .await;
    let (status, attempt) = client
        .call(
            "POST",
            &format!("control/webhooks/{failed}/deliver"),
            CONTROL,
            None,
        )
        .await;
    assert_eq!((status, &attempt["state"]), (502, &json!("failed")));
    // Refused by the receiver: failed and logged with its status.
    receiver.status.store(500, Ordering::SeqCst);
    let refused = ids(&client
        .control(
            "POST",
            "repos/acme/widgets/issues",
            json!({"title": "Refused"}),
        )
        .await)[0];
    let (status, _) = client
        .call(
            "POST",
            &format!("control/webhooks/{refused}/deliver"),
            CONTROL,
            None,
        )
        .await;
    assert_eq!(status, 502);
    assert_eq!(receiver.received().len(), 5);
    let (_, log) = client
        .api("GET", "repos/acme/widgets/hooks/7/deliveries", None)
        .await;
    let codes: Vec<(u64, bool)> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["status_code"].as_u64().unwrap(),
                entry["redelivery"].as_bool().unwrap(),
            )
        })
        .collect();
    // Newest first: refused, failed, the fresh replay, the redelivery, One, Two.
    assert_eq!(
        codes,
        [
            (500, false),
            (0, false),
            (202, false),
            (202, true),
            (202, false),
            (202, false)
        ]
    );
    // A failed delivery is replayed once the receiver is back.
    receiver.status.store(200, Ordering::SeqCst);
    let again = client
        .control("POST", &format!("webhooks/{failed}/replay"), json!({}))
        .await;
    let delivered = client
        .control(
            "POST",
            &format!("webhooks/{}/deliver", again["id"]),
            json!({}),
        )
        .await;
    assert_eq!(delivered["state"], "delivered");
    assert_eq!(
        receiver.received().last().unwrap().payload()["issue"]["title"],
        "Failed"
    );
}

#[tokio::test]
async fn faults_holds_and_agent_tasks_are_controlled() {
    let receiver = Receiver::start().await;
    let simulator = Simulator::start(config(&receiver)).await.unwrap();
    let client = Client::new(&simulator);
    // An answer lost after the task was made, and the task hidden from the list.
    client
        .control("POST", "faults", json!({"method": "POST", "path": "agents/repos/acme/widgets/tasks", "phase": "after", "kind": "status", "status": 502, "hide": true}))
        .await;
    let (status, _) = client
        .api(
            "POST",
            "agents/repos/acme/widgets/tasks",
            Some(json!({"prompt": "Fix it"})),
        )
        .await;
    assert_eq!(status, 502);
    let (_, listed) = client
        .api("GET", "agents/repos/acme/widgets/tasks", None)
        .await;
    assert_eq!(listed["tasks"], json!([]));
    client.control("POST", "reveal", json!({})).await;
    let (_, listed) = client
        .api("GET", "agents/repos/acme/widgets/tasks", None)
        .await;
    let task = listed["tasks"][0]["id"].as_str().unwrap().to_owned();
    // A prompt longer than GitHub accepts.
    let (status, refused) = client
        .api(
            "POST",
            "agents/repos/acme/widgets/tasks",
            Some(json!({"prompt": "x".repeat(30_001)})),
        )
        .await;
    assert_eq!(status, 400);
    assert!(refused["message"].as_str().unwrap().contains("30000"));
    // GitHub's summarized names, and the task's progress.
    client
        .control("PUT", "task-name", json!({"name": "Fixing the crash"}))
        .await;
    let (_, named) = client
        .api(
            "POST",
            "agents/repos/acme/widgets/tasks",
            Some(json!({"prompt": "Fix it\nDetails"})),
        )
        .await;
    assert_eq!(named["name"], "Fixing the crash");
    client
        .control("PATCH", &format!("tasks/{task}"), json!({"state": "completed", "artifacts": [{"type": "pull", "provider": "github", "data": {"id": 9}}]}))
        .await;
    let (_, read) = client
        .api(
            "GET",
            &format!("agents/repos/acme/widgets/tasks/{task}"),
            None,
        )
        .await;
    assert_eq!(read["state"], "completed");
    // An answer held on a chosen route until released.
    let hold = client
        .control(
            "POST",
            "holds",
            json!({"method": "GET", "path": "repos/acme/widgets/issues"}),
        )
        .await;
    let held = tokio::spawn({
        let http = client.http.clone();
        let url = format!("{}repos/acme/widgets/issues", client.api);
        async move {
            http.get(url)
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!held.is_finished());
    client
        .control("DELETE", &format!("holds/{}", hold["id"]), json!({}))
        .await;
    assert_eq!(held.await.unwrap(), 200);
    // Transport faults before the effect; then none remain.
    client
        .control("POST", "faults", json!({"method": "GET", "path": "repos/acme/widgets", "phase": "before", "kind": "disconnect"}))
        .await;
    let dropped = client
        .http
        .get(format!("{}repos/acme/widgets", client.api))
        .bearer_auth(TOKEN)
        .send()
        .await;
    assert!(dropped.is_err() || dropped.unwrap().bytes().await.is_err());
    assert_eq!(client.control("GET", "faults", json!({})).await, json!([]));
    let (status, _) = client
        .call("POST", "control/faults", CONTROL, Some(json!({"method": "GET", "path": "control/state", "phase": "before", "kind": "disconnect"})))
        .await;
    assert_eq!(status, 422);
    // The snapshot holds it all.
    let state = client.control("GET", "state", json!({})).await;
    assert_eq!(state["github"]["tasks"].as_array().unwrap().len(), 2);
    assert!(state["github"]["requests"].as_array().unwrap().len() > 5);
    assert!(state["webhooks"]["destinations"][0].get("secret").is_none());
}

/// An App's installation token restricted to repositories, minted through
/// the REST API, reads only those: GraphQL leaves out what links to the
/// others, as GitHub returns only the nodes a token can read.
#[tokio::test]
async fn a_restricted_installation_token_sees_only_its_repositories_links() {
    let config = Config::from_json(
        &json!({
            "repositories": [{"fullName": "acme/widgets"}, {"fullName": "acme/gadgets"}],
            "app": {
                "privateKeyPem": drasi_github_common::testing::app_key(),
                "installations": [{"owner": "acme"}],
            },
        })
        .to_string(),
    )
    .unwrap();
    let simulator = Simulator::start(config).await.unwrap();
    let client = Client::new(&simulator);
    let issue = client
        .control(
            "POST",
            "repos/acme/gadgets/issues",
            json!({"title": "The bug"}),
        )
        .await["object"]
        .clone();
    let pull = client
        .control(
            "POST",
            "repos/acme/widgets/pulls",
            json!({"title": "The fix", "head": "fix"}),
        )
        .await["object"]
        .clone();
    let number = pull["number"].as_u64().unwrap();
    let linked = client
        .control(
            "POST",
            &format!("repos/acme/widgets/pulls/{number}/links"),
            json!({"issue": issue["number"], "repository": "acme/gadgets"}),
        )
        .await;
    assert_eq!(linked["object"]["closes"], json!([issue["id"]]));

    let jwt = drasi_github_common::GitHubApp::new(
        &drasi_github_common::testing::APP_ID.to_string(),
        &drasi_github_common::testing::app_key(),
        drasi_github_common::GitHubClientOptions::for_api(simulator.api_url()).unwrap(),
    )
    .unwrap()
    .jwt()
    .unwrap();
    let (status, installation) = client
        .call("GET", "repos/acme/widgets/installation", jwt.secret(), None)
        .await;
    assert_eq!(status, 200, "{installation}");
    let installation = installation["id"].as_u64().unwrap();
    let mint = |repositories: Value| {
        let (client, jwt) = (&client, &jwt);
        async move {
            let (status, answer) = client
                .call(
                    "POST",
                    &format!("app/installations/{installation}/access_tokens"),
                    jwt.secret(),
                    Some(json!({ "repositories": repositories })),
                )
                .await;
            assert_eq!(status, 201, "{answer}");
            answer["token"].as_str().unwrap().to_owned()
        }
    };
    let closing = |token: String| {
        let client = &client;
        async move {
            let (operation, query) = queries::CLOSING_ISSUES;
            let (status, answer) = client
                .call(
                    "POST",
                    "graphql",
                    &token,
                    Some(json!({"operationName": operation, "query": query,
                        "variables": {"owner": "acme", "name": "widgets", "number": number}})),
                )
                .await;
            assert_eq!(status, 200, "{answer}");
            answer["data"]["repository"]["pullRequest"]["closingIssuesReferences"]["nodes"].clone()
        }
    };
    let both = mint(json!(["widgets", "gadgets"])).await;
    assert_eq!(
        closing(both).await,
        json!([{"fullDatabaseId": issue["id"].to_string()}])
    );
    let widgets = mint(json!(["widgets"])).await;
    let (status, _) = client
        .call("GET", "repos/acme/gadgets", &widgets, None)
        .await;
    assert_eq!(
        status, 404,
        "a repository the token doesn't reach is not found"
    );
    assert_eq!(closing(widgets).await, json!([]));
}
