// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The control API (`/control/...`, bearer `controlToken`): scenario changes
//! that queue webhook deliveries, the webhook queue, faults, holds and state.

use crate::{
    webhooks::{self, Refusal, State},
    Shared,
};
use axum::{
    body::Bytes,
    extract::State as Extract,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::any,
    Json, Router,
};
use drasi_github_common::model::review_comment_parent;
use drasi_github_common::testing::{FakeGitHub, Fault, User};
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};

/// The control routes.
pub(crate) fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/control", any(handle))
        .route("/control/{*rest}", any(handle))
        .with_state(shared)
}

/// A refusal of a control request.
struct Problem(StatusCode, String);

type Answer = Result<(StatusCode, Value), Problem>;

fn invalid(message: impl Into<String>) -> Problem {
    Problem(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn missing(what: &str) -> Problem {
    Problem(StatusCode::NOT_FOUND, format!("no such {what}"))
}

fn conflict(message: impl Into<String>) -> Problem {
    Problem(StatusCode::CONFLICT, message.into())
}

impl From<Refusal> for Problem {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Missing => missing("delivery"),
            Refusal::NotPending(state) => conflict(format!(
                "the delivery is {}; release a held one, replay a sent or dropped one",
                serde_json::to_value(state)
                    .ok()
                    .and_then(|state| state.as_str().map(str::to_owned))
                    .unwrap_or_default()
            )),
            Refusal::Stopped => Problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "the simulator is stopping".into(),
            ),
        }
    }
}

fn reply(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

async fn handle(
    Extract(shared): Extract<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("token "))
        });
    if token != Some(shared.config.control_token.as_str()) {
        return reply(
            StatusCode::UNAUTHORIZED,
            json!({"message": "Bad credentials: the control API takes the control token"}),
        );
    }
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(error) => {
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({"message": format!("the body is not JSON: {error}")}),
                )
            }
        }
    };
    let path = uri.path().trim_start_matches("/control").trim_matches('/');
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let answer = async {
        let fake = shared.fake()?;
        sync_events(&shared, &fake).await;
        control(&shared, &fake, &method, &parts, &body).await
    }
    .await;
    match answer {
        Ok((status, value)) => reply(status, value),
        Err(Problem(status, message)) => reply(status, json!({"message": message})),
    }
}

/// Queues what GitHub would deliver for changes made through the REST API.
async fn sync_events(shared: &Shared, fake: &FakeGitHub) {
    let events = fake.take_events();
    if events.is_empty() {
        return;
    }
    let mut queue = shared.queue.lock().await;
    for (event, payload) in events {
        if let Some(repository) = payload["repository"]["full_name"].as_str() {
            queue.push(&shared.config.webhooks, repository, &event, &payload);
        }
    }
}

fn text<'a>(body: &'a Value, field: &str) -> Result<&'a str, Problem> {
    body[field]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid(format!("{field} must be a nonempty string")))
}

fn number(part: &str, what: &str) -> Result<u64, Problem> {
    part.parse().map_err(|_| missing(what))
}

/// A new 40-character commit SHA.
fn sha() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// The most failures `fail-next` arms in one request, as a fault's `times`.
const MAX_FAIL_NEXT: u64 = 1000;

/// Commit SHA `field` of `body`: 40 hexadecimal digits, or a new SHA when
/// the field is absent.
fn commit_sha(body: &Value, field: &str) -> Result<String, Problem> {
    match &body[field] {
        Value::Null => Ok(sha()),
        value => value
            .as_str()
            .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(str::to_owned)
            .ok_or_else(|| {
                invalid(format!(
                    "{field} must be a commit SHA: 40 hexadecimal digits"
                ))
            }),
    }
}

/// The user a scenario change is made by: `sender` (a login), or the first
/// configured user.
fn sender(shared: &Shared, body: &Value) -> Result<User, Problem> {
    match body["sender"].as_str() {
        Some(login) => shared
            .config
            .user(login)
            .cloned()
            .ok_or_else(|| invalid(format!("no user {login}"))),
        None => shared
            .config
            .users
            .first()
            .cloned()
            .ok_or_else(|| invalid("no users are configured")),
    }
}

/// Queues `event` about `repository`, with `action` and `fields`, as
/// `sender` caused it.
async fn emit(
    shared: &Shared,
    fake: &FakeGitHub,
    repository: &str,
    event: &str,
    action: Option<&str>,
    sender: &User,
    fields: Value,
) -> Vec<u64> {
    let payload = fake.payload(repository, action, sender, fields);
    shared
        .queue
        .lock()
        .await
        .push(&shared.config.webhooks, repository, event, &payload)
}

/// An issue, or a pull request as the issues API shows it.
fn as_issue(fake: &FakeGitHub, repository: &str, number: u64) -> Option<(Value, bool)> {
    if let Some(issue) = fake.issue(repository, number) {
        return Some((issue, false));
    }
    let mut pull = fake.pull_request(repository, number)?;
    pull["pull_request"] = json!({
        "url": format!("https://api.github.test/repos/{repository}/pulls/{number}"),
        "html_url": pull["html_url"],
    });
    Some((pull, true))
}

fn labels(body: &Value) -> Result<Vec<String>, Problem> {
    let listed = match (&body["labels"], &body["label"]) {
        (Value::Array(labels), _) => labels.clone(),
        (_, Value::String(label)) => vec![Value::from(label.clone())],
        _ => return Err(invalid("labels must be an array of names, or label a name")),
    };
    listed
        .iter()
        .map(|label| {
            label
                .as_str()
                .or_else(|| label["name"].as_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid("a label is a nonempty name"))
        })
        .collect()
}

fn created(object: Value, deliveries: Vec<u64>) -> Answer {
    Ok((
        StatusCode::CREATED,
        json!({"object": object, "deliveries": deliveries}),
    ))
}

fn changed(object: Value, deliveries: Vec<u64>) -> Answer {
    Ok((
        StatusCode::OK,
        json!({"object": object, "deliveries": deliveries}),
    ))
}

fn known(fake: &FakeGitHub, repository: &str) -> Result<(), Problem> {
    fake.repository(repository)
        .map(|_| ())
        .ok_or_else(|| missing("repository"))
}

async fn control(
    shared: &Shared,
    fake: &FakeGitHub,
    method: &Method,
    parts: &[&str],
    body: &Value,
) -> Answer {
    match (method.as_str(), parts) {
        ("GET", ["state"]) => state(shared, fake).await,
        ("POST", ["repositories"]) => {
            let name = text(body, "fullName")?;
            drasi_github_common::RepositoryName::parse(name)
                .map_err(|_| invalid("fullName is owner/name"))?;
            if fake.repository(name).is_none() {
                fake.add_repository(name);
            }
            if let Some(branch) = body["defaultBranch"].as_str() {
                fake.set_default_branch(name, branch);
            }
            Ok((
                StatusCode::CREATED,
                fake.repository(name).unwrap_or(Value::Null),
            ))
        }
        ("POST", ["reveal"]) => {
            fake.reveal();
            Ok((StatusCode::OK, json!({"revealed": true})))
        }
        ("PUT", ["task-name"]) => {
            fake.summarize_task_names(body["name"].as_str());
            Ok((StatusCode::OK, json!({"name": body["name"]})))
        }
        ("PATCH", ["tasks", id]) => {
            let state = text(body, "state")?;
            let artifacts = body.get("artifacts").cloned();
            if artifacts
                .as_ref()
                .is_some_and(|artifacts| !artifacts.is_array())
            {
                return Err(invalid("artifacts must be an array"));
            }
            fake.set_task_state(id, state, artifacts)
                .map(|task| (StatusCode::OK, task))
                .ok_or_else(|| missing("task"))
        }
        ("GET" | "POST" | "DELETE", ["faults"]) => faults(fake, method, body),
        ("POST", ["holds"]) => {
            let hold_method = text(body, "method")?.to_ascii_uppercase();
            Method::from_bytes(hold_method.as_bytes()).map_err(|_| invalid("unknown method"))?;
            let path = text(body, "path")?.trim_start_matches('/').to_owned();
            let release = fake.hold(&hold_method, &path);
            let id = shared.next_hold.fetch_add(1, Ordering::Relaxed) + 1;
            shared
                .holds
                .lock()
                .await
                .insert(id, (hold_method.clone(), path.clone(), release));
            Ok((
                StatusCode::CREATED,
                json!({"id": id, "method": hold_method, "path": path}),
            ))
        }
        ("DELETE", ["holds", id]) => {
            let id = number(id, "hold")?;
            let hold = shared.holds.lock().await.remove(&id);
            let (_, _, release) = hold.ok_or_else(|| missing("hold"))?;
            release.notify_one();
            Ok((StatusCode::OK, json!({"released": id})))
        }
        ("GET", ["webhooks"]) => {
            let queue = shared.queue.lock().await;
            Ok((
                StatusCode::OK,
                json!({
                    "failNext": queue.fail_next,
                    "deliveries": queue.deliveries.iter().map(webhooks::view).collect::<Vec<_>>(),
                }),
            ))
        }
        ("POST", ["webhooks", "deliver"]) => {
            let pending: Vec<u64> = shared
                .queue
                .lock()
                .await
                .deliveries
                .iter()
                .filter(|delivery| delivery.state == State::Pending)
                .map(|delivery| delivery.id)
                .collect();
            let mut all = true;
            let mut sent = Vec::new();
            for id in pending {
                let (accepted, delivery) = webhooks::send(shared, id).await?;
                all &= accepted;
                sent.push(webhooks::view(&delivery));
            }
            Ok((
                if all {
                    StatusCode::OK
                } else {
                    StatusCode::BAD_GATEWAY
                },
                json!({"deliveries": sent}),
            ))
        }
        ("POST", ["webhooks", "fail-next"]) => {
            let count = match &body["count"] {
                Value::Null => 1,
                value => value
                    .as_u64()
                    .filter(|count| *count <= MAX_FAIL_NEXT)
                    .ok_or_else(|| invalid("count must be an integer from 0 to 1000"))?,
            };
            let mut queue = shared.queue.lock().await;
            // The count fits: it is at most MAX_FAIL_NEXT.
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            queue.fail_next = queue.fail_next.saturating_add(count);
            Ok((StatusCode::OK, json!({"failNext": queue.fail_next})))
        }
        ("POST", ["webhooks", id, action]) => {
            delivery_action(shared, number(id, "delivery")?, action, body).await
        }
        ("PUT", ["repos", owner, name, "default-branch"]) => {
            let repository = format!("{owner}/{name}");
            known(fake, &repository)?;
            fake.set_default_branch(&repository, text(body, "branch")?);
            Ok((
                StatusCode::OK,
                fake.repository(&repository).unwrap_or(Value::Null),
            ))
        }
        ("PUT", ["owners", owner]) => {
            let owner_type = text(body, "type")?;
            if !matches!(owner_type, "Organization" | "User") {
                return Err(invalid("type is Organization or User"));
            }
            let prefix = format!("{}/", owner.to_ascii_lowercase());
            if !fake
                .repositories()
                .iter()
                .any(|name| name.to_ascii_lowercase().starts_with(&prefix))
            {
                return Err(missing("owner"));
            }
            fake.set_owner_type(owner, owner_type);
            Ok((StatusCode::OK, json!({"owner": owner, "type": owner_type})))
        }
        ("POST", ["repos", owner, name, "workflows"]) => {
            let repository = format!("{owner}/{name}");
            known(fake, &repository)?;
            let file = text(body, "file")?;
            let inputs: Vec<&str> = body["inputs"]
                .as_array()
                .map(|inputs| inputs.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            fake.add_workflow(&repository, file, &inputs);
            Ok((StatusCode::CREATED, json!({"file": file, "inputs": inputs})))
        }
        ("POST", ["repos", owner, name, rest @ ..])
        | ("PATCH", ["repos", owner, name, rest @ ..])
        | ("PUT", ["repos", owner, name, rest @ ..])
        | ("DELETE", ["repos", owner, name, rest @ ..]) => {
            let repository = format!("{owner}/{name}");
            known(fake, &repository)?;
            scenario(shared, fake, method, &repository, rest, body).await
        }
        _ => Err(Problem(
            StatusCode::NOT_FOUND,
            format!("no control route {method} /control/{}", parts.join("/")),
        )),
    }
}

async fn state(shared: &Shared, fake: &FakeGitHub) -> Answer {
    let queue = shared.queue.lock().await;
    let holds: Vec<Value> = shared
        .holds
        .lock()
        .await
        .iter()
        .map(|(id, (method, path, _))| json!({"id": id, "method": method, "path": path}))
        .collect();
    let config = &shared.config;
    Ok((
        StatusCode::OK,
        json!({
            "github": fake.snapshot(),
            "webhooks": {
                "destinations": config.webhooks.iter().map(|webhook| json!({
                    "url": webhook.url, "hook": webhook.hook, "deliveryLog": webhook.hook.log(),
                })).collect::<Vec<_>>(),
                "failNext": queue.fail_next,
                "deliveries": queue.deliveries.iter().map(webhooks::view).collect::<Vec<_>>(),
            },
            "holds": holds,
            "users": config.users,
            "tokens": config.tokens.values().collect::<Vec<_>>(),
        }),
    ))
}

fn faults(fake: &FakeGitHub, method: &Method, body: &Value) -> Answer {
    match method.as_str() {
        "GET" => Ok((StatusCode::OK, json!(fake.faults()))),
        "DELETE" => {
            fake.clear_faults();
            Ok((StatusCode::OK, json!([])))
        }
        _ => {
            let mut fault: Fault = serde_json::from_value(body.clone())
                .map_err(|error| invalid(format!("not a fault: {error}")))?;
            fault.method = fault.method.to_ascii_uppercase();
            fault.path = fault.path.trim_start_matches('/').into();
            let delay = match &fault.kind {
                drasi_github_common::testing::FaultKind::Delay { delay_ms } => *delay_ms,
                _ => 0,
            };
            let status = match &fault.kind {
                drasi_github_common::testing::FaultKind::Status { status, .. } => Some(*status),
                _ => None,
            };
            if Method::from_bytes(fault.method.as_bytes()).is_err()
                || fault.path.is_empty()
                || fault.path.starts_with("control")
                || !(1..=1000).contains(&fault.times)
                || delay > 60_000
                || status.is_some_and(|status| !(400..=599).contains(&status))
            {
                return Err(invalid(
                    "a fault has a method, an API path, times 1..1000, delayMs up to 60000 and a status 400..599",
                ));
            }
            fake.fault(fault.clone());
            Ok((StatusCode::CREATED, json!(fault)))
        }
    }
}

async fn delivery_action(shared: &Shared, id: u64, action: &str, body: &Value) -> Answer {
    if action == "deliver" {
        let (accepted, delivery) = webhooks::send(shared, id).await?;
        return Ok((
            if accepted {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            },
            webhooks::view(&delivery),
        ));
    }
    let mut queue = shared.queue.lock().await;
    let delivery = queue.get_mut(id).ok_or_else(|| missing("delivery"))?;
    let next = match (action, delivery.state) {
        ("hold", State::Pending) => State::Held,
        ("release", State::Held) => State::Pending,
        ("drop", State::Pending | State::Held) => State::Dropped,
        ("replay", State::Sending) => return Err(conflict("the delivery is being sent")),
        ("replay", _) => {
            let new_guid = body["newGuid"].as_bool().unwrap_or(false);
            let copy = queue
                .replay(id, new_guid)
                .ok_or_else(|| missing("delivery"))?;
            return Ok((StatusCode::CREATED, webhooks::view(&copy)));
        }
        ("hold" | "release" | "drop", state) => {
            return Err(Refusal::NotPending(state).into());
        }
        _ => return Err(missing("delivery action")),
    };
    delivery.state = next;
    Ok((StatusCode::OK, webhooks::view(delivery)))
}

/// A change to a repository's objects, and the deliveries it queues.
async fn scenario(
    shared: &Shared,
    fake: &FakeGitHub,
    method: &Method,
    repository: &str,
    rest: &[&str],
    body: &Value,
) -> Answer {
    let who = sender(shared, body)?;
    let emit = |event: &'static str, action: Option<&'static str>, fields: Value| {
        emit(shared, fake, repository, event, action, &who, fields)
    };
    match (method.as_str(), rest) {
        ("POST", ["issues"]) => {
            let mut issue = fake.open_issue(repository, text(body, "title")?, &who);
            let number = issue["number"].as_u64().unwrap_or_default();
            let labels: Vec<Value> = if body.get("labels").is_some() {
                labels(body)?
                    .iter()
                    .map(|name| fake.label(repository, name))
                    .collect()
            } else {
                Vec::new()
            };
            issue = fake.change_issue(repository, number, |issue| {
                if let Some(text) = body["body"].as_str() {
                    issue["body"] = text.into();
                }
                issue["labels"] = labels.clone().into();
            });
            let deliveries = emit("issues", Some("opened"), json!({"issue": issue})).await;
            created(issue, deliveries)
        }
        ("PATCH", ["issues", number]) => {
            let number = number_of(number)?;
            let before = fake
                .issue(repository, number)
                .ok_or_else(|| missing("issue"))?;
            let after = fake.change_issue(repository, number, |issue| {
                for field in ["title", "body"] {
                    if let Some(text) = body[field].as_str() {
                        issue[field] = text.into();
                    }
                }
                match body["state"].as_str() {
                    Some("closed") if issue["state"] == "open" => {
                        issue["state"] = "closed".into();
                        issue["state_reason"] =
                            body["stateReason"].as_str().unwrap_or("completed").into();
                        issue["closed_at"] = webhooks::now().into();
                    }
                    Some("open") if issue["state"] == "closed" => {
                        issue["state"] = "open".into();
                        issue["state_reason"] = "reopened".into();
                        issue["closed_at"] = Value::Null;
                    }
                    _ => {}
                }
            });
            let mut deliveries = Vec::new();
            let edits = edits(&before, &after);
            if edits.as_object().is_some_and(|edits| !edits.is_empty()) {
                deliveries.extend(
                    emit(
                        "issues",
                        Some("edited"),
                        json!({"issue": after, "changes": edits}),
                    )
                    .await,
                );
            }
            if before["state"] != after["state"] {
                let action = if after["state"] == "closed" {
                    "closed"
                } else {
                    "reopened"
                };
                deliveries.extend(emit("issues", Some(action), json!({"issue": after})).await);
            }
            changed(after, deliveries)
        }
        ("DELETE", ["issues", number]) => {
            let number = number_of(number)?;
            if fake.issue(repository, number).is_none() {
                return Err(missing("issue"));
            }
            let issue = fake.delete_issue(repository, number);
            let deliveries = emit("issues", Some("deleted"), json!({"issue": issue})).await;
            changed(issue, deliveries)
        }
        ("POST", ["issues", number, "labels"]) => {
            let number = number_of(number)?;
            let (_, pull) = as_issue(fake, repository, number).ok_or_else(|| missing("issue"))?;
            let mut deliveries = Vec::new();
            let mut object = Value::Null;
            for label in labels(body)? {
                if pull {
                    object = fake.label_pull_request(repository, number, &label);
                    deliveries.extend(
                        emit(
                            "pull_request",
                            Some("labeled"),
                            json!({"number": number, "pull_request": object, "label": fake.label(repository, &label)}),
                        )
                        .await,
                    );
                } else {
                    object = fake.label_issue(repository, number, &label);
                    deliveries.extend(
                        emit(
                            "issues",
                            Some("labeled"),
                            json!({"issue": object, "label": fake.label(repository, &label)}),
                        )
                        .await,
                    );
                }
            }
            changed(object, deliveries)
        }
        ("DELETE", ["issues", number, "labels", label]) => {
            let number = number_of(number)?;
            let (_, pull) = as_issue(fake, repository, number).ok_or_else(|| missing("issue"))?;
            let label = (*label).to_owned();
            if pull {
                let object = fake.unlabel_pull_request(repository, number, &label);
                let deliveries = emit(
                    "pull_request",
                    Some("unlabeled"),
                    json!({"number": number, "pull_request": object, "label": {"name": label}}),
                )
                .await;
                changed(object, deliveries)
            } else {
                let object = fake.unlabel_issue(repository, number, &label);
                let deliveries = emit(
                    "issues",
                    Some("unlabeled"),
                    json!({"issue": object, "label": {"name": label}}),
                )
                .await;
                changed(object, deliveries)
            }
        }
        ("POST", ["issues", number, "comments"]) => {
            let number = number_of(number)?;
            let (issue, _) = as_issue(fake, repository, number).ok_or_else(|| missing("issue"))?;
            let comment = fake.comment(repository, number, &who, text(body, "body")?);
            let deliveries = emit(
                "issue_comment",
                Some("created"),
                json!({"issue": issue, "comment": comment}),
            )
            .await;
            created(comment, deliveries)
        }
        ("PATCH", ["comments", id]) => {
            let id = number(id, "comment")?;
            let before = fake
                .comment_of(repository, id)
                .ok_or_else(|| missing("comment"))?;
            let text = text(body, "body")?.to_owned();
            let comment = fake
                .change_comment(repository, id, |comment| comment["body"] = text.into())
                .ok_or_else(|| missing("comment"))?;
            let issue = comment_issue(fake, repository, &comment);
            let deliveries = emit(
                "issue_comment",
                Some("edited"),
                json!({"issue": issue, "comment": comment, "changes": {"body": {"from": before["body"]}}}),
            )
            .await;
            changed(comment, deliveries)
        }
        ("DELETE", ["comments", id]) => {
            let id = number(id, "comment")?;
            let comment = fake
                .delete_comment(repository, id)
                .ok_or_else(|| missing("comment"))?;
            let issue = comment_issue(fake, repository, &comment);
            let deliveries = emit(
                "issue_comment",
                Some("deleted"),
                json!({"issue": issue, "comment": comment}),
            )
            .await;
            changed(comment, deliveries)
        }
        ("POST", ["pulls"]) => {
            let head = body["head"].as_str().unwrap_or("topic");
            let head_sha = body["headSha"].as_str().map_or_else(sha, str::to_owned);
            let base = body["base"].as_str().map(str::to_owned).or_else(|| {
                fake.repository(repository)
                    .and_then(|repository| repository["default_branch"].as_str().map(str::to_owned))
            });
            let pull =
                fake.open_pull_request(repository, text(body, "title")?, &who, head, &head_sha);
            let number = pull["number"].as_u64().unwrap_or_default();
            let labels: Vec<Value> = if body.get("labels").is_some() {
                labels(body)?
                    .iter()
                    .map(|name| fake.label(repository, name))
                    .collect()
            } else {
                Vec::new()
            };
            let pull = fake.change_pull_request(repository, number, |pull| {
                if let Some(text) = body["body"].as_str() {
                    pull["body"] = text.into();
                }
                if let Some(base) = &base {
                    pull["base"]["ref"] = base.as_str().into();
                }
                if let Some(draft) = body["draft"].as_bool() {
                    pull["draft"] = draft.into();
                }
                pull["labels"] = labels.clone().into();
            });
            let deliveries = emit(
                "pull_request",
                Some("opened"),
                json!({"number": number, "pull_request": pull}),
            )
            .await;
            created(pull, deliveries)
        }
        ("PATCH", ["pulls", number]) => {
            let number = number_of(number)?;
            let before = fake
                .pull_request(repository, number)
                .ok_or_else(|| missing("pull request"))?;
            let after = fake.change_pull_request(repository, number, |pull| {
                for field in ["title", "body"] {
                    if let Some(text) = body[field].as_str() {
                        pull[field] = text.into();
                    }
                }
                if let Some(head) = body["headSha"].as_str() {
                    pull["head"]["sha"] = head.into();
                }
                if let Some(draft) = body["draft"].as_bool() {
                    pull["draft"] = draft.into();
                }
                if body["merged"] == true && pull["state"] == "open" {
                    pull["state"] = "closed".into();
                    pull["merged"] = true.into();
                    pull["merged_at"] = webhooks::now().into();
                    pull["closed_at"] = webhooks::now().into();
                    pull["merge_commit_sha"] = sha().into();
                }
                match body["state"].as_str() {
                    Some("closed") if pull["state"] == "open" => {
                        pull["state"] = "closed".into();
                        pull["closed_at"] = webhooks::now().into();
                    }
                    Some("open") if pull["state"] == "closed" && pull["merged"] != true => {
                        pull["state"] = "open".into();
                        pull["closed_at"] = Value::Null;
                    }
                    _ => {}
                }
            });
            let mut deliveries = Vec::new();
            let fields = |extra: Value| {
                let mut fields = json!({"number": number, "pull_request": after});
                if let (Some(fields), Value::Object(extra)) = (fields.as_object_mut(), extra) {
                    fields.extend(extra);
                }
                fields
            };
            let edits = edits(&before, &after);
            if edits.as_object().is_some_and(|edits| !edits.is_empty()) {
                deliveries.extend(
                    emit(
                        "pull_request",
                        Some("edited"),
                        fields(json!({"changes": edits})),
                    )
                    .await,
                );
            }
            if before["head"]["sha"] != after["head"]["sha"] {
                deliveries.extend(
                    emit(
                        "pull_request",
                        Some("synchronize"),
                        fields(
                            json!({"before": before["head"]["sha"], "after": after["head"]["sha"]}),
                        ),
                    )
                    .await,
                );
            }
            if before["draft"] != after["draft"] {
                let action = if after["draft"] == true {
                    "converted_to_draft"
                } else {
                    "ready_for_review"
                };
                deliveries.extend(emit("pull_request", Some(action), fields(json!({}))).await);
            }
            if before["state"] != after["state"] {
                let action = if after["state"] == "closed" {
                    "closed"
                } else {
                    "reopened"
                };
                deliveries.extend(emit("pull_request", Some(action), fields(json!({}))).await);
            }
            changed(after, deliveries)
        }
        ("POST", ["pulls", number, "reviews"]) => {
            let number = number_of(number)?;
            let pull = fake
                .pull_request(repository, number)
                .ok_or_else(|| missing("pull request"))?;
            let state = text(body, "state")?.to_ascii_uppercase();
            if !["APPROVED", "CHANGES_REQUESTED", "COMMENTED"].contains(&state.as_str()) {
                return Err(invalid("state is APPROVED, CHANGES_REQUESTED or COMMENTED"));
            }
            let review = fake.review(repository, number, &who, &state);
            // Webhooks spell the state in lowercase.
            let mut submitted = review.clone();
            submitted["state"] = state.to_ascii_lowercase().into();
            if let Some(text) = body["body"].as_str() {
                submitted["body"] = text.into();
            }
            let deliveries = emit(
                "pull_request_review",
                Some("submitted"),
                json!({"review": submitted, "pull_request": pull}),
            )
            .await;
            created(review, deliveries)
        }
        ("POST", ["check-runs"]) => {
            let head = text(body, "headSha")?;
            let status = outcome(body)?;
            let mut run = fake.check_run(
                repository,
                head,
                text(body, "name")?,
                status,
                body["conclusion"].as_str(),
            );
            run["pull_requests"] = open_pulls_with_head(fake, repository, head);
            let action = if status == "completed" {
                "completed"
            } else {
                "created"
            };
            let deliveries = emit("check_run", Some(action), json!({"check_run": run})).await;
            created(run, deliveries)
        }
        ("POST", ["statuses", head]) => {
            let state = text(body, "state")?;
            if !["error", "failure", "pending", "success"].contains(&state) {
                return Err(invalid("state is error, failure, pending or success"));
            }
            let context = body["context"].as_str().unwrap_or("default");
            fake.status(repository, head, context, state);
            let status = json!({
                "sha": head, "state": state, "context": context,
                "description": body["description"], "target_url": body["targetUrl"],
                "name": repository, "commit": {"sha": head}, "branches": [],
                "created_at": webhooks::now(), "updated_at": webhooks::now(),
            });
            let deliveries = emit("status", None, status.clone()).await;
            created(status, deliveries)
        }
        ("POST", ["runs"]) => {
            let status = outcome(body)?;
            let run = fake.workflow_run(
                repository,
                body["id"].as_u64(),
                text(body, "workflow")?,
                body["headSha"]
                    .as_str()
                    .map_or_else(sha, str::to_owned)
                    .as_str(),
                status,
                body["conclusion"].as_str(),
            );
            let deliveries = run_event(&emit, &run, status).await;
            created(run, deliveries)
        }
        ("PATCH", ["runs", id]) => {
            let id = number(id, "run")?;
            let before = fake.run(repository, id).ok_or_else(|| missing("run"))?;
            let status = outcome(body)?;
            let run = fake.workflow_run(
                repository,
                Some(id),
                before["name"].as_str().unwrap_or("workflow"),
                before["head_sha"].as_str().unwrap_or_default(),
                status,
                body["conclusion"].as_str(),
            );
            let deliveries = run_event(&emit, &run, status).await;
            changed(run, deliveries)
        }
        ("POST", ["milestones"]) => {
            let milestone =
                fake.add_milestone(repository, text(body, "title")?, body["dueOn"].as_str());
            let number = milestone["number"].as_u64().unwrap_or_default();
            let milestone = match body["description"].as_str() {
                Some(description) => fake.change_milestone(repository, number, |milestone| {
                    milestone["description"] = description.into();
                }),
                None => milestone,
            };
            let deliveries = emit(
                "milestone",
                Some("created"),
                json!({"milestone": milestone}),
            )
            .await;
            created(milestone, deliveries)
        }
        ("PATCH", ["milestones", number]) => {
            let number = self::number(number, "milestone")?;
            let before = fake
                .milestone(repository, number)
                .ok_or_else(|| missing("milestone"))?;
            let state = body["state"].as_str();
            if state.is_some_and(|state| !matches!(state, "open" | "closed")) {
                return Err(invalid("state is open or closed"));
            }
            let after = fake.change_milestone(repository, number, |milestone| {
                for (field, key) in [
                    ("title", "title"),
                    ("description", "description"),
                    ("dueOn", "due_on"),
                ] {
                    if let Some(value) = body
                        .get(field)
                        .filter(|value| value.is_string() || value.is_null())
                    {
                        milestone[key] = value.clone();
                    }
                }
                if let Some(state) = state {
                    milestone["state"] = state.into();
                    if state == "open" {
                        milestone["closed_at"] = Value::Null;
                    }
                }
            });
            let mut changes = serde_json::Map::new();
            for key in ["title", "description", "due_on"] {
                if before[key] != after[key] {
                    changes.insert(key.into(), json!({"from": before[key]}));
                }
            }
            let mut deliveries = Vec::new();
            if !changes.is_empty() {
                deliveries.extend(
                    emit(
                        "milestone",
                        Some("edited"),
                        json!({"milestone": after, "changes": changes}),
                    )
                    .await,
                );
            }
            if before["state"] != after["state"] {
                let action = if after["state"] == "closed" {
                    "closed"
                } else {
                    "opened"
                };
                deliveries
                    .extend(emit("milestone", Some(action), json!({"milestone": after})).await);
            }
            changed(after, deliveries)
        }
        ("DELETE", ["milestones", number]) => {
            let number = self::number(number, "milestone")?;
            let milestone = fake
                .delete_milestone(repository, number)
                .ok_or_else(|| missing("milestone"))?;
            let deliveries = emit(
                "milestone",
                Some("deleted"),
                json!({"milestone": milestone}),
            )
            .await;
            changed(milestone, deliveries)
        }
        ("PUT", ["issues", number, "milestone"]) => {
            let number = number_of(number)?;
            let (before, pull) =
                as_issue(fake, repository, number).ok_or_else(|| missing("issue"))?;
            let milestone = match &body["milestone"] {
                Value::Null => None,
                value => Some(
                    value
                        .as_u64()
                        .filter(|milestone| fake.milestone(repository, *milestone).is_some())
                        .ok_or_else(|| missing("milestone"))?,
                ),
            };
            let object = fake.set_milestone(repository, number, milestone);
            let (action, named) = match milestone {
                Some(_) => ("milestoned", object["milestone"].clone()),
                None => ("demilestoned", before["milestone"].clone()),
            };
            let deliveries = if pull {
                emit(
                    "pull_request",
                    Some(action),
                    json!({"number": number, "pull_request": object, "milestone": named}),
                )
                .await
            } else {
                emit(
                    "issues",
                    Some(action),
                    json!({"issue": object, "milestone": named}),
                )
                .await
            };
            changed(object, deliveries)
        }
        ("POST", ["pulls", number, "review-comments"]) => {
            let number = number_of(number)?;
            if fake.pull_request(repository, number).is_none() {
                return Err(missing("pull request"));
            }
            let comment = fake.review_comment(
                repository,
                number,
                &who,
                text(body, "body")?,
                body["path"].as_str().unwrap_or("README.md"),
                body["line"].as_u64().unwrap_or(1),
            );
            let deliveries = review_comment_events(fake, repository, number, &comment, &emit).await;
            created(comment, deliveries)
        }
        ("POST", ["review-comments", id, "replies"]) => {
            let id = self::number(id, "review comment")?;
            let first = fake
                .review_comment_of(repository, id)
                .ok_or_else(|| missing("review comment"))?;
            let number = review_comment_parent(&first).ok_or_else(|| missing("pull request"))?;
            let reply = fake.reply_to_review_comment(repository, id, &who, text(body, "body")?);
            let deliveries = review_comment_events(fake, repository, number, &reply, &emit).await;
            created(reply, deliveries)
        }
        ("PATCH", ["review-comments", id]) => {
            let id = self::number(id, "review comment")?;
            let before = fake
                .review_comment_of(repository, id)
                .ok_or_else(|| missing("review comment"))?;
            let text = text(body, "body")?.to_owned();
            let comment = fake
                .change_review_comment(repository, id, |comment| comment["body"] = text.into())
                .ok_or_else(|| missing("review comment"))?;
            let pull = review_comment_parent(&comment)
                .and_then(|number| fake.pull_request(repository, number));
            let deliveries = emit(
                "pull_request_review_comment",
                Some("edited"),
                json!({"comment": comment, "pull_request": pull, "changes": {"body": {"from": before["body"]}}}),
            )
            .await;
            changed(comment, deliveries)
        }
        ("DELETE", ["review-comments", id]) => {
            let id = self::number(id, "review comment")?;
            let comment = fake
                .delete_review_comment(repository, id)
                .ok_or_else(|| missing("review comment"))?;
            let pull = review_comment_parent(&comment)
                .and_then(|number| fake.pull_request(repository, number));
            let deliveries = emit(
                "pull_request_review_comment",
                Some("deleted"),
                json!({"comment": comment, "pull_request": pull}),
            )
            .await;
            changed(comment, deliveries)
        }
        ("POST", ["releases"]) => {
            let tag = text(body, "tag")?;
            let draft = body["draft"].as_bool().unwrap_or(false);
            let target = body["sha"].as_str().map_or_else(sha, str::to_owned);
            let release = fake.release(
                repository,
                tag,
                body["name"].as_str().unwrap_or(tag),
                &target,
                draft,
            );
            let id = release["id"].as_u64().unwrap_or_default();
            let release = if body["prerelease"] == true {
                fake.change_release(repository, id, |release| {
                    release["prerelease"] = true.into()
                })
            } else {
                release
            };
            let mut deliveries =
                emit("release", Some("created"), json!({"release": release})).await;
            if !draft {
                deliveries
                    .extend(emit("release", Some("published"), json!({"release": release})).await);
            }
            created(release, deliveries)
        }
        ("PATCH", ["releases", id]) => {
            let id = self::number(id, "release")?;
            let before = fake
                .release_of(repository, id)
                .ok_or_else(|| missing("release"))?;
            let after = fake.change_release(repository, id, |release| {
                if let Some(name) = body["name"].as_str() {
                    release["name"] = name.into();
                }
                for field in ["draft", "prerelease"] {
                    if let Some(value) = body[field].as_bool() {
                        release[field] = value.into();
                    }
                }
            });
            let mut deliveries = Vec::new();
            if before["name"] != after["name"] || before["prerelease"] != after["prerelease"] {
                deliveries.extend(emit("release", Some("edited"), json!({"release": after})).await);
            }
            if before["draft"] == true && after["draft"] == false {
                deliveries
                    .extend(emit("release", Some("published"), json!({"release": after})).await);
            }
            changed(after, deliveries)
        }
        ("DELETE", ["releases", id]) => {
            let id = self::number(id, "release")?;
            let release = fake
                .delete_release(repository, id)
                .ok_or_else(|| missing("release"))?;
            let deliveries = emit("release", Some("deleted"), json!({"release": release})).await;
            changed(release, deliveries)
        }
        ("POST", ["issues", number, "sub-issues"]) => {
            let parent = number_of(number)?;
            if fake.issue(repository, parent).is_none() {
                return Err(missing("issue"));
            }
            let (sub_repository, sub) = issue_reference(fake, repository, body)?;
            let fields = fake.add_sub_issue(repository, parent, &sub_repository, sub);
            let mut deliveries = emit("sub_issues", Some("sub_issue_added"), fields.clone()).await;
            if !sub_repository.eq_ignore_ascii_case(repository) {
                deliveries.extend(
                    self::emit(
                        shared,
                        fake,
                        &sub_repository,
                        "sub_issues",
                        Some("parent_issue_added"),
                        &who,
                        fields.clone(),
                    )
                    .await,
                );
            }
            created(fields, deliveries)
        }
        ("DELETE", ["issues", number, "sub-issues", sub]) => {
            let parent = number_of(number)?;
            let sub_repository = body["repository"].as_str().unwrap_or(repository).to_owned();
            known(fake, &sub_repository)?;
            let sub = number_of(sub)?;
            if fake.issue(repository, parent).is_none()
                || fake.issue(&sub_repository, sub).is_none()
            {
                return Err(missing("issue"));
            }
            let fields = fake.remove_sub_issue(repository, parent, &sub_repository, sub);
            let mut deliveries =
                emit("sub_issues", Some("sub_issue_removed"), fields.clone()).await;
            if !sub_repository.eq_ignore_ascii_case(repository) {
                deliveries.extend(
                    self::emit(
                        shared,
                        fake,
                        &sub_repository,
                        "sub_issues",
                        Some("parent_issue_removed"),
                        &who,
                        fields.clone(),
                    )
                    .await,
                );
            }
            changed(fields, deliveries)
        }
        // A Development-panel link: GitHub sends no webhook for it.
        ("POST", ["pulls", number, "links"]) => {
            let pull = number_of(number)?;
            if fake.pull_request(repository, pull).is_none() {
                return Err(missing("pull request"));
            }
            let (issue_repository, issue) = issue_reference(fake, repository, body)?;
            fake.link_issue(repository, pull, &issue_repository, issue);
            created(
                json!({"pullRequest": pull, "repository": issue_repository, "issue": issue,
                    "closes": fake.closing_issues(repository, pull)}),
                Vec::new(),
            )
        }
        ("DELETE", ["pulls", number, "links", issue]) => {
            let pull = number_of(number)?;
            if fake.pull_request(repository, pull).is_none() {
                return Err(missing("pull request"));
            }
            let issue_repository = body["repository"].as_str().unwrap_or(repository).to_owned();
            let issue = number_of(issue)?;
            fake.unlink_issue(repository, pull, &issue_repository, issue);
            changed(
                json!({"pullRequest": pull, "repository": issue_repository, "issue": issue,
                    "closes": fake.closing_issues(repository, pull)}),
                Vec::new(),
            )
        }
        ("POST", ["push"]) => {
            let default_branch = fake
                .repository(repository)
                .and_then(|repository| repository["default_branch"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "main".into());
            let reference = body["ref"]
                .as_str()
                .map_or_else(|| format!("refs/heads/{default_branch}"), str::to_owned);
            let before = commit_sha(body, "before")?;
            let after = commit_sha(body, "after")?;
            let messages: Vec<String> = body["commits"]
                .as_array()
                .map(|commits| {
                    commits
                        .iter()
                        .map(|commit| {
                            commit["message"]
                                .as_str()
                                .or_else(|| commit.as_str())
                                .unwrap_or("A change")
                                .to_owned()
                        })
                        .collect()
                })
                .unwrap_or_else(|| vec!["A change".into()]);
            let count = messages.len();
            let author = json!({"name": who.login, "email": format!("{}@users.noreply.github.test", who.login), "username": who.login});
            let commits: Vec<Value> = messages
                .into_iter()
                .enumerate()
                .map(|(index, message)| {
                    let id = if index + 1 == count {
                        after.clone()
                    } else {
                        sha()
                    };
                    json!({
                        "id": id, "tree_id": sha(), "distinct": true, "message": message,
                        "timestamp": webhooks::now(), "author": author, "committer": author,
                        "url": format!("https://github.test/{repository}/commit/{id}"),
                        "added": [], "removed": [], "modified": [],
                    })
                })
                .collect();
            let push = json!({
                "ref": reference, "before": before, "after": after,
                "created": body["created"].as_bool().unwrap_or(false),
                "deleted": body["deleted"].as_bool().unwrap_or(false),
                "forced": body["forced"].as_bool().unwrap_or(false),
                "base_ref": null,
                "compare": format!("https://github.test/{repository}/compare/{}...{}", &before[..12], &after[..12]),
                "head_commit": commits.last(), "commits": commits,
                "pusher": {"name": who.login, "email": author["email"]},
            });
            let deliveries = emit("push", None, push.clone()).await;
            created(push, deliveries)
        }
        _ => Err(Problem(
            StatusCode::NOT_FOUND,
            format!("no control route {method} for {}", rest.join("/")),
        )),
    }
}

fn number_of(part: &str) -> Result<u64, Problem> {
    number(part, "issue or pull request")
}

/// The fields that differ, as a webhook's `changes`.
fn edits(before: &Value, after: &Value) -> Value {
    let mut changes = serde_json::Map::new();
    for field in ["title", "body"] {
        if before[field] != after[field] {
            changes.insert(field.into(), json!({"from": before[field]}));
        }
    }
    Value::Object(changes)
}

/// A check or run outcome: `status`, with a `conclusion` once completed.
fn outcome(body: &Value) -> Result<&str, Problem> {
    let status = body["status"].as_str().unwrap_or("completed");
    match status {
        "queued" | "in_progress" | "requested" | "waiting" | "pending" => Ok(status),
        "completed" if body["conclusion"].is_string() => Ok(status),
        "completed" => Err(invalid("a completed outcome needs a conclusion")),
        _ => Err(invalid("status is queued, in_progress or completed")),
    }
}

/// The issue (or pull request) a comment is on, as its webhook shows it.
fn comment_issue(fake: &FakeGitHub, repository: &str, comment: &Value) -> Value {
    drasi_github_common::model::comment_parent(comment)
        .and_then(|(number, _)| as_issue(fake, repository, number))
        .map_or(Value::Null, |(issue, _)| issue)
}

/// The open pull requests whose head is `head`, as a check run's payload
/// names them.
fn open_pulls_with_head(fake: &FakeGitHub, repository: &str, head: &str) -> Value {
    let snapshot = fake.snapshot();
    let pulls = snapshot["repositories"]
        .as_object()
        .and_then(|repositories| {
            repositories
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(repository))
        })
        .and_then(|(_, repository)| repository["pulls"].as_array().cloned())
        .unwrap_or_default();
    Value::Array(
        pulls
            .iter()
            .filter(|pull| pull["state"] == "open" && pull["head"]["sha"] == head)
            .map(|pull| {
                json!({
                    "number": pull["number"], "id": pull["id"],
                    "head": {"ref": pull["head"]["ref"], "sha": pull["head"]["sha"]},
                    "base": {"ref": pull["base"]["ref"], "sha": pull["base"]["sha"]},
                })
            })
            .collect(),
    )
}

/// Queues a workflow run's event for its status.
async fn run_event<F, Fut>(emit: &F, run: &Value, status: &str) -> Vec<u64>
where
    F: Fn(&'static str, Option<&'static str>, Value) -> Fut,
    Fut: std::future::Future<Output = Vec<u64>>,
{
    let action = match status {
        "completed" => "completed",
        "in_progress" => "in_progress",
        _ => "requested",
    };
    let workflow = run["name"].as_str().unwrap_or("workflow");
    emit(
        "workflow_run",
        Some(action),
        json!({
            "workflow_run": run,
            "workflow": {"id": run["workflow_id"], "name": workflow, "path": format!(".github/workflows/{workflow}")},
        }),
    )
    .await
}

/// The issue a request names: `issue` (a number) in `repository`
/// (`owner/name`, by default the request's own).
fn issue_reference(
    fake: &FakeGitHub,
    repository: &str,
    body: &Value,
) -> Result<(String, u64), Problem> {
    let issue_repository = body["repository"].as_str().unwrap_or(repository).to_owned();
    known(fake, &issue_repository)?;
    let issue = body["issue"]
        .as_u64()
        .ok_or_else(|| invalid("issue must be an issue number"))?;
    if fake.issue(&issue_repository, issue).is_none() {
        return Err(missing("issue"));
    }
    Ok((issue_repository, issue))
}

/// Queues what GitHub sends for a review comment posted on its own: its
/// review's `pull_request_review` (`submitted`, `commented`) and its
/// `pull_request_review_comment` (`created`).
async fn review_comment_events<F, Fut>(
    fake: &FakeGitHub,
    repository: &str,
    number: u64,
    comment: &Value,
    emit: &F,
) -> Vec<u64>
where
    F: Fn(&'static str, Option<&'static str>, Value) -> Fut,
    Fut: std::future::Future<Output = Vec<u64>>,
{
    let pull = fake.pull_request(repository, number);
    let mut review = fake
        .reviews_of(repository, number)
        .into_iter()
        .find(|review| review["id"] == comment["pull_request_review_id"])
        .unwrap_or(Value::Null);
    review["state"] = "commented".into();
    let mut deliveries = emit(
        "pull_request_review",
        Some("submitted"),
        json!({"review": review, "pull_request": pull}),
    )
    .await;
    deliveries.extend(
        emit(
            "pull_request_review_comment",
            Some("created"),
            json!({"comment": comment, "pull_request": pull}),
        )
        .await,
    );
    deliveries
}
