// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published schemas, checked against the simulator itself:
//! `schemas/config.schema.json` accepts what the simulator accepts, and
//! every request and answer of a control session fits
//! `schemas/control.openapi.json`, whose every operation the session uses.

#![allow(clippy::unwrap_used)]

use axum::{http::StatusCode, routing::post, Router};
use drasi_github_common::testing;
use drasi_github_simulator::{Config, Simulator};
use jsonschema::{Draft, JSONSchema};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

const CONTROL: &str = "sim-control-token";

fn file(path: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    serde_json::from_slice(&std::fs::read(&path).unwrap())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn compile(schema: &Value) -> JSONSchema {
    JSONSchema::options()
        .with_draft(Draft::Draft7)
        .compile(schema)
        .unwrap_or_else(|error| panic!("the schema doesn't compile: {error}"))
}

/// Why `value` doesn't fit `schema`, if it doesn't.
fn errors(schema: &JSONSchema, value: &Value) -> Vec<String> {
    match schema.validate(value) {
        Ok(()) => Vec::new(),
        Err(errors) => errors
            .map(|error| format!("{}: {error}", error.instance_path))
            .collect(),
    }
}

#[test]
fn the_configuration_schema_accepts_what_the_simulator_accepts() {
    let schema = compile(&file("schemas/config.schema.json"));
    let app = json!({
        "repositories": [{"fullName": "acme/widgets"}],
        "app": {"id": 4242, "privateKeyPem": testing::app_key(),
                "installations": [{"owner": "acme"}, {"owner": "octo-org", "repositories": ["octo-org/tools"]}]},
        "webhooks": [
            {"url": "http://127.0.0.1:9100/webhook", "secret": "s1", "hook": {"app": true}},
            {"url": "http://127.0.0.1:9101/webhook", "secret": "s2", "hook": {"repository": "acme/widgets", "hookId": 7}},
            {"url": "https://[::1]:9102/hooks?x=1", "secret": "s3", "hook": {"organization": "acme", "hookId": 8}},
        ],
        "taskName": "Fixing it",
    });
    for good in [json!({}), file("examples/config.json"), app] {
        assert_eq!(errors(&schema, &good), Vec::<String>::new(), "{good:#}");
        Config::from_json(&good.to_string()).unwrap();
    }
    // Refused by both.
    for bad in [
        json!({"unknown": true}),
        json!({"listen": "0.0.0.0:0"}),
        json!({"users": []}),
        json!({"users": [{"id": 0, "login": "zero"}]}),
        json!({"repositories": [{"fullName": "nope"}]}),
        json!({"repositories": [{"fullName": "acme/.."}]}),
        json!({"repositories": [{"fullName": "acme/widgets", "defaultBranch": ""}]}),
        json!({"webhooks": [{"url": "http://example.com/hook", "secret": "s", "hook": {"app": true}}]}),
        json!({"webhooks": [{"url": "http://127.0.0.1:1/hook", "secret": "", "hook": {"app": true}}]}),
        json!({"webhooks": [{"url": "http://127.0.0.1:1/hook", "secret": "s", "hook": {"app": true, "hookId": 1}}]}),
        json!({"webhooks": [{"url": "http://127.0.0.1:1/hook", "secret": "s", "hook": {"repository": "acme/widgets"}}]}),
        json!({"app": {"privateKeyPem": "x", "privateKeyPath": "y"}}),
        json!({"app": {}}),
    ] {
        assert!(
            !errors(&schema, &bad).is_empty(),
            "the schema accepts {bad}"
        );
        assert!(
            Config::from_json(&bad.to_string()).is_err(),
            "the simulator accepts {bad}"
        );
    }
    // What the schema says it can't check, the simulator refuses.
    for unchecked in [
        json!({"tokens": {"t": "nobody"}}),
        json!({"controlToken": "sim-token"}),
        json!({"users": [{"id": 1, "login": "a"}, {"id": 1, "login": "b"}]}),
        json!({"repositories": [{"fullName": "acme/widgets"}, {"fullName": "ACME/Widgets"}]}),
    ] {
        assert_eq!(errors(&schema, &unchecked), Vec::<String>::new());
        assert!(Config::from_json(&unchecked.to_string()).is_err());
    }
}

/// The control API as the OpenAPI document describes it.
struct Control {
    http: reqwest::Client,
    base: String,
    document: Value,
    definitions: Value,
    used: BTreeSet<(String, String)>,
}

impl Control {
    fn new(simulator: &Simulator) -> Self {
        let document = file("schemas/control.openapi.json");
        let definitions: Value = serde_json::from_str(
            &document["components"]["schemas"]
                .to_string()
                .replace("#/components/schemas/", "#/definitions/"),
        )
        .unwrap();
        Self {
            http: drasi_http_common::client::builder()
                .unwrap()
                .no_proxy()
                .build()
                .unwrap(),
            base: simulator.api_url().trim_end_matches('/').to_owned(),
            document,
            definitions,
            used: BTreeSet::new(),
        }
    }

    /// `schema`, with the document's schemas to resolve its references.
    fn schema(&self, schema: &Value) -> JSONSchema {
        let schema: Value = serde_json::from_str(
            &schema
                .to_string()
                .replace("#/components/schemas/", "#/definitions/"),
        )
        .unwrap();
        compile(&json!({"definitions": self.definitions, "allOf": [schema]}))
    }

    /// The template and operation of the documented route `method path`.
    fn operation(&self, method: &str, path: &str) -> (String, Value) {
        let parts: Vec<&str> = path.split('/').collect();
        let mut matches: Vec<(usize, &String, &Value)> = self.document["paths"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(template, item)| {
                let segments: Vec<&str> = template.split('/').collect();
                let fits = segments.len() == parts.len()
                    && segments
                        .iter()
                        .zip(&parts)
                        .all(|(segment, part)| segment.starts_with('{') || segment == part);
                let operation = item.get(method.to_ascii_lowercase())?;
                fits.then(|| {
                    let literal = segments.iter().filter(|segment| !segment.starts_with('{'));
                    (literal.count(), template, operation)
                })
            })
            .collect();
        matches.sort_by_key(|(literal, _, _)| std::cmp::Reverse(*literal));
        let (_, template, operation) = matches
            .first()
            .unwrap_or_else(|| panic!("{method} {path} is not in the OpenAPI document"));
        ((*template).clone(), (*operation).clone())
    }

    /// Sends a control request; checks the body and the answer against the
    /// document, and answers the status and body.
    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.send(method, path, body, true).await
    }

    /// Sends a request whose body the document refuses; checks the answer.
    async fn refused(&mut self, method: &str, path: &str, body: Value) -> (u16, Value) {
        self.send(method, path, Some(body), false).await
    }

    async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
        check: bool,
    ) -> (u16, Value) {
        let (template, operation) = self.operation(method, path);
        if let Some(body) = body.as_ref().filter(|_| check) {
            let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
            assert!(!schema.is_null(), "{method} {template} takes no body");
            let found = errors(&self.schema(schema), body);
            assert!(
                found.is_empty(),
                "{method} {template} body {body}: {found:#?}"
            );
        }
        let mut request = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .bearer_auth(CONTROL);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let answer: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        let declared = &operation["responses"][status.to_string()];
        assert!(
            !declared.is_null(),
            "{method} {template} answered {status}, which the document doesn't declare: {answer}"
        );
        let schema = &declared["content"]["application/json"]["schema"];
        let found = errors(&self.schema(schema), &answer);
        assert!(
            found.is_empty(),
            "{method} {template} {status}: {found:#?}\n{answer:#}"
        );
        self.used
            .insert((method.to_ascii_lowercase(), template.clone()));
        (status, answer)
    }

    /// Every documented operation the session didn't use.
    fn unused(&self) -> Vec<String> {
        let mut unused = Vec::new();
        for (template, item) in self.document["paths"].as_object().unwrap() {
            for method in item.as_object().unwrap().keys() {
                if !self.used.contains(&(method.clone(), template.clone())) {
                    unused.push(format!("{method} {template}"));
                }
            }
        }
        unused
    }
}

/// A receiver on loopback that answers 204.
async fn receiver() -> String {
    let router = Router::new().route("/webhook", post(|| async { StatusCode::NO_CONTENT }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/webhook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

#[tokio::test]
async fn every_control_request_and_answer_fits_the_openapi_document() {
    let config = json!({
        "users": [{"id": 1, "login": "octocat"}, {"id": 2, "login": "hubot"}],
        "repositories": [{"fullName": "acme/widgets", "workflows": [{"file": "ci.yml", "inputs": ["pr_url"]}]}],
        "webhooks": [{"url": receiver().await, "secret": "s", "hook": {"repository": "acme/widgets", "hookId": 1}}],
    });
    let simulator = Simulator::start(Config::from_json(&config.to_string()).unwrap())
        .await
        .unwrap();
    let mut control = Control::new(&simulator);
    let repo = "/control/repos/acme/widgets";
    let id = |answer: &Value| answer["object"]["id"].as_u64().unwrap();

    control.call("GET", "/control/state", None).await;
    let (status, _) = control
        .call(
            "POST",
            "/control/repositories",
            Some(json!({"fullName": "acme/gadgets", "defaultBranch": "main"})),
        )
        .await;
    assert_eq!(status, 201);
    control
        .call(
            "PUT",
            &format!("{repo}/default-branch"),
            Some(json!({"branch": "trunk"})),
        )
        .await;
    control
        .call(
            "POST",
            &format!("{repo}/workflows"),
            Some(json!({"file": "release.yml", "inputs": ["tag"]})),
        )
        .await;

    // Changes, in an order that makes each possible.
    let (_, issue) = control
        .call(
            "POST",
            &format!("{repo}/issues"),
            Some(json!({"title": "Widget breaks", "body": "It breaks.", "labels": ["bug"], "sender": "hubot"})),
        )
        .await;
    let number = issue["object"]["number"].as_u64().unwrap();
    control
        .call(
            "PATCH",
            &format!("{repo}/issues/{number}"),
            Some(json!({"title": "Widget breaks often", "state": "closed", "stateReason": "not_planned"})),
        )
        .await;
    control
        .call(
            "POST",
            &format!("{repo}/issues/{number}/labels"),
            Some(json!({"label": "triage"})),
        )
        .await;
    control
        .call(
            "DELETE",
            &format!("{repo}/issues/{number}/labels/triage"),
            None,
        )
        .await;
    let (_, comment) = control
        .call(
            "POST",
            &format!("{repo}/issues/{number}/comments"),
            Some(json!({"body": "Seen it."})),
        )
        .await;
    let comment = id(&comment);
    control
        .call(
            "PATCH",
            &format!("{repo}/comments/{comment}"),
            Some(json!({"body": "Seen it twice."})),
        )
        .await;
    control
        .call("DELETE", &format!("{repo}/comments/{comment}"), None)
        .await;
    let (_, pull) = control
        .call(
            "POST",
            &format!("{repo}/pulls"),
            Some(json!({"title": "Refactor", "head": "refactor", "base": "trunk", "draft": true, "labels": [{"name": "review"}]})),
        )
        .await;
    let pull_number = pull["object"]["number"].as_u64().unwrap();
    let (_, pull) = control
        .call(
            "PATCH",
            &format!("{repo}/pulls/{pull_number}"),
            Some(json!({"draft": false, "headSha": "0123456789abcdef0123456789abcdef01234567"})),
        )
        .await;
    let head = pull["object"]["head"]["sha"].as_str().unwrap().to_owned();
    control
        .call(
            "POST",
            &format!("{repo}/pulls/{pull_number}/reviews"),
            Some(json!({"state": "changes_requested", "body": "Not yet."})),
        )
        .await;
    // Owners, milestones, review comments, releases, sub-issues and links.
    control
        .call("PUT", "/control/owners/acme", Some(json!({"type": "User"})))
        .await;
    let (_, milestone) = control
        .call(
            "POST",
            &format!("{repo}/milestones"),
            Some(json!({"title": "v1", "dueOn": "2026-12-20T00:00:00Z", "description": "First"})),
        )
        .await;
    let milestone = milestone["object"]["number"].as_u64().unwrap();
    control
        .call(
            "PUT",
            &format!("{repo}/issues/{pull_number}/milestone"),
            Some(json!({"milestone": milestone})),
        )
        .await;
    control
        .call(
            "PATCH",
            &format!("{repo}/milestones/{milestone}"),
            Some(json!({"title": "v1.0", "state": "closed"})),
        )
        .await;
    let (_, review_comment) = control
        .call(
            "POST",
            &format!("{repo}/pulls/{pull_number}/review-comments"),
            Some(json!({"body": "Rename this.", "path": "src/lib.rs", "line": 12})),
        )
        .await;
    let review_comment = id(&review_comment);
    control
        .call(
            "POST",
            &format!("{repo}/review-comments/{review_comment}/replies"),
            Some(json!({"body": "Done.", "sender": "hubot"})),
        )
        .await;
    control
        .call(
            "PATCH",
            &format!("{repo}/review-comments/{review_comment}"),
            Some(json!({"body": "Rename this, please."})),
        )
        .await;
    control
        .call(
            "DELETE",
            &format!("{repo}/review-comments/{review_comment}"),
            None,
        )
        .await;
    let (_, release) = control
        .call(
            "POST",
            &format!("{repo}/releases"),
            Some(json!({"tag": "v1.0.0", "draft": true})),
        )
        .await;
    let release = id(&release);
    control
        .call(
            "PATCH",
            &format!("{repo}/releases/{release}"),
            Some(json!({"draft": false, "name": "One"})),
        )
        .await;
    control
        .call("DELETE", &format!("{repo}/releases/{release}"), None)
        .await;
    let issue_number = |answer: &Value| answer["object"]["number"].as_u64().unwrap();
    let (_, epic) = control
        .call(
            "POST",
            &format!("{repo}/issues"),
            Some(json!({"title": "Epic"})),
        )
        .await;
    let (_, part) = control
        .call(
            "POST",
            &format!("{repo}/issues"),
            Some(json!({"title": "Part"})),
        )
        .await;
    let (epic, part) = (issue_number(&epic), issue_number(&part));
    let (_, added) = control
        .call(
            "POST",
            &format!("{repo}/issues/{epic}/sub-issues"),
            Some(json!({"issue": part})),
        )
        .await;
    assert_eq!(added["object"]["sub_issue"]["number"], part);
    control
        .call(
            "DELETE",
            &format!("{repo}/issues/{epic}/sub-issues/{part}"),
            None,
        )
        .await;
    let (_, link) = control
        .call(
            "POST",
            &format!("{repo}/pulls/{pull_number}/links"),
            Some(json!({"issue": epic})),
        )
        .await;
    assert_eq!(
        link["deliveries"],
        json!([]),
        "GitHub sends no webhook for a link"
    );
    assert_eq!(link["object"]["closes"].as_array().map(Vec::len), Some(1));
    control
        .call(
            "DELETE",
            &format!("{repo}/pulls/{pull_number}/links/{epic}"),
            None,
        )
        .await;
    control
        .call("DELETE", &format!("{repo}/milestones/{milestone}"), None)
        .await;
    control
        .call(
            "POST",
            &format!("{repo}/check-runs"),
            Some(json!({"headSha": head, "name": "ci", "status": "completed", "conclusion": "success"})),
        )
        .await;
    control
        .call(
            "POST",
            &format!("{repo}/statuses/{head}"),
            Some(json!({"state": "pending", "context": "lint", "description": "Linting", "targetUrl": "https://ci.test/1"})),
        )
        .await;
    let (_, run) = control
        .call(
            "POST",
            &format!("{repo}/runs"),
            Some(json!({"workflow": "ci.yml", "headSha": head, "status": "in_progress"})),
        )
        .await;
    let run = id(&run);
    control
        .call(
            "PATCH",
            &format!("{repo}/runs/{run}"),
            Some(json!({"status": "completed", "conclusion": "failure"})),
        )
        .await;
    control
        .call(
            "POST",
            &format!("{repo}/push"),
            Some(json!({"commits": ["Fix the widget", {"message": "Test it"}], "forced": false})),
        )
        .await;
    control
        .call(
            "PATCH",
            &format!("{repo}/pulls/{pull_number}"),
            Some(json!({"merged": true})),
        )
        .await;
    control
        .call("DELETE", &format!("{repo}/issues/{number}"), None)
        .await;

    // The webhook queue.
    let (_, queue) = control.call("GET", "/control/webhooks", None).await;
    let ids: Vec<u64> = queue["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|delivery| delivery["id"].as_u64().unwrap())
        .collect();
    assert!(ids.len() > 10, "{queue:#}");
    control
        .call("POST", &format!("/control/webhooks/{}/hold", ids[0]), None)
        .await;
    control
        .call(
            "POST",
            &format!("/control/webhooks/{}/release", ids[0]),
            None,
        )
        .await;
    control
        .call("POST", &format!("/control/webhooks/{}/drop", ids[1]), None)
        .await;
    let (status, _) = control
        .call("POST", &format!("/control/webhooks/{}/hold", ids[1]), None)
        .await;
    assert_eq!(status, 409);
    control
        .call(
            "POST",
            "/control/webhooks/fail-next",
            Some(json!({"count": 1})),
        )
        .await;
    let (status, failed) = control
        .call(
            "POST",
            &format!("/control/webhooks/{}/deliver", ids[2]),
            None,
        )
        .await;
    assert_eq!((status, failed["state"].as_str()), (502, Some("failed")));
    let (status, _) = control
        .call("POST", "/control/webhooks/deliver", None)
        .await;
    assert_eq!(status, 200);
    let (status, replay) = control
        .call(
            "POST",
            &format!("/control/webhooks/{}/replay", ids[2]),
            Some(json!({"newGuid": true})),
        )
        .await;
    assert_eq!((status, replay["redelivery"].as_bool()), (201, Some(false)));

    // Faults, holds and agent tasks.
    let fault = json!({"method": "GET", "path": "repos/acme/widgets/issues", "phase": "before", "kind": "status",
                       "status": 503, "message": "unavailable", "headers": [["Retry-After", "1"]], "times": 2});
    control.call("POST", "/control/faults", Some(fault)).await;
    control
        .call(
            "POST",
            "/control/faults",
            Some(json!({"method": "GET", "path": "pulls", "phase": "after", "kind": "delay", "delayMs": 10, "hide": true})),
        )
        .await;
    let (_, faults) = control.call("GET", "/control/faults", None).await;
    assert_eq!(faults.as_array().map(Vec::len), Some(2));
    control.call("DELETE", "/control/faults", None).await;
    let (_, hold) = control
        .call(
            "POST",
            "/control/holds",
            Some(json!({"method": "POST", "path": "agents/repos/acme/widgets/tasks"})),
        )
        .await;
    control
        .call("DELETE", &format!("/control/holds/{}", hold["id"]), None)
        .await;
    control.call("POST", "/control/reveal", None).await;
    control
        .call(
            "PUT",
            "/control/task-name",
            Some(json!({"name": "Fixing the widget"})),
        )
        .await;
    assert!(simulator.fake().tasks().is_empty());
    let http = drasi_http_common::client::builder()
        .unwrap()
        .no_proxy()
        .build()
        .unwrap();
    let created: Value = http
        .post(format!(
            "{}agents/repos/acme/widgets/tasks",
            simulator.api_url()
        ))
        .bearer_auth("sim-token")
        .json(&json!({"prompt": "Fix the widget"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["name"], "Fixing the widget");
    control
        .call(
            "PATCH",
            &format!("/control/tasks/{}", created["id"].as_str().unwrap()),
            Some(json!({"state": "completed", "artifacts": [{"type": "pull", "provider": "github", "data": {"id": 1}}]})),
        )
        .await;
    control
        .call("PUT", "/control/task-name", Some(json!({"name": null})))
        .await;

    // Refusals.
    let (status, _) = control
        .refused(
            "POST",
            &format!("{repo}/issues"),
            json!({"body": "no title"}),
        )
        .await;
    assert_eq!(status, 422);
    let (status, _) = control
        .call(
            "PATCH",
            &format!("{repo}/issues/999"),
            Some(json!({"title": "x"})),
        )
        .await;
    assert_eq!(status, 404);

    let (_, state) = control.call("GET", "/control/state", None).await;
    assert!(state["github"]["repositories"]["acme/widgets"]["comments"].is_array());
    assert_eq!(control.unused(), Vec::<String>::new());
}
