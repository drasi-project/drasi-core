// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The REST answers of the fake GitHub behind the simulator, checked against
//! GitHub's: recordings of api.github.com (`contracts/observed`) and
//! documented shapes (`contracts/documented`). Each answer must have the
//! status GitHub gives, only fields GitHub has, with types GitHub gives
//! them, and every field the GitHub source, the bootstrap provider,
//! `drasi.identity-provider/github-app` and Agent Activator's GitHub reaction read. Nothing
//! here contacts GitHub; see `contracts/README.md`.

#![allow(clippy::unwrap_used)]

use drasi_github_common::testing::{self, FakeGitHub, User};
use drasi_github_common::{reader::queries, GitHubApp, GitHubClientOptions};
use reqwest::Method;
use serde_json::{json, Value};
use std::path::Path;

const REPOSITORY: &str = "acme/widgets";
const SHA: &str = "873788ae603e9f6ebb164441019d1954f772879c";

/// A fixture: `observed/{name}`, else `documented/{name}`.
fn fixture(name: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts");
    let path = ["observed", "documented"]
        .iter()
        .map(|kind| root.join(kind).join(name))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("no contract fixture {name}"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Where `actual` departs from `recorded`: a field the recording lacks, or a
/// value of another type. `null` fits any type either way, an item fits if
/// it fits one recorded item, and the paths in `opaque` are not looked into.
fn departures(actual: &Value, recorded: &Value, path: &str, opaque: &[&str]) -> Vec<String> {
    if opaque.contains(&path) {
        return Vec::new();
    }
    match (actual, recorded) {
        (Value::Null, _) | (_, Value::Null) => Vec::new(),
        (Value::Object(actual), Value::Object(recorded)) => actual
            .iter()
            .flat_map(|(key, value)| {
                let path = format!("{path}.{key}");
                match recorded.get(key) {
                    Some(expected) => departures(value, expected, &path, opaque),
                    None => vec![format!("{path} ({}) is not in the fixture", kind(value))],
                }
            })
            .collect(),
        (Value::Array(actual), Value::Array(recorded)) => actual
            .iter()
            .flat_map(|item| {
                let path = format!("{path}[]");
                let mut tries = recorded
                    .iter()
                    .map(|expected| departures(item, expected, &path, opaque));
                let first = tries.next().unwrap_or_default();
                if first.is_empty() || tries.any(|found| found.is_empty()) {
                    Vec::new()
                } else {
                    first
                }
            })
            .collect(),
        (actual, recorded) if kind(actual) == kind(recorded) => Vec::new(),
        (actual, recorded) => vec![format!(
            "{path} is {} where the fixture has {}",
            kind(actual),
            kind(recorded)
        )],
    }
}

/// Whether `value` has field `path`: `a.b` is field `b` of object `a`, and
/// `a[].b` field `b` of every item of array `a` (`[]` alone: of the value).
/// A `null` on the way has every field below it.
fn has(value: &Value, path: &str) -> bool {
    fn walk(value: &Value, segments: &[&str]) -> bool {
        let Some((first, rest)) = segments.split_first() else {
            return true;
        };
        if value.is_null() {
            return true;
        }
        let (key, each) = match first.strip_suffix("[]") {
            Some(key) => (key, true),
            None => (*first, false),
        };
        let Some(target) = (if key.is_empty() {
            Some(value)
        } else {
            value.get(key)
        }) else {
            return false;
        };
        match (each, target) {
            (false, target) => walk(target, rest),
            (true, Value::Array(items)) => items.iter().all(|item| walk(item, rest)),
            (true, target) => target.is_null(),
        }
    }
    walk(value, &path.split('.').collect::<Vec<_>>())
}

/// What a client reads of an answer: `fields` must be in the answer and in
/// the fixture; `fixture_only` in the fixture (the fake may leave them out,
/// and the client reads them as absent).
struct Reads<'a> {
    fields: &'a [&'a str],
    fixture_only: &'a [&'a str],
    opaque: &'a [&'a str],
}

impl Reads<'_> {
    const NONE: Reads<'static> = Reads {
        fields: &[],
        fixture_only: &[],
        opaque: &[],
    };
}

/// Checks an answer against fixture `name`.
fn conforms(name: &str, status: u16, answer: &Value, reads: &Reads<'_>) {
    let contract = fixture(name);
    let response = &contract["response"];
    assert_eq!(
        Some(u64::from(status)),
        response["status"].as_u64(),
        "{name}: status"
    );
    let recorded = &response["body"];
    let found = departures(answer, recorded, "$", reads.opaque);
    assert!(found.is_empty(), "{name}: {found:#?}\n{answer:#}");
    for field in reads.fields {
        assert!(has(recorded, field), "{name}: the fixture lacks {field}");
        assert!(
            has(answer, field),
            "{name}: the answer lacks {field}\n{answer:#}"
        );
    }
    for field in reads.fixture_only {
        assert!(has(recorded, field), "{name}: the fixture lacks {field}");
    }
}

/// A REST client of the fake.
struct Api {
    http: reqwest::Client,
    base: String,
}

impl Api {
    fn new(fake: &FakeGitHub) -> Self {
        Self {
            http: drasi_http_common::client::builder()
                .unwrap()
                .no_proxy()
                .build()
                .unwrap(),
            base: fake.api_url(),
        }
    }

    /// Sends a request; answers its status, `Link` header and body.
    async fn send(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> (u16, Option<String>, Value) {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(token)
            .header("X-GitHub-Api-Version", "2026-03-10");
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let link = response
            .headers()
            .get("link")
            .and_then(|link| link.to_str().ok())
            .map(str::to_owned);
        let text = response.text().await.unwrap();
        let body = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (status, link, body)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let (status, _, body) = self.send(Method::GET, path, testing::TOKEN, None).await;
        (status, body)
    }
}

/// The relations a `Link` header names, and whether it pages by cursor.
fn relations(link: &str) -> (Vec<String>, bool) {
    let relations = link
        .split(',')
        .filter_map(|part| part.split("rel=\"").nth(1))
        .filter_map(|part| part.split('"').next())
        .map(str::to_owned)
        .collect();
    (relations, link.contains("cursor="))
}

const ISSUE_READS: &[&str] = &[
    "id",
    "node_id",
    "number",
    "title",
    "state",
    "html_url",
    "created_at",
    "updated_at",
    "user.login",
    "user.id",
    "user.node_id",
    "user.type",
    "user.html_url",
    "labels[].id",
    "labels[].node_id",
    "labels[].name",
    "labels[].color",
    "labels[].description",
    "labels[].default",
    "assignees[].login",
    "assignees[].id",
];
const ISSUE_OPTIONAL: &[&str] = &["state_reason", "closed_at", "milestone", "type"];
const PULL_READS: &[&str] = &[
    "id",
    "node_id",
    "number",
    "title",
    "state",
    "draft",
    "merged_at",
    "closed_at",
    "html_url",
    "created_at",
    "updated_at",
    "user.login",
    "user.id",
    "user.node_id",
    "user.type",
    "user.html_url",
    "labels[].id",
    "labels[].name",
    "labels[].color",
    "assignees",
    "requested_reviewers",
    "requested_reviewers[].id",
    "requested_reviewers[].login",
    "base.ref",
    "base.sha",
    "head.ref",
    "head.sha",
];

/// The objects the GitHub source and its bootstrap provider read.
#[tokio::test]
async fn the_objects_the_source_reads_match_github() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPOSITORY);
    let api = Api::new(&fake);
    let author = User::new(7, "octocat");
    let reviewer = User::new(8, "hubot");

    let issue = fake.open_issue(REPOSITORY, "Widget breaks", &author);
    let number = issue["number"].as_u64().unwrap();
    fake.label_issue(REPOSITORY, number, "bug");
    fake.change_issue(REPOSITORY, number, |issue| {
        issue["assignees"] =
            json!([{"id": 7, "login": "octocat", "type": "User", "node_id": "U_7"}]);
    });
    let pull = fake.open_pull_request(REPOSITORY, "Refactor", &author, "refactor", SHA);
    let pull_number = pull["number"].as_u64().unwrap();
    fake.label_pull_request(REPOSITORY, pull_number, "review");
    fake.review(REPOSITORY, pull_number, &reviewer, "APPROVED");
    fake.check_run(REPOSITORY, SHA, "ci", "completed", Some("success"));
    fake.status(REPOSITORY, SHA, "lint", "success");
    let comment = fake.comment(REPOSITORY, number, &author, "Thanks");
    let run = fake.workflow_run(
        REPOSITORY,
        None,
        "ci.yml",
        SHA,
        "completed",
        Some("success"),
    );

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues/{number}"))
        .await;
    let reads = Reads {
        fields: ISSUE_READS,
        fixture_only: ISSUE_OPTIONAL,
        opaque: &[],
    };
    conforms("issue.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues?state=all"))
        .await;
    assert_eq!(answer.as_array().map(Vec::len), Some(2), "{answer:#}");
    // The whole read takes each item's number of comments from the list.
    let reads = Reads {
        fields: &["[].id", "[].number", "[].state", "[].comments"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("issues-list.json", status, &answer, &reads);
    // The pull request is listed as GitHub lists one: with `pull_request`.
    assert!(answer
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["number"] == pull_number
            && item["pull_request"]["html_url"].is_string()
            && item.get("head").is_none()));

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/pulls/{pull_number}"))
        .await;
    let mut fields = PULL_READS.to_vec();
    fields.push("merged");
    let reads = Reads {
        fields: &fields,
        fixture_only: &[],
        opaque: &[],
    };
    conforms("pull.json", status, &answer, &reads);

    let listed: Vec<String> = PULL_READS
        .iter()
        .map(|field| format!("[].{field}"))
        .collect();
    let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
    let reads = Reads {
        fields: &listed,
        fixture_only: &[],
        opaque: &[],
    };
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/pulls?state=open"))
        .await;
    conforms("pulls-list.json", status, &answer, &reads);
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/commits/{SHA}/pulls"))
        .await;
    conforms("commit-pulls.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/pulls/{pull_number}/reviews"))
        .await;
    let reads = Reads {
        fields: &[
            "[].id",
            "[].node_id",
            "[].user.login",
            "[].user.id",
            "[].state",
            "[].commit_id",
            "[].submitted_at",
            "[].author_association",
            "[].html_url",
        ],
        fixture_only: &["[].body"],
        opaque: &[],
    };
    conforms("pull-reviews.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/commits/{SHA}/check-runs"))
        .await;
    let reads = Reads {
        fields: &[
            "total_count",
            "check_runs[].id",
            "check_runs[].name",
            "check_runs[].status",
            "check_runs[].conclusion",
            "check_runs[].head_sha",
        ],
        fixture_only: &[
            "check_runs[].node_id",
            "check_runs[].html_url",
            "check_runs[].app.slug",
            "check_runs[].started_at",
            "check_runs[].completed_at",
        ],
        opaque: &[],
    };
    conforms("check-runs.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/commits/{SHA}/status"))
        .await;
    assert_eq!(answer["state"], "success", "{answer:#}");
    let reads = Reads {
        fields: &["state", "statuses[].context", "statuses[].state"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("combined-status.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!(
            "repos/{REPOSITORY}/issues/comments/{}",
            comment["id"]
        ))
        .await;
    // The recording is a list of an issue's comments: the source reads one
    // at a time, which is one of its items.
    let reads = Reads {
        fields: &[
            "[].id",
            "[].node_id",
            "[].html_url",
            "[].issue_url",
            "[].body",
            "[].user.login",
            "[].user.id",
            "[].author_association",
            "[].created_at",
            "[].updated_at",
        ],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("issue-comments.json", status, &json!([answer]), &reads);
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues/{number}/comments"))
        .await;
    assert_eq!(answer.as_array().map(Vec::len), Some(1), "{answer:#}");
    conforms("issue-comments.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/actions/runs/{}", run["id"]))
        .await;
    let reads = Reads {
        fields: &[
            "id",
            "node_id",
            "name",
            "workflow_id",
            "display_title",
            "status",
            "conclusion",
            "head_branch",
            "head_sha",
            "event",
            "run_number",
            "run_attempt",
            "actor.login",
            "actor.id",
            "pull_requests",
            "html_url",
            "created_at",
            "updated_at",
        ],
        fixture_only: &["pull_requests[].number"],
        opaque: &[],
    };
    conforms("workflow-run.json", status, &answer, &reads);

    let (status, answer) = api.get("orgs/acme/repos?type=all").await;
    let listed = each(REPOSITORY_READS);
    let reads = Reads {
        fields: &listed.iter().map(String::as_str).collect::<Vec<_>>(),
        fixture_only: &[],
        opaque: &[],
    };
    conforms("owner-repositories.json", status, &answer, &reads);
    let (status, answer) = api.get(&format!("repos/{REPOSITORY}")).await;
    let reads = Reads {
        fields: REPOSITORY_READS,
        fixture_only: &[],
        opaque: &[],
    };
    conforms("repository.json", status, &answer, &reads);
}

/// What the source reads of a repository: its node and its owner's.
const REPOSITORY_READS: &[&str] = &[
    "id",
    "node_id",
    "name",
    "full_name",
    "html_url",
    "created_at",
    "updated_at",
    "description",
    "private",
    "visibility",
    "archived",
    "fork",
    "default_branch",
    "topics",
    "owner.id",
    "owner.node_id",
    "owner.login",
    "owner.type",
    "owner.html_url",
];
const MILESTONE_READS: &[&str] = &[
    "id",
    "node_id",
    "number",
    "title",
    "description",
    "state",
    "due_on",
    "closed_at",
    "open_issues",
    "closed_issues",
    "html_url",
    "created_at",
    "updated_at",
];
const REVIEW_COMMENT_READS: &[&str] = &[
    "id",
    "node_id",
    "pull_request_review_id",
    "pull_request_url",
    "user.id",
    "user.login",
    "author_association",
    "body",
    "path",
    "line",
    "start_line",
    "side",
    "commit_id",
    "html_url",
    "created_at",
    "updated_at",
];
const RELEASE_READS: &[&str] = &[
    "id",
    "node_id",
    "tag_name",
    "name",
    "draft",
    "prerelease",
    "target_commitish",
    "author.id",
    "author.login",
    "published_at",
    "html_url",
    "created_at",
    "updated_at",
];

/// `fields` as fields of each item of a list.
fn each(fields: &[&str]) -> Vec<String> {
    fields.iter().map(|field| format!("[].{field}")).collect()
}

/// Checks a list answer, and each item read alone, against list fixture
/// `name`.
fn conforms_listed(name: &str, status: u16, answer: &Value, fields: &[&str], optional: &[&str]) {
    let fields = each(fields);
    let optional = each(optional);
    let reads = Reads {
        fields: &fields.iter().map(String::as_str).collect::<Vec<_>>(),
        fixture_only: &optional.iter().map(String::as_str).collect::<Vec<_>>(),
        opaque: &[],
    };
    conforms(name, status, answer, &reads);
}

/// The graph's other objects and links, as the source reads them over REST
/// and GraphQL: milestones, review comments, releases, parents and the
/// issues pull requests close.
#[tokio::test]
async fn the_graphs_objects_and_links_match_github() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPOSITORY);
    let api = Api::new(&fake);
    let author = User::new(7, "octocat");
    let reviewer = User::new(8, "hubot");

    let milestone = fake.add_milestone(REPOSITORY, "v1", Some("2026-12-20T00:00:00Z"));
    let milestone = milestone["number"].as_u64().unwrap();
    let epic = fake.open_issue(REPOSITORY, "Epic", &author);
    let issue = fake.open_issue(REPOSITORY, "Widget breaks", &author);
    let number = issue["number"].as_u64().unwrap();
    fake.set_milestone(REPOSITORY, number, Some(milestone));
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/milestones?state=open"))
        .await;
    assert_eq!(answer[0]["open_issues"], 1, "{answer:#}");
    conforms_listed("milestones.json", status, &answer, MILESTONE_READS, &[]);
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/milestones/{milestone}"))
        .await;
    conforms_listed(
        "milestones.json",
        status,
        &json!([answer]),
        MILESTONE_READS,
        &[],
    );
    // An issue embeds its milestone whole.
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues/{number}"))
        .await;
    conforms_listed(
        "milestones.json",
        status,
        &json!([answer["milestone"]]),
        MILESTONE_READS,
        &[],
    );

    let pull = fake.open_pull_request(REPOSITORY, "Refactor", &author, "refactor", SHA);
    let pull_number = pull["number"].as_u64().unwrap();
    let comment = fake.review_comment(
        REPOSITORY,
        pull_number,
        &reviewer,
        "Rename this",
        "src/lib.rs",
        3,
    );
    let id = comment["id"].as_u64().unwrap();
    fake.reply_to_review_comment(REPOSITORY, id, &author, "Done");
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/pulls/{pull_number}/comments"))
        .await;
    assert_eq!(answer.as_array().map(Vec::len), Some(2), "{answer:#}");
    conforms_listed(
        "pull-review-comments.json",
        status,
        &answer,
        REVIEW_COMMENT_READS,
        &[],
    );
    // A reply names the comment it replies to; GitHub leaves the field out
    // of a first comment.
    let replies = |list: &Value| {
        list.as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["in_reply_to_id"].as_u64())
            .count()
    };
    assert_eq!(
        replies(&fixture("pull-review-comments.json")["response"]["body"]),
        1
    );
    assert_eq!(replies(&answer), 1, "{answer:#}");
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/pulls/comments/{id}"))
        .await;
    conforms_listed(
        "pull-review-comments.json",
        status,
        &json!([answer]),
        REVIEW_COMMENT_READS,
        &[],
    );

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/releases/latest"))
        .await;
    conforms("release-latest-none.json", status, &answer, &Reads::NONE);
    let release = fake.release(REPOSITORY, "v1.0.0", "One", SHA, false);
    let reads = Reads {
        fields: RELEASE_READS,
        fixture_only: &[],
        opaque: &[],
    };
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/releases/{}", release["id"]))
        .await;
    conforms("release.json", status, &answer, &reads);
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/releases/latest"))
        .await;
    conforms("release.json", status, &answer, &reads);

    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues/{number}/parent"))
        .await;
    conforms("issue-parent-none.json", status, &answer, &Reads::NONE);
    let epic_number = epic["number"].as_u64().unwrap();
    fake.add_sub_issue(REPOSITORY, epic_number, REPOSITORY, number);
    let (status, answer) = api
        .get(&format!("repos/{REPOSITORY}/issues/{number}/parent"))
        .await;
    assert_eq!(answer["id"], epic["id"], "{answer:#}");
    let reads = Reads {
        fields: &["id"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("issue.json", status, &answer, &reads);

    fake.link_issue(REPOSITORY, pull_number, REPOSITORY, number);
    let graphql = |(operation, query): (&'static str, &'static str), variables: Value| {
        let api = &api;
        async move {
            let mut variables = variables;
            variables["owner"] = "acme".into();
            variables["name"] = "widgets".into();
            let body = json!({"operationName": operation, "query": query, "variables": variables});
            let (status, _, answer) = api
                .send(Method::POST, "graphql", testing::TOKEN, Some(body))
                .await;
            (status, answer)
        }
    };
    let reads = |fields: &'static [&'static str]| Reads {
        fields,
        fixture_only: &[],
        opaque: &[],
    };
    let (status, answer) = graphql(queries::CLOSING_ISSUES, json!({"number": pull_number})).await;
    assert_eq!(
        answer["data"]["repository"]["pullRequest"]["closingIssuesReferences"]["nodes"][0]
            ["fullDatabaseId"],
        issue["id"].to_string(),
        "{answer:#}"
    );
    conforms(
        "graphql-closing-issues.json",
        status,
        &answer,
        &reads(&[
            "data.repository.pullRequest.fullDatabaseId",
            "data.repository.pullRequest.closingIssuesReferences.nodes[].fullDatabaseId",
        ]),
    );
    let (status, answer) = graphql(queries::CLOSING_ISSUES, json!({"number": 999})).await;
    conforms(
        "graphql-closing-issues-missing.json",
        status,
        &answer,
        &reads(&[
            "data.repository.pullRequest",
            "errors[].type",
            "errors[].message",
        ]),
    );
    let (status, answer) = graphql(queries::OPEN_PULL_REQUEST_LINKS, json!({"cursor": null})).await;
    conforms(
        "graphql-open-pull-request-links.json",
        status,
        &answer,
        &reads(&[
            "data.repository.pullRequests.pageInfo.hasNextPage",
            "data.repository.pullRequests.pageInfo.endCursor",
            "data.repository.pullRequests.nodes[].number",
            "data.repository.pullRequests.nodes[].fullDatabaseId",
            "data.repository.pullRequests.nodes[].reviewThreads.totalCount",
            "data.repository.pullRequests.nodes[].closingIssuesReferences.nodes[].fullDatabaseId",
        ]),
    );
    let (status, answer) = graphql(queries::OPEN_ISSUE_PARENTS, json!({"cursor": null})).await;
    conforms(
        "graphql-open-issue-parents.json",
        status,
        &answer,
        &reads(&[
            "data.repository.issues.pageInfo.hasNextPage",
            "data.repository.issues.pageInfo.endCursor",
            "data.repository.issues.nodes[].number",
            "data.repository.issues.nodes[].fullDatabaseId",
            "data.repository.issues.nodes[].parent.fullDatabaseId",
        ]),
    );
    let (status, answer) = graphql(queries::RELEASE_COMMIT, json!({"tag": "v1.0.0"})).await;
    assert_eq!(
        answer["data"]["repository"]["release"]["tagCommit"]["oid"],
        SHA
    );
    conforms(
        "graphql-release-commit.json",
        status,
        &answer,
        &reads(&["data.repository.release.tagCommit.oid"]),
    );
}

/// The delivery logs the source recovers from: paged by cursor, as GitHub
/// pages them, and each delivery with the request GitHub sent.
#[tokio::test]
async fn delivery_logs_match_github() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPOSITORY);
    let api = Api::new(&fake);
    let log = "repo:acme/widgets:1";
    let payload = json!({"action": "created", "comment": {"id": 1}, "issue": {"number": 1}});
    let mut ids = Vec::new();
    for status in [200, 502, 200] {
        let guid = uuid::Uuid::new_v4().to_string();
        ids.push(fake.log_delivery(log, &guid, "issue_comment", &payload, status));
    }
    let list = format!("repos/{REPOSITORY}/hooks/1/deliveries");
    let reads = Reads {
        fields: &[
            "[].id",
            "[].guid",
            "[].status_code",
            "[].event",
            "[].action",
            "[].redelivery",
        ],
        fixture_only: &[],
        opaque: &[],
    };

    let (status, link, answer) = api
        .send(
            Method::GET,
            &format!("{list}?per_page=2"),
            testing::TOKEN,
            None,
        )
        .await;
    conforms("hook-deliveries.json", status, &answer, &reads);
    let recorded = fixture("hook-deliveries.json");
    let recorded = recorded["response"]["headers"]["link"].as_str().unwrap();
    let link = link.expect("a second page");
    assert_eq!(relations(&link), relations(recorded), "{link}");
    let newest: Vec<u64> = answer
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["id"].as_u64())
        .collect();
    assert_eq!(newest, vec![ids[2], ids[1]]);

    // A delivery logged meanwhile moves nothing: the cursor names the last
    // entry seen.
    fake.log_delivery(log, "late", "issue_comment", &payload, 200);
    let next = link
        .trim_start_matches('<')
        .split('>')
        .next()
        .unwrap()
        .trim_start_matches(&fake.api_url())
        .to_owned();
    let (status, _, answer) = api.send(Method::GET, &next, testing::TOKEN, None).await;
    assert_eq!(status, 200);
    assert_eq!(answer[0]["id"].as_u64(), Some(ids[0]), "{answer:#}");
    assert_eq!(answer.as_array().map(Vec::len), Some(1));

    let (status, _, answer) = api
        .send(
            Method::GET,
            &format!("{list}?per_page=2&page=1"),
            testing::TOKEN,
            None,
        )
        .await;
    conforms(
        "hook-deliveries-page-param.json",
        status,
        &answer,
        &Reads::NONE,
    );

    let (status, answer) = api.get(&format!("{list}/{}", ids[1])).await;
    let reads = Reads {
        fields: &["id", "guid", "event", "status_code", "request.payload"],
        fixture_only: &[],
        opaque: &[
            "$.request.headers",
            "$.request.payload",
            "$.response.headers",
            "$.response.payload",
        ],
    };
    conforms("hook-delivery.json", status, &answer, &reads);
    assert_eq!(answer["request"]["payload"], payload);
}

/// What `drasi.identity-provider/github-app` asks of the App: its installations and their
/// tokens, whole or restricted to repositories.
#[tokio::test]
async fn the_apps_installations_and_tokens_match_github() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPOSITORY);
    fake.add_repository("acme/gadgets");
    fake.with_app(&testing::app_key());
    let installation = fake.install("acme", None);
    let api = Api::new(&fake);
    let app = GitHubApp::new(
        &testing::APP_ID.to_string(),
        &testing::app_key(),
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
    )
    .unwrap();
    let jwt = app.jwt().unwrap();
    let reads = Reads {
        fields: &["id"],
        fixture_only: &["account.login", "repository_selection"],
        opaque: &[],
    };
    for path in [
        format!("repos/{REPOSITORY}/installation"),
        "orgs/acme/installation".to_owned(),
    ] {
        let (status, _, answer) = api.send(Method::GET, &path, jwt.secret(), None).await;
        conforms("installation.json", status, &answer, &reads);
        assert_eq!(answer["id"].as_u64(), Some(installation));
    }
    // `GET /app/installations/{id}` answers the same `installation` schema;
    // the provider reads its account.
    let (status, _, answer) = api
        .send(
            Method::GET,
            &format!("app/installations/{installation}"),
            jwt.secret(),
            None,
        )
        .await;
    let reads = Reads {
        fields: &["id", "account.login"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("installation.json", status, &answer, &reads);
    assert_eq!(answer["account"]["login"], "acme");

    let (status, _, answer) = api
        .send(
            Method::POST,
            &format!("app/installations/{installation}/access_tokens"),
            jwt.secret(),
            Some(json!({})),
        )
        .await;
    let reads = Reads {
        fields: &["token", "expires_at"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("access-token.json", status, &answer, &reads);
    let token = answer["token"].as_str().unwrap();
    let (status, _, _) = api
        .send(
            Method::GET,
            &format!("repos/{REPOSITORY}/issues"),
            token,
            None,
        )
        .await;
    assert_eq!(status, 200, "the installation token reads the repository");

    let (status, _, answer) = api
        .send(
            Method::POST,
            &format!("app/installations/{installation}/access_tokens"),
            jwt.secret(),
            Some(json!({"repositories": ["widgets"]})),
        )
        .await;
    let reads = Reads {
        fields: &["token", "expires_at", "repositories[].full_name"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("access-token.json", status, &answer, &reads);
    let token = answer["token"].as_str().unwrap();
    for (repository, expected) in [(REPOSITORY, 200), ("acme/gadgets", 404)] {
        let (status, _, _) = api
            .send(Method::GET, &format!("repos/{repository}"), token, None)
            .await;
        assert_eq!(
            status, expected,
            "the restricted token reading {repository}"
        );
    }
}

/// What Agent Activator's GitHub reaction writes and reads: agent tasks, a
/// repository's default branch, and workflow dispatches.
#[tokio::test]
async fn the_reactions_requests_match_github() {
    let fake = FakeGitHub::start().await;
    fake.add_repository(REPOSITORY);
    fake.add_workflow(REPOSITORY, "review.yml", &["pr_url"]);
    let api = Api::new(&fake);

    let (status, _, task) = api
        .send(
            Method::POST,
            &format!("agents/repos/{REPOSITORY}/tasks"),
            testing::TOKEN,
            Some(json!({"prompt": "Fix the flaky test.\nDetails follow.", "create_pull_request": true})),
        )
        .await;
    let reads = Reads {
        fields: &["id", "name", "state", "html_url", "url"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("agent-task-post.json", status, &task, &reads);
    let id = task["id"].as_str().unwrap();
    fake.set_task_state(
        id,
        "in_progress",
        Some(json!([{"type": "branch", "provider": "github", "data": {"base_ref": "main", "head_ref": "copilot/fix"}}])),
    );
    let (status, answer) = api
        .get(&format!("agents/repos/{REPOSITORY}/tasks/{id}"))
        .await;
    let reads = Reads {
        fields: &["id", "state", "html_url", "artifacts[].type"],
        fixture_only: &[],
        opaque: &["$.artifacts[].data"],
    };
    conforms("agent-task-get.json", status, &answer, &reads);

    let (status, answer) = api.get(&format!("repos/{REPOSITORY}")).await;
    let reads = Reads {
        fields: &["id", "full_name", "default_branch"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms("repository.json", status, &answer, &reads);

    let dispatch = format!("repos/{REPOSITORY}/actions/workflows/review.yml/dispatches");
    let (status, _, answer) = api
        .send(
            Method::POST,
            &dispatch,
            testing::TOKEN,
            Some(json!({"ref": "main", "inputs": {"pr_url": "https://github.test/acme/widgets/pull/1"}})),
        )
        .await;
    conforms("workflow-dispatch.json", status, &answer, &Reads::NONE);
    let (status, _, answer) = api
        .send(
            Method::POST,
            &dispatch,
            testing::TOKEN,
            Some(json!({"ref": "main", "inputs": {"pr_url": "u"}, "return_run_details": true})),
        )
        .await;
    let reads = Reads {
        fields: &["workflow_run_id", "run_url", "html_url"],
        fixture_only: &[],
        opaque: &[],
    };
    conforms(
        "workflow-dispatch-run-details.json",
        status,
        &answer,
        &reads,
    );
}

/// The checks themselves: a departure, a missing read and a cursor are
/// found.
/// The recorder records the GraphQL documents the reader runs.
#[test]
fn the_recorder_runs_the_readers_queries() {
    let recorder = include_str!("../contracts/record.mjs");
    for (operation, document) in [
        queries::CLOSING_ISSUES,
        queries::OPEN_PULL_REQUEST_LINKS,
        queries::OPEN_ISSUE_PARENTS,
        queries::RELEASE_COMMIT,
    ] {
        assert!(
            recorder.contains(&format!("\"{document}\"")),
            "contracts/record.mjs lacks {operation}'s document"
        );
    }
}

#[test]
fn the_checks_find_what_they_look_for() {
    let recorded = json!({"a": 1, "b": {"c": "x"}, "d": [{"e": true}], "n": null});
    assert!(departures(
        &json!({"a": 2, "b": {"c": "y"}, "d": [{"e": false}]}),
        &recorded,
        "$",
        &[]
    )
    .is_empty());
    assert!(departures(
        &json!({"n": {"anything": 1}, "a": null}),
        &recorded,
        "$",
        &[]
    )
    .is_empty());
    assert_eq!(
        departures(&json!({"a": "1", "z": 0}), &recorded, "$", &[]),
        vec![
            "$.a is a string where the fixture has a number".to_owned(),
            "$.z (a number) is not in the fixture".to_owned()
        ]
    );
    assert_eq!(
        departures(&json!({"d": [{"f": 1}]}), &recorded, "$", &[]),
        vec!["$.d[].f (a number) is not in the fixture".to_owned()]
    );
    assert!(has(&recorded, "b.c") && has(&recorded, "d[].e") && has(&recorded, "n.x"));
    assert!(!has(&recorded, "b.d") && !has(&recorded, "d[].f"));
    assert!(has(&json!([{"id": 1}]), "[].id"));
    assert_eq!(
        relations(r#"<https://x/y?per_page=2&cursor=v1_9>; rel="next""#),
        (vec!["next".to_owned()], true)
    );
}
