// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An in-process fake of the parts of GitHub the GitHub components use, for
//! tests: repositories and their owners, with issues, pull requests,
//! reviews, comments, review comments, check runs, commit statuses, workflow
//! runs, labels, milestones, releases, sub-issues and the issues pull
//! requests close; GitHub App installations and their tokens; webhook
//! delivery logs; webhook payloads and their signatures; and injected
//! failures. It behaves as GitHub's REST API does, within that scope, and
//! answers the GraphQL queries the reader runs ([`crate::reader::queries`]).
//! It enforces authentication: a request needs the fixed token, an
//! installation token of an installation that serves the repository, or
//! (for App routes) a JWT signed with the App's key. A token whose request
//! named repositories reaches only those, as GitHub restricts one: another
//! repository answers `404`, and what links to one is left out.
//! [`FakeGitHub::answer_next`] gives an answer GitHub would not give, such
//! as a success without the fields it promises.
//!
//! Start one with [`FakeGitHub::start`], change it through its methods (each
//! also returns the webhook payload GitHub would send), and point a client
//! at [`FakeGitHub::api_url`]. [`FakeGitHub::fault`] injects failures before
//! or after a request's effect (an answer lost after the record was made),
//! and [`FakeGitHub::hold`] holds the answer to a chosen route. The
//! standalone `drasi-github-simulator` serves the same fake with a control
//! API and a webhook queue.

use crate::webhook;
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json, Router,
};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The fixed token the fake accepts for every repository.
pub const TOKEN: &str = "fake-github-token";
/// The fake App's ID, unless [`FakeGitHub::with_app_id`] sets another.
pub const APP_ID: u64 = 4242;
/// The longest agent task prompt GitHub accepts, in characters.
pub const MAX_TASK_PROMPT_CHARS: usize = 30_000;

/// A user of the fake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// The user's ID.
    pub id: u64,
    /// The user's login.
    pub login: String,
}

impl User {
    /// A user.
    pub fn new(id: u64, login: &str) -> Self {
        Self {
            id,
            login: login.into(),
        }
    }

    /// The user as GitHub's REST API shows one.
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "login": self.login, "type": "User", "node_id": format!("U_{}", self.id),
            "html_url": format!("https://github.test/{}", self.login),
        })
    }
}

mod graphql;

/// One repository's objects.
#[derive(Default)]
struct Repo {
    id: u64,
    full_name: String,
    /// The owner, as a repository shows it.
    owner: Value,
    private: bool,
    created_at: String,
    issues: BTreeMap<u64, Value>,
    pulls: BTreeMap<u64, Value>,
    reviews: BTreeMap<u64, Vec<Value>>,
    comments: BTreeMap<u64, Value>,
    check_runs: BTreeMap<String, Vec<Value>>,
    statuses: BTreeMap<String, Vec<Value>>,
    runs: BTreeMap<u64, Value>,
    deleted: BTreeSet<u64>,
    transferred: BTreeSet<u64>,
    next_number: u64,
    default_branch: String,
    /// Workflows by file name, with the inputs each declares.
    workflows: BTreeMap<String, Vec<String>>,
    dispatches: Vec<Value>,
    /// Labels by lowercase name.
    labels: BTreeMap<String, Value>,
    /// Milestones by number.
    milestones: BTreeMap<u64, Value>,
    next_milestone: u64,
    /// Review comments by ID.
    review_comments: BTreeMap<u64, Value>,
    /// Releases by ID.
    releases: BTreeMap<u64, Value>,
    /// Each sub-issue's parent: its repository (lowercase `owner/name`) and
    /// number, by the sub-issue's number.
    parents: BTreeMap<u64, (String, u64)>,
    /// The issues linked in each pull request's Development panel, by its
    /// number: their repository (lowercase `owner/name`) and numbers.
    links: BTreeMap<u64, Vec<(String, u64)>>,
}

/// An entry of a webhook's delivery log.
#[derive(Clone, Debug)]
struct Logged {
    id: u64,
    guid: String,
    event: String,
    action: Option<String>,
    status_code: u16,
    delivered_at: String,
    redelivery: bool,
    payload: Value,
}

impl Logged {
    /// The entry as a delivery list shows it.
    fn summary(&self) -> Value {
        let ok = (200..300).contains(&self.status_code);
        json!({
            "id": self.id, "guid": self.guid, "event": self.event,
            "action": self.action, "status_code": self.status_code,
            "status": if ok { "OK" } else { "failed" },
            "delivered_at": self.delivered_at, "redelivery": self.redelivery,
            "duration": 0.01, "installation_id": null, "repository_id": null,
            "throttled_at": null,
        })
    }
}

/// When an injected fault takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Before the request's effect: nothing changes.
    Before,
    /// After it: the change is made, then the answer is lost.
    After,
}

/// What the client gets instead of the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FaultKind {
    /// This status, with `message` (by default the status's reason, as
    /// GitHub's `{"message": ...}`) and these headers.
    Status {
        status: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        headers: Vec<(String, String)>,
    },
    /// The connection drops: no answer arrives.
    Disconnect,
    /// `201` with a body that is not JSON.
    Malformed,
    /// The usual answer, `delayMs` later.
    Delay {
        #[serde(rename = "delayMs")]
        delay_ms: u64,
    },
}

impl FaultKind {
    /// `status` with GitHub's message for it.
    pub fn status(status: u16) -> Self {
        Self::Status {
            status,
            message: None,
            headers: Vec::new(),
        }
    }
}

fn one() -> usize {
    1
}

/// A fault injected into matching requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    /// The request method.
    pub method: String,
    /// A fragment of the request path, without the leading `/`: every path
    /// that contains it matches.
    pub path: String,
    /// Before or after the request's effect.
    pub phase: Phase,
    /// What the client gets instead.
    #[serde(flatten)]
    pub kind: FaultKind,
    /// How many matching requests it affects.
    #[serde(default = "one")]
    pub times: usize,
    /// After the effect: hide what the request created from list reads
    /// (detail reads still find it) until [`FakeGitHub::reveal`], as GitHub's
    /// lists can lag behind a write.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide: bool,
}

impl Fault {
    /// A fault of `kind` for the next request with `method` to a path
    /// containing `path`, in `phase`.
    pub fn new(method: &str, path: &str, phase: Phase, kind: FaultKind) -> Self {
        Self {
            method: method.to_ascii_uppercase(),
            path: path.trim_start_matches('/').into(),
            phase,
            kind,
            times: 1,
            hide: false,
        }
    }

    /// For the next `times` matching requests.
    pub fn times(mut self, times: usize) -> Self {
        self.times = times;
        self
    }

    /// Hiding what the request created from list reads.
    pub fn hiding(mut self) -> Self {
        self.hide = true;
        self
    }

    fn matches(&self, method: &Method, path: &str) -> bool {
        self.times > 0 && self.method == method.as_str() && path.contains(&self.path)
    }
}

/// A Copilot cloud agent task: the request that started it, and the record
/// GitHub's REST API answers with.
struct Task {
    repository: String,
    request: Value,
    record: Value,
}

/// One request the fake received.
#[derive(Clone, Debug)]
pub struct Recorded {
    /// The method.
    pub method: String,
    /// The path, without the query.
    pub path: String,
    /// The `X-GitHub-Api-Version` it pinned.
    pub api_version: Option<String>,
    /// The answer's status.
    pub status: u16,
}

/// An installation token the fake issued: its installation and, when its
/// request named repositories, the only ones (lowercase `owner/name`) it
/// reaches.
#[derive(Clone, Debug)]
struct Issued {
    installation: u64,
    repositories: Option<BTreeSet<String>>,
}

/// An answer given instead of the route's, before its effect: a status and a
/// raw body, sent as JSON whatever it holds.
struct Scripted {
    method: Method,
    path: String,
    status: StatusCode,
    body: Bytes,
}

#[derive(Default)]
struct Fake {
    next_id: u64,
    repos: BTreeMap<String, Repo>,
    app_key: Option<Vec<u8>>,
    installations: BTreeMap<u64, (String, Option<Vec<String>>)>,
    installation_tokens: BTreeMap<String, Issued>,
    token_lifetime_secs: i64,
    logs: BTreeMap<String, Vec<Logged>>,
    faults: Vec<Fault>,
    /// Answers given once each, instead of the route's.
    scripted: Vec<Scripted>,
    requests: Vec<Recorded>,
    held: VecDeque<Arc<tokio::sync::Notify>>,
    /// Answers held until notified, by method and path fragment.
    route_holds: Vec<(Method, String, Arc<tokio::sync::Notify>)>,
    /// IDs hidden from list reads.
    hidden: BTreeSet<String>,
    /// Tokens accepted for every repository, and who uses them.
    tokens: BTreeMap<String, User>,
    app_id: u64,
    /// The name GitHub gives new agent tasks, instead of the prompt's first line.
    task_name: Option<String>,
    /// Copilot cloud agent tasks started, in order.
    tasks: Vec<Task>,
    /// What GitHub would deliver for changes made through the REST API.
    events: Vec<(String, Value)>,
    /// Repository owners by lowercase login: their ID and type.
    owners: BTreeMap<String, (u64, String)>,
}

/// The fake GitHub.
pub struct FakeGitHub {
    address: SocketAddr,
    fake: Arc<Mutex<Fake>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeGitHub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl FakeGitHub {
    /// Starts the fake on a loopback port.
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake GitHub binds");
        Self::serve(listener, Router::new())
    }

    /// Serves the fake on `listener`, with `routes` (such as a control API)
    /// answered before the fake's own.
    pub fn serve(listener: tokio::net::TcpListener, routes: Router) -> Self {
        let fake = Arc::new(Mutex::new(Fake {
            next_id: 1000,
            token_lifetime_secs: 3600,
            app_id: APP_ID,
            ..Fake::default()
        }));
        let address = listener.local_addr().expect("fake GitHub address");
        let router = routes.fallback_service(
            Router::new()
                .fallback(handle)
                .with_state((fake.clone(), address)),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            address,
            fake,
            server,
        }
    }

    /// The fake's state. A test helper that panics (on an object the test
    /// never made) panics before it changes anything, so the state stays
    /// consistent and a poisoned lock is recovered: the simulator keeps
    /// answering after a bad control request.
    fn state(&self) -> MutexGuard<'_, Fake> {
        self.fake.lock_recover()
    }

    /// The REST API's base URL.
    pub fn api_url(&self) -> String {
        format!("http://{}/", self.address)
    }

    /// The web URL of `path`.
    pub fn web_url(&self, path: &str) -> String {
        format!("https://github.test/{path}")
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.state().requests.clone()
    }

    /// How many requests to paths containing `fragment` were made.
    pub fn count(&self, method: &str, fragment: &str) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|request| request.method == method && request.path.contains(fragment))
            .count()
    }

    /// Answers the next `times` requests with `method` to paths containing
    /// `path` with `status` and `headers`, before their effect.
    pub fn fail(
        &self,
        method: &str,
        path: &str,
        status: u16,
        headers: &[(&str, &str)],
        times: usize,
    ) {
        self.fault(
            Fault::new(
                method,
                path,
                Phase::Before,
                FaultKind::Status {
                    status,
                    message: Some("injected failure".into()),
                    headers: headers
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                        .collect(),
                },
            )
            .times(times),
        );
    }

    /// Injects `fault`. The first matching fault applies.
    pub fn fault(&self, fault: Fault) {
        self.state().faults.push(fault);
    }

    /// Answers the next request with `method` to a path containing `path`
    /// with `status` and `body` as it is, before the request's effect: an
    /// answer GitHub would not give, such as a success without the fields
    /// it promises, a body larger than a client reads, or a proxy's page.
    /// It applies before any fault.
    pub fn answer_next(&self, method: &str, path: &str, status: u16, body: impl Into<Bytes>) {
        self.state().scripted.push(Scripted {
            method: Method::from_bytes(method.to_ascii_uppercase().as_bytes()).expect("method"),
            path: path.trim_start_matches('/').into(),
            status: StatusCode::from_u16(status).expect("status"),
            body: body.into(),
        });
    }

    /// The faults that still apply.
    pub fn faults(&self) -> Vec<Fault> {
        self.state()
            .faults
            .iter()
            .filter(|fault| fault.times > 0)
            .cloned()
            .collect()
    }

    /// Removes every fault.
    pub fn clear_faults(&self) {
        self.state().faults.clear();
    }

    /// Lists show again everything faults hid.
    pub fn reveal(&self) {
        self.state().hidden.clear();
    }

    /// Holds the next request until the returned notification fires,
    /// before its effect.
    pub fn hold_next(&self) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        self.state().held.push_back(notify.clone());
        notify
    }

    /// Holds the answer to the next request with `method` to a path
    /// containing `path`, after its effect, until the returned notification
    /// fires.
    pub fn hold(&self, method: &str, path: &str) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        self.state().route_holds.push((
            Method::from_bytes(method.to_ascii_uppercase().as_bytes()).expect("method"),
            path.trim_start_matches('/').into(),
            notify.clone(),
        ));
        notify
    }

    /// Accepts `token` for every repository, as `user`'s: the agent tasks it
    /// starts are `user`'s.
    pub fn add_token(&self, token: &str, user: &User) {
        self.state().tokens.insert(token.into(), user.clone());
    }

    /// Sets the App's ID (the `iss` its JWTs must carry).
    pub fn with_app_id(&self, id: u64) {
        self.state().app_id = id;
    }

    /// New agent tasks get `name`, as GitHub summarizes a task's name,
    /// instead of their prompt's first line; `None` restores that.
    pub fn summarize_task_names(&self, name: Option<&str>) {
        self.state().task_name = name.map(str::to_owned);
    }

    /// Sets agent task `id`'s state (`queued`, `in_progress`, `completed`,
    /// `failed`, `cancelled`, ...) and, when given, its artifacts. Returns
    /// the task's record, or `None` for an unknown task.
    pub fn set_task_state(&self, id: &str, state: &str, artifacts: Option<Value>) -> Option<Value> {
        let mut fake = self.state();
        let task = fake.tasks.iter_mut().find(|task| task.record["id"] == id)?;
        task.record["state"] = state.into();
        if let Some(artifacts) = artifacts {
            task.record["artifacts"] = artifacts;
        }
        task.record["updated_at"] = now().into();
        Some(task.record.clone())
    }

    /// Agent task `id`'s record, as the REST API answers it.
    pub fn task(&self, id: &str) -> Option<Value> {
        self.state()
            .tasks
            .iter()
            .find(|task| task.record["id"] == id)
            .map(|task| task.record.clone())
    }

    /// The webhook events GitHub would deliver for the changes made through
    /// the REST API since the last call, oldest first: `(event, payload)`.
    pub fn take_events(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.state().events)
    }

    fn id(fake: &mut Fake) -> u64 {
        fake.next_id += 1;
        fake.next_id
    }

    /// Adds repository `full_name` (`owner/name`) and returns its ID. Its
    /// owner is an organization until [`FakeGitHub::set_owner_type`] says
    /// otherwise.
    pub fn add_repository(&self, full_name: &str) -> u64 {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let login = full_name.split('/').next().unwrap_or_default().to_owned();
        let key = login.to_ascii_lowercase();
        if !fake.owners.contains_key(&key) {
            let owner = Self::id(&mut fake);
            fake.owners
                .insert(key.clone(), (owner, "Organization".into()));
        }
        let (owner_id, owner_type) = fake.owners[&key].clone();
        fake.repos.insert(
            full_name.to_ascii_lowercase(),
            Repo {
                id,
                full_name: full_name.into(),
                owner: owner_json(&login, owner_id, &owner_type),
                created_at: now(),
                next_number: 0,
                default_branch: "main".into(),
                ..Repo::default()
            },
        );
        id
    }

    /// Makes `owner` an `Organization` or a `User`, for the repositories it
    /// owns.
    pub fn set_owner_type(&self, owner: &str, owner_type: &str) {
        let mut fake = self.state();
        let key = owner.to_ascii_lowercase();
        let Some(entry) = fake.owners.get_mut(&key) else {
            return;
        };
        entry.1 = owner_type.into();
        let id = entry.0;
        for repo in fake.repos.values_mut() {
            if repo
                .full_name
                .split('/')
                .next()
                .map(str::to_ascii_lowercase)
                == Some(key.clone())
            {
                let login = repo.owner["login"].as_str().unwrap_or(owner).to_owned();
                repo.owner = owner_json(&login, id, owner_type);
            }
        }
    }

    /// Sets whether `repository` is private. The public user-repository
    /// list omits private repositories; authenticated lists include them.
    pub fn set_repository_private(&self, repository: &str, private: bool) {
        Self::repo(&mut self.state(), repository).private = private;
    }

    /// Makes the fake a GitHub App whose key is `private_key_pem`, as
    /// [`app_key`] gives.
    pub fn with_app(&self, private_key_pem: &str) {
        use rustls_pki_types::{pem::PemObject, PrivateKeyDer};
        let key = PrivateKeyDer::from_pem_slice(private_key_pem.as_bytes()).expect("PEM key");
        let pair = match &key {
            PrivateKeyDer::Pkcs1(der) => {
                ring::signature::RsaKeyPair::from_der(der.secret_pkcs1_der()).expect("RSA key")
            }
            PrivateKeyDer::Pkcs8(der) => {
                ring::signature::RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).expect("RSA key")
            }
            _ => panic!("RSA key"),
        };
        use ring::signature::KeyPair;
        self.state().app_key = Some(pair.public_key().as_ref().to_vec());
    }

    /// Installs the App for `owner`, on `repositories` (`None` for all of
    /// the owner's). Returns the installation's ID.
    pub fn install(&self, owner: &str, repositories: Option<&[&str]>) -> u64 {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        fake.installations.insert(
            id,
            (
                owner.to_ascii_lowercase(),
                repositories
                    .map(|names| names.iter().map(|name| name.to_ascii_lowercase()).collect()),
            ),
        );
        id
    }

    /// Sets how long installation tokens live.
    pub fn set_token_lifetime(&self, seconds: i64) {
        self.state().token_lifetime_secs = seconds;
    }

    /// Uninstalls installation `installation`: GitHub no longer knows it,
    /// and the tokens it issued stop working. Installing the App again
    /// ([`FakeGitHub::install`]) gives a new installation ID.
    pub fn uninstall(&self, installation: u64) {
        let mut fake = self.state();
        fake.installations.remove(&installation);
        fake.installation_tokens
            .retain(|_, issued| issued.installation != installation);
    }

    /// The repositories (lowercase `owner/name`) installation token `token`
    /// was restricted to, `None` for a token of the whole installation or
    /// another token.
    pub fn token_repositories(&self, token: &str) -> Option<Vec<String>> {
        self.state()
            .installation_tokens
            .get(token)
            .and_then(|issued| issued.repositories.clone())
            .map(|repositories| repositories.into_iter().collect())
    }

    /// Revokes every installation token issued so far.
    pub fn revoke_tokens(&self) {
        self.state().installation_tokens.clear();
    }

    fn repo<'a>(fake: &'a mut Fake, repository: &str) -> &'a mut Repo {
        fake.repos
            .get_mut(&repository.to_ascii_lowercase())
            .expect("repository added")
    }

    fn find_repo<'a>(fake: &'a mut Fake, repository: &str) -> Option<&'a mut Repo> {
        fake.repos.get_mut(&repository.to_ascii_lowercase())
    }

    fn repository_json(&self, fake: &Fake, repository: &str) -> Value {
        let repo = &fake.repos[&repository.to_ascii_lowercase()];
        repository_json(repo)
    }

    /// The webhook payload of `event` with `action` and `fields` about
    /// `repository`, as `sender` caused it, with the installation that
    /// serves the repository (if any).
    pub fn payload(
        &self,
        repository: &str,
        action: Option<&str>,
        sender: &User,
        fields: Value,
    ) -> Value {
        let fake = self.state();
        let mut payload = json!({
            "repository": self.repository_json(&fake, repository),
            "sender": sender.json(),
        });
        if let Some(action) = action {
            payload["action"] = action.into();
        }
        if let Some(installation) = installation_for(&fake, repository) {
            payload["installation"] = json!({"id": installation});
        }
        if let Value::Object(fields) = fields {
            for (key, value) in fields {
                payload[key] = value;
            }
        }
        payload
    }

    /// Opens an issue and returns it.
    pub fn open_issue(&self, repository: &str, title: &str, author: &User) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        repo.next_number += 1;
        let number = repo.next_number;
        let issue = json!({
            "id": id, "node_id": format!("I_{id}"), "number": number, "title": title,
            "state": "open", "state_reason": null, "user": author.json(), "labels": [],
            "assignees": [], "milestone": null, "type": null, "closed_at": null, "comments": 0,
            "created_at": now(), "updated_at": now(),
            "html_url": format!("https://github.test/{}/issues/{number}", repo.full_name),
        });
        repo.issues.insert(number, issue.clone());
        issue
    }

    /// Changes issue `number` with `change` and returns it.
    pub fn change_issue(
        &self,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut Value),
    ) -> Value {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let issue = repo.issues.get_mut(&number).expect("issue");
        change(issue);
        issue["updated_at"] = now().into();
        sync(repo);
        repo.issues[&number].clone()
    }

    /// Adds label `label` to issue `number` and returns the issue.
    pub fn label_issue(&self, repository: &str, number: u64, label: &str) -> Value {
        let label = self.label(repository, label);
        self.change_issue(repository, number, |issue| {
            add_label(&mut issue["labels"], &label);
        })
    }

    /// Label `name` of `repository`, as an issue shows it; made on first use.
    pub fn label(&self, repository: &str, name: &str) -> Value {
        let mut fake = self.state();
        let key = name.to_ascii_lowercase();
        if let Some(label) = Self::repo(&mut fake, repository).labels.get(&key) {
            return label.clone();
        }
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        let label = json!({
            "id": id, "node_id": format!("LA_{id}"), "name": name, "color": "ededed",
            "default": false, "description": null,
            "url": format!("http://api.test/repos/{}/labels/{name}", repo.full_name),
        });
        repo.labels.insert(key, label.clone());
        label
    }

    /// Deletes issue `number`: reading it then answers 410 Gone.
    pub fn delete_issue(&self, repository: &str, number: u64) -> Value {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        repo.deleted.insert(number);
        let issue = repo.issues.remove(&number).expect("issue");
        sync(repo);
        issue
    }

    /// Opens a pull request from branch `head` at `head_sha` into `base`,
    /// and returns it.
    pub fn open_pull_request(
        &self,
        repository: &str,
        title: &str,
        author: &User,
        head: &str,
        head_sha: &str,
    ) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        repo.next_number += 1;
        let number = repo.next_number;
        let pull = json!({
            "id": id, "node_id": format!("PR_{id}"), "number": number, "title": title,
            "state": "open", "draft": false, "merged": false, "merged_at": null, "closed_at": null,
            "user": author.json(), "labels": [], "assignees": [], "requested_reviewers": [],
            "milestone": null, "comments": 0, "review_comments": 0, "body": null,
            "head": {"ref": head, "sha": head_sha}, "base": {"ref": "main", "sha": "0".repeat(40)},
            "created_at": now(), "updated_at": now(),
            "html_url": format!("https://github.test/{}/pull/{number}", repo.full_name),
        });
        repo.pulls.insert(number, pull.clone());
        repo.reviews.insert(number, Vec::new());
        pull
    }

    /// Changes pull request `number` with `change` and returns it.
    pub fn change_pull_request(
        &self,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut Value),
    ) -> Value {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let pull = repo.pulls.get_mut(&number).expect("pull request");
        change(pull);
        pull["updated_at"] = now().into();
        sync(repo);
        repo.pulls[&number].clone()
    }

    /// Adds label `label` to pull request `number` and returns it.
    pub fn label_pull_request(&self, repository: &str, number: u64, label: &str) -> Value {
        let label = self.label(repository, label);
        self.change_pull_request(repository, number, |pull| {
            add_label(&mut pull["labels"], &label);
        })
    }

    /// Removes label `label` from pull request `number` and returns it.
    pub fn unlabel_pull_request(&self, repository: &str, number: u64, label: &str) -> Value {
        self.change_pull_request(repository, number, |pull| {
            if let Some(labels) = pull["labels"].as_array_mut() {
                labels.retain(|item| item["name"] != label);
            }
        })
    }

    /// Submits a review of pull request `number` and returns it.
    pub fn review(&self, repository: &str, number: u64, reviewer: &User, state: &str) -> Value {
        Self::add_review(&mut self.state(), repository, number, reviewer, state)
    }

    fn add_review(
        fake: &mut Fake,
        repository: &str,
        number: u64,
        reviewer: &User,
        state: &str,
    ) -> Value {
        let id = Self::id(fake);
        let repo = Self::repo(fake, repository);
        let head = repo.pulls[&number]["head"]["sha"].clone();
        let review = json!({
            "id": id, "node_id": format!("PRR_{id}"), "user": reviewer.json(), "state": state,
            "body": "", "commit_id": head, "submitted_at": now(), "author_association": "MEMBER",
            "html_url": format!("https://github.test/{}/pull/{number}#pullrequestreview-{id}", repo.full_name),
        });
        repo.reviews.entry(number).or_default().push(review.clone());
        review
    }

    /// Adds a check run on commit `sha` and returns it.
    pub fn check_run(
        &self,
        repository: &str,
        sha: &str,
        name: &str,
        status: &str,
        conclusion: Option<&str>,
    ) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        let run = json!({
            "id": id, "node_id": format!("CR_{id}"), "name": name, "head_sha": sha,
            "status": status, "conclusion": conclusion, "app": {"slug": "github-actions"},
            "started_at": now(), "completed_at": if status == "completed" { Value::from(now()) } else { Value::Null },
            "html_url": format!("https://github.test/{}/runs/{id}", repo.full_name),
        });
        repo.check_runs
            .entry(sha.into())
            .or_default()
            .push(run.clone());
        run
    }

    /// Adds the newest commit status `context` on commit `sha`.
    pub fn status(&self, repository: &str, sha: &str, context: &str, state: &str) {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let statuses = Self::repo(&mut fake, repository)
            .statuses
            .entry(sha.into())
            .or_default();
        statuses.push(json!({"id": id, "context": context, "state": state}));
    }

    /// Comments on issue or pull request `number` and returns the comment.
    pub fn comment(&self, repository: &str, number: u64, author: &User, body: &str) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        let kind = if repo.pulls.contains_key(&number) {
            "pull"
        } else {
            "issues"
        };
        let comment = json!({
            "id": id, "node_id": format!("IC_{id}"), "user": author.json(), "body": body,
            "author_association": "MEMBER", "created_at": now(), "updated_at": now(),
            "issue_url": format!("http://api.test/repos/{}/issues/{number}", repo.full_name),
            "html_url": format!("https://github.test/{}/{kind}/{number}#issuecomment-{id}", repo.full_name),
        });
        repo.comments.insert(id, comment.clone());
        sync(repo);
        comment
    }

    /// Deletes comment `id` and returns it.
    pub fn delete_comment(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let comment = repo.comments.remove(&id);
        sync(repo);
        comment
    }

    /// Changes comment `id` with `change` and returns it.
    pub fn change_comment(
        &self,
        repository: &str,
        id: u64,
        change: impl FnOnce(&mut Value),
    ) -> Option<Value> {
        let mut fake = self.state();
        let comment = Self::repo(&mut fake, repository).comments.get_mut(&id)?;
        change(comment);
        comment["updated_at"] = now().into();
        Some(comment.clone())
    }

    /// Removes label `label` from issue `number` and returns the issue.
    pub fn unlabel_issue(&self, repository: &str, number: u64, label: &str) -> Value {
        self.change_issue(repository, number, |issue| {
            if let Some(labels) = issue["labels"].as_array_mut() {
                labels.retain(|item| item["name"] != label);
            }
        })
    }

    /// Issue `number` of `repository`, if it is an issue.
    pub fn issue(&self, repository: &str, number: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .issues
            .get(&number)
            .cloned()
    }

    /// Pull request `number` of `repository`.
    pub fn pull_request(&self, repository: &str, number: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .pulls
            .get(&number)
            .cloned()
    }

    /// Comment `id` of `repository`.
    pub fn comment_of(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .comments
            .get(&id)
            .cloned()
    }

    /// Workflow run `id` of `repository`.
    pub fn run(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .runs
            .get(&id)
            .cloned()
    }

    /// Repository `full_name` as the REST API answers it, if added.
    pub fn repository(&self, full_name: &str) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, full_name).map(|repo| repository_json(repo))
    }

    /// The repositories added, by `owner/name` as given.
    pub fn repositories(&self) -> Vec<String> {
        self.state()
            .repos
            .values()
            .map(|repo| repo.full_name.clone())
            .collect()
    }

    /// The installation serving `repository`, if any.
    pub fn installation_of(&self, repository: &str) -> Option<u64> {
        installation_for(&self.state(), repository)
    }

    /// Everything the fake holds, for inspection: repositories and their
    /// objects, agent tasks, installations, delivery logs, faults, hidden
    /// IDs and the requests received.
    pub fn snapshot(&self) -> Value {
        let fake = self.state();
        let repositories: serde_json::Map<String, Value> = fake
            .repos
            .values()
            .map(|repo| {
                (
                    repo.full_name.clone(),
                    json!({
                        "id": repo.id,
                        "defaultBranch": repo.default_branch,
                        "issues": repo.issues.values().collect::<Vec<_>>(),
                        "pulls": repo.pulls.values().collect::<Vec<_>>(),
                        "reviews": repo.reviews,
                        "comments": repo.comments.values().collect::<Vec<_>>(),
                        "checkRuns": repo.check_runs,
                        "statuses": repo.statuses,
                        "runs": repo.runs.values().collect::<Vec<_>>(),
                        "deleted": repo.deleted,
                        "workflows": repo.workflows,
                        "dispatches": repo.dispatches,
                        "owner": repo.owner,
                        "labels": repo.labels.values().collect::<Vec<_>>(),
                        "milestones": repo.milestones.values().collect::<Vec<_>>(),
                        "reviewComments": repo.review_comments.values().collect::<Vec<_>>(),
                        "releases": repo.releases.values().collect::<Vec<_>>(),
                        "parents": repo.parents.iter().map(|(sub, (repository, parent))| json!({
                            "subIssue": sub, "parentRepository": repository, "parentIssue": parent,
                        })).collect::<Vec<_>>(),
                        "links": repo.links.iter().map(|(pull, issues)| json!({
                            "pullRequest": pull,
                            "issues": issues.iter().map(|(repository, number)| json!({
                                "repository": repository, "number": number,
                            })).collect::<Vec<_>>(),
                        })).collect::<Vec<_>>(),
                    }),
                )
            })
            .collect();
        let logs: serde_json::Map<String, Value> = fake
            .logs
            .iter()
            .map(|(log, entries)| {
                (
                    log.clone(),
                    Value::Array(entries.iter().map(Logged::summary).collect()),
                )
            })
            .collect();
        json!({
            "appId": fake.app_id,
            "repositories": repositories,
            "tasks": fake.tasks.iter().map(|task| json!({
                "request": task.request, "task": task.record,
            })).collect::<Vec<_>>(),
            "installations": fake.installations.iter().map(|(id, (owner, repositories))| json!({
                "id": id, "owner": owner, "repositories": repositories,
            })).collect::<Vec<_>>(),
            "deliveryLogs": logs,
            "faults": fake.faults.iter().filter(|fault| fault.times > 0).collect::<Vec<_>>(),
            "hidden": fake.hidden,
            "requests": fake.requests.iter().map(|request| json!({
                "method": request.method, "path": request.path,
                "apiVersion": request.api_version, "status": request.status,
            })).collect::<Vec<_>>(),
        })
    }

    /// Adds or replaces a workflow run and returns it.
    pub fn workflow_run(
        &self,
        repository: &str,
        id: Option<u64>,
        workflow: &str,
        head_sha: &str,
        status: &str,
        conclusion: Option<&str>,
    ) -> Value {
        let mut fake = self.state();
        let id = id.unwrap_or_else(|| Self::id(&mut fake));
        let repo = Self::repo(&mut fake, repository);
        let run = json!({
            "id": id, "node_id": format!("WFR_{id}"), "name": workflow, "workflow_id": 7,
            "display_title": workflow, "status": status, "conclusion": conclusion,
            "head_branch": "main", "head_sha": head_sha, "event": "push", "run_number": 1,
            "run_attempt": 1, "actor": User::new(1, "octocat").json(), "pull_requests": [],
            "created_at": now(), "updated_at": now(),
            "html_url": format!("https://github.test/{}/actions/runs/{id}", repo.full_name),
        });
        repo.runs.insert(id, run.clone());
        run
    }

    /// Changes workflow run `id` with `change`, keeping its other fields,
    /// and returns it. `None` when `repository` has no such run.
    pub fn change_run(
        &self,
        repository: &str,
        id: u64,
        change: impl FnOnce(&mut Value),
    ) -> Option<Value> {
        let mut fake = self.state();
        let run = Self::find_repo(&mut fake, repository)?.runs.get_mut(&id)?;
        change(run);
        run["updated_at"] = now().into();
        Some(run.clone())
    }

    /// Adds an open milestone, due `due_on` (RFC 3339) if given, and
    /// returns it.
    pub fn add_milestone(&self, repository: &str, title: &str, due_on: Option<&str>) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        repo.next_milestone += 1;
        let number = repo.next_milestone;
        let milestone = json!({
            "id": id, "node_id": format!("MI_{id}"), "number": number, "title": title,
            "description": null, "state": "open", "due_on": due_on, "closed_at": null,
            "open_issues": 0, "closed_issues": 0, "created_at": now(), "updated_at": now(),
            "creator": User::new(1, "octocat").json(),
            "url": format!("http://api.test/repos/{}/milestones/{number}", repo.full_name),
            "html_url": format!("https://github.test/{}/milestone/{number}", repo.full_name),
        });
        repo.milestones.insert(number, milestone);
        sync(repo);
        repo.milestones[&number].clone()
    }

    /// Changes milestone `number` with `change` (closing it, say) and
    /// returns it.
    pub fn change_milestone(
        &self,
        repository: &str,
        number: u64,
        change: impl FnOnce(&mut Value),
    ) -> Value {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let milestone = repo.milestones.get_mut(&number).expect("milestone");
        change(milestone);
        milestone["updated_at"] = now().into();
        if milestone["state"] == "closed" && milestone["closed_at"].is_null() {
            milestone["closed_at"] = now().into();
        }
        sync(repo);
        repo.milestones[&number].clone()
    }

    /// Deletes milestone `number`, which leaves its issues and pull
    /// requests, and returns it.
    pub fn delete_milestone(&self, repository: &str, number: u64) -> Option<Value> {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let milestone = repo.milestones.remove(&number);
        sync(repo);
        milestone
    }

    /// Puts issue or pull request `number` in milestone `milestone` (`None`
    /// to take it out) and returns it.
    pub fn set_milestone(&self, repository: &str, number: u64, milestone: Option<u64>) -> Value {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let item = match repo.issues.get_mut(&number) {
            Some(issue) => issue,
            None => repo.pulls.get_mut(&number).expect("issue or pull request"),
        };
        item["milestone"] = milestone.map_or(Value::Null, |number| json!({"number": number}));
        item["updated_at"] = now().into();
        sync(repo);
        repo.issues
            .get(&number)
            .or_else(|| repo.pulls.get(&number))
            .cloned()
            .unwrap_or_default()
    }

    /// Milestone `number` of `repository`.
    pub fn milestone(&self, repository: &str, number: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .milestones
            .get(&number)
            .cloned()
    }

    /// Comments on line `line` of `path` in pull request `number`'s diff, in
    /// a review of its own, and returns the review comment.
    pub fn review_comment(
        &self,
        repository: &str,
        number: u64,
        author: &User,
        body: &str,
        path: &str,
        line: u64,
    ) -> Value {
        let mut fake = self.state();
        Self::add_review_comment(
            &mut fake,
            repository,
            number,
            author,
            body,
            (path, line),
            None,
        )
    }

    /// Replies to review comment `id` and returns the reply.
    pub fn reply_to_review_comment(
        &self,
        repository: &str,
        id: u64,
        author: &User,
        body: &str,
    ) -> Value {
        let mut fake = self.state();
        let first = Self::repo(&mut fake, repository).review_comments[&id].clone();
        let number = crate::model::review_comment_parent(&first).expect("review comment");
        let place = (
            first["path"].as_str().unwrap_or_default().to_owned(),
            first["line"].as_u64().unwrap_or_default(),
        );
        Self::add_review_comment(
            &mut fake,
            repository,
            number,
            author,
            body,
            (&place.0, place.1),
            Some(id),
        )
    }

    fn add_review_comment(
        fake: &mut Fake,
        repository: &str,
        number: u64,
        author: &User,
        body: &str,
        (path, line): (&str, u64),
        reply_to: Option<u64>,
    ) -> Value {
        let review = Self::add_review(fake, repository, number, author, "COMMENTED");
        let id = Self::id(fake);
        let repo = Self::repo(fake, repository);
        let head = repo.pulls[&number]["head"]["sha"].clone();
        let comment = json!({
            "id": id, "node_id": format!("PRRC_{id}"), "pull_request_review_id": review["id"],
            "in_reply_to_id": reply_to, "user": author.json(), "body": body, "path": path,
            "line": line, "start_line": null, "side": "RIGHT", "commit_id": head,
            "original_commit_id": head, "diff_hunk": "@@ -1 +1 @@", "author_association": "MEMBER",
            "created_at": now(), "updated_at": now(),
            "url": format!("http://api.test/repos/{}/pulls/comments/{id}", repo.full_name),
            "pull_request_url": format!("http://api.test/repos/{}/pulls/{number}", repo.full_name),
            "html_url": format!("https://github.test/{}/pull/{number}#discussion_r{id}", repo.full_name),
        });
        repo.review_comments.insert(id, comment.clone());
        sync(repo);
        comment
    }

    /// Changes review comment `id` with `change` and returns it.
    pub fn change_review_comment(
        &self,
        repository: &str,
        id: u64,
        change: impl FnOnce(&mut Value),
    ) -> Option<Value> {
        let mut fake = self.state();
        let comment = Self::repo(&mut fake, repository)
            .review_comments
            .get_mut(&id)?;
        change(comment);
        comment["updated_at"] = now().into();
        Some(comment.clone())
    }

    /// Deletes review comment `id` and returns it.
    pub fn delete_review_comment(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        let repo = Self::repo(&mut fake, repository);
        let comment = repo.review_comments.remove(&id);
        sync(repo);
        comment
    }

    /// The reviews of pull request `number` of `repository`, oldest first.
    pub fn reviews_of(&self, repository: &str, number: u64) -> Vec<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)
            .and_then(|repo| repo.reviews.get(&number).cloned())
            .unwrap_or_default()
    }

    /// Changes review `id` of pull request `number` with `change`, such as
    /// setting its `body`, and returns it. `None` when there is no such
    /// review.
    pub fn change_review(
        &self,
        repository: &str,
        number: u64,
        id: u64,
        change: impl FnOnce(&mut Value),
    ) -> Option<Value> {
        let mut fake = self.state();
        let review = Self::find_repo(&mut fake, repository)?
            .reviews
            .get_mut(&number)?
            .iter_mut()
            .find(|review| review["id"] == id)?;
        change(review);
        Some(review.clone())
    }

    /// Review comment `id` of `repository`.
    pub fn review_comment_of(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .review_comments
            .get(&id)
            .cloned()
    }

    /// Creates a release of tag `tag` at commit `sha`, a draft or published,
    /// and returns it. A published release's tag points to `sha`.
    pub fn release(
        &self,
        repository: &str,
        tag: &str,
        name: &str,
        sha: &str,
        draft: bool,
    ) -> Value {
        let mut fake = self.state();
        let id = Self::id(&mut fake);
        let repo = Self::repo(&mut fake, repository);
        let release = json!({
            "id": id, "node_id": format!("RE_{id}"), "tag_name": tag, "name": name,
            "target_commitish": sha, "draft": draft, "prerelease": false, "body": null,
            "author": User::new(1, "octocat").json(), "created_at": now(),
            "updated_at": now(), "published_at": if draft { Value::Null } else { now().into() },
            "url": format!("http://api.test/repos/{}/releases/{id}", repo.full_name),
            "html_url": format!("https://github.test/{}/releases/tag/{tag}", repo.full_name),
        });
        repo.releases.insert(id, release.clone());
        release
    }

    /// Changes release `id` with `change` and returns it. Publishing a
    /// draft (`draft` to `false`) sets when it was published.
    pub fn change_release(
        &self,
        repository: &str,
        id: u64,
        change: impl FnOnce(&mut Value),
    ) -> Value {
        let mut fake = self.state();
        let release = Self::repo(&mut fake, repository)
            .releases
            .get_mut(&id)
            .expect("release");
        change(release);
        release["updated_at"] = now().into();
        if release["draft"] == false && release["published_at"].is_null() {
            release["published_at"] = now().into();
        }
        release.clone()
    }

    /// Deletes release `id` and returns it.
    pub fn delete_release(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::repo(&mut fake, repository).releases.remove(&id)
    }

    /// Release `id` of `repository`.
    pub fn release_of(&self, repository: &str, id: u64) -> Option<Value> {
        let mut fake = self.state();
        Self::find_repo(&mut fake, repository)?
            .releases
            .get(&id)
            .cloned()
    }

    /// Makes issue `sub` of `sub_repository` a sub-issue of issue `parent` of
    /// `repository`, and returns the fields of the `sub_issues` payload that
    /// says so (`parent_issue`, `sub_issue` and their repositories and IDs).
    pub fn add_sub_issue(
        &self,
        repository: &str,
        parent: u64,
        sub_repository: &str,
        sub: u64,
    ) -> Value {
        let mut fake = self.state();
        Self::repo(&mut fake, sub_repository)
            .parents
            .insert(sub, (repository.to_ascii_lowercase(), parent));
        sub_issue_fields(&mut fake, repository, parent, sub_repository, sub)
    }

    /// Takes issue `sub` of `sub_repository` out of issue `parent`'s
    /// sub-issues, and returns the fields of the `sub_issues` payload that
    /// says so.
    pub fn remove_sub_issue(
        &self,
        repository: &str,
        parent: u64,
        sub_repository: &str,
        sub: u64,
    ) -> Value {
        let mut fake = self.state();
        Self::repo(&mut fake, sub_repository).parents.remove(&sub);
        sub_issue_fields(&mut fake, repository, parent, sub_repository, sub)
    }

    /// Links issue `issue` of `issue_repository` to pull request `pull` in
    /// its Development panel, so the pull request closes it. Closing
    /// keywords in the pull request's `body` (`Fixes #3`) close issues too.
    pub fn link_issue(&self, repository: &str, pull: u64, issue_repository: &str, issue: u64) {
        let mut fake = self.state();
        let links = Self::repo(&mut fake, repository)
            .links
            .entry(pull)
            .or_default();
        let link = (issue_repository.to_ascii_lowercase(), issue);
        if !links.contains(&link) {
            links.push(link);
        }
    }

    /// Removes the link [`FakeGitHub::link_issue`] made.
    pub fn unlink_issue(&self, repository: &str, pull: u64, issue_repository: &str, issue: u64) {
        let mut fake = self.state();
        if let Some(links) = Self::repo(&mut fake, repository).links.get_mut(&pull) {
            links.retain(|link| *link != (issue_repository.to_ascii_lowercase(), issue));
        }
    }

    /// The IDs of the issues pull request `pull` closes: those linked to it,
    /// and those its description names with a closing keyword.
    pub fn closing_issues(&self, repository: &str, pull: u64) -> Vec<u64> {
        graphql::closing_issues(&self.state(), &repository.to_ascii_lowercase(), pull)
    }

    /// Sets a repository's default branch (`main` until set).
    pub fn set_default_branch(&self, repository: &str, branch: &str) {
        let mut fake = self.state();
        Self::repo(&mut fake, repository).default_branch = branch.into();
    }

    /// Adds workflow file `file` (such as `pr-design-reviewer.lock.yml`) with
    /// a `workflow_dispatch` trigger declaring `inputs`. Dispatching another
    /// file answers 404, and an input it does not declare 422, as GitHub
    /// does.
    pub fn add_workflow(&self, repository: &str, file: &str, inputs: &[&str]) {
        let mut fake = self.state();
        Self::repo(&mut fake, repository).workflows.insert(
            file.into(),
            inputs.iter().map(|input| (*input).to_owned()).collect(),
        );
    }

    /// The workflow dispatches accepted for `repository`, in order:
    /// `{"workflow", "ref", "inputs"}`.
    pub fn dispatches(&self, repository: &str) -> Vec<Value> {
        let mut fake = self.state();
        Self::repo(&mut fake, repository).dispatches.clone()
    }

    /// The Copilot cloud agent tasks started, in order: the request body
    /// with the task's `id`, `name`, `state`, `created_at` and `html_url`,
    /// and its `repository` (`owner/name`).
    pub fn tasks(&self) -> Vec<Value> {
        self.state()
            .tasks
            .iter()
            .map(|task| {
                let mut view = task.request.clone();
                for field in ["id", "name", "state", "created_at", "html_url"] {
                    view[field] = task.record[field].clone();
                }
                view["repository"] = task.repository.clone().into();
                view
            })
            .collect()
    }

    /// Records a delivery in webhook log `log` (`app`, `repo:<owner/name>:<hook id>`
    /// or `org:<owner>:<hook id>`) with `status_code`, and returns its log entry ID.
    pub fn log_delivery(
        &self,
        log: &str,
        guid: &str,
        event: &str,
        payload: &Value,
        status_code: u16,
    ) -> u64 {
        self.log_attempt(log, guid, event, payload, status_code, false)
    }

    /// Records one attempt of a delivery in webhook log `log`: a first
    /// delivery, or a `redelivery` of the same GUID. Returns its entry ID.
    pub fn log_attempt(
        &self,
        log: &str,
        guid: &str,
        event: &str,
        payload: &Value,
        status_code: u16,
        redelivery: bool,
    ) -> u64 {
        let mut fake = self.state();
        let id = Self::id(&mut fake) + 1_000_000;
        fake.logs.entry(log.into()).or_default().push(Logged {
            id,
            guid: guid.into(),
            event: event.into(),
            action: payload["action"].as_str().map(str::to_owned),
            status_code,
            delivered_at: now(),
            redelivery,
            payload: payload.clone(),
        });
        id
    }

    /// Records `count` successful deliveries of `ping` in log `log`, so the
    /// log spans several pages.
    pub fn log_successes(&self, log: &str, count: usize) {
        for index in 0..count {
            self.log_delivery(
                log,
                &format!("ok-{index}"),
                "ping",
                &json!({"zen": "ok"}),
                200,
            );
        }
    }
}

fn repository_json(repo: &Repo) -> Value {
    json!({
        "id": repo.id, "node_id": format!("R_{}", repo.id), "full_name": repo.full_name,
        "name": repo.full_name.split('/').nth(1), "owner": repo.owner, "private": repo.private,
        "visibility": if repo.private { "private" } else { "public" },
        "archived": false, "fork": false, "description": null,
        "topics": [], "default_branch": repo.default_branch,
        "html_url": format!("https://github.test/{}", repo.full_name),
        "created_at": repo.created_at, "updated_at": repo.created_at,
    })
}

fn add_label(labels: &mut Value, label: &Value) {
    if let Some(labels) = labels.as_array_mut() {
        if !labels.iter().any(|item| item["name"] == label["name"]) {
            labels.push(label.clone());
        }
    }
}

fn owner_json(login: &str, id: u64, owner_type: &str) -> Value {
    json!({
        "login": login, "id": id, "node_id": format!("O_{id}"), "type": owner_type,
        "html_url": format!("https://github.test/{login}"),
    })
}

/// The fields of a `sub_issues` payload about issue `sub` of
/// `sub_repository` and its parent `parent` of `repository`.
fn sub_issue_fields(
    fake: &mut Fake,
    repository: &str,
    parent: u64,
    sub_repository: &str,
    sub: u64,
) -> Value {
    let parent_repo = FakeGitHub::repo(fake, repository);
    let (parent_issue, parent_repository) = (
        parent_repo.issues[&parent].clone(),
        repository_json(parent_repo),
    );
    let sub_repo = FakeGitHub::repo(fake, sub_repository);
    let (sub_issue, sub_issue_repository) =
        (sub_repo.issues[&sub].clone(), repository_json(sub_repo));
    json!({
        "parent_issue_id": parent_issue["id"], "parent_issue": parent_issue,
        "parent_issue_repo": parent_repository,
        "sub_issue_id": sub_issue["id"], "sub_issue": sub_issue,
        "sub_issue_repo": sub_issue_repository,
    })
}

/// Keeps what GitHub derives current: each issue's and pull request's
/// comment counts, and each milestone's issue counts and its copy in its
/// issues and pull requests.
fn sync(repo: &mut Repo) {
    let mut comments: BTreeMap<u64, u64> = BTreeMap::new();
    for comment in repo.comments.values() {
        if let Some((number, _)) = crate::model::comment_parent(comment) {
            *comments.entry(number).or_default() += 1;
        }
    }
    let mut review_comments: BTreeMap<u64, u64> = BTreeMap::new();
    for comment in repo.review_comments.values() {
        if let Some(number) = crate::model::review_comment_parent(comment) {
            *review_comments.entry(number).or_default() += 1;
        }
    }
    let mut counts: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
    for item in repo.issues.values().chain(repo.pulls.values()) {
        if let Some(number) = item["milestone"]["number"].as_u64() {
            let count = counts.entry(number).or_default();
            if item["state"] == "open" {
                count.0 += 1;
            } else {
                count.1 += 1;
            }
        }
    }
    for (number, milestone) in repo.milestones.iter_mut() {
        let (open, closed) = counts.get(number).copied().unwrap_or_default();
        milestone["open_issues"] = open.into();
        milestone["closed_issues"] = closed.into();
    }
    for (number, issue) in repo.issues.iter_mut() {
        issue["comments"] = comments.get(number).copied().unwrap_or_default().into();
        if let Some(milestone) = issue["milestone"]["number"].as_u64() {
            issue["milestone"] = repo
                .milestones
                .get(&milestone)
                .cloned()
                .unwrap_or(Value::Null);
        }
    }
    for (number, pull) in repo.pulls.iter_mut() {
        pull["comments"] = comments.get(number).copied().unwrap_or_default().into();
        pull["review_comments"] = review_comments
            .get(number)
            .copied()
            .unwrap_or_default()
            .into();
        if let Some(milestone) = pull["milestone"]["number"].as_u64() {
            pull["milestone"] = repo
                .milestones
                .get(&milestone)
                .cloned()
                .unwrap_or(Value::Null);
        }
    }
}

fn installation_for(fake: &Fake, repository: &str) -> Option<u64> {
    let key = repository.to_ascii_lowercase();
    let owner = key.split('/').next()?;
    fake.installations
        .iter()
        .find(|(_, (installed, repositories))| {
            installed == owner
                && repositories
                    .as_ref()
                    .is_none_or(|repositories| repositories.contains(&key))
        })
        .map(|(id, _)| *id)
}

/// A webhook request: its headers and body, signed with `secret`.
pub fn signed_delivery(
    secret: &str,
    event: &str,
    delivery: &str,
    payload: &Value,
) -> (Vec<(String, String)>, Vec<u8>) {
    let body = serde_json::to_vec(payload).expect("payload");
    (
        vec![
            (webhook::EVENT_HEADER.into(), event.into()),
            (webhook::DELIVERY_HEADER.into(), delivery.into()),
            (
                webhook::SIGNATURE_HEADER.into(),
                webhook::signature(secret.as_bytes(), &body),
            ),
            ("content-type".into(), "application/json".into()),
        ],
        body,
    )
}

/// A public, test-only GitHub App private key (PKCS#8 PEM). Never use it
/// for an actual GitHub App.
pub fn app_key() -> String {
    include_str!("testing/test-only-app-key.pem").to_owned()
}

type Shared = (Arc<Mutex<Fake>>, SocketAddr);

async fn handle(
    State((fake, address)): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let hold = fake.lock_recover().held.pop_front();
    if let Some(hold) = hold {
        hold.notified().await;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let path = uri.path().trim_matches('/').to_owned();
    let scripted = {
        let mut state = fake.lock_recover();
        let scripted = state
            .scripted
            .iter()
            .position(|scripted| scripted.method == method && path.contains(&scripted.path))
            .map(|index| state.scripted.remove(index));
        if let Some(scripted) = &scripted {
            let api_version = headers
                .get("x-github-api-version")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            state.requests.push(Recorded {
                method: method.to_string(),
                path: path.clone(),
                api_version,
                status: scripted.status.as_u16(),
            });
        }
        scripted
    };
    if let Some(Scripted { status, body, .. }) = scripted {
        return (status, [("content-type", "application/json")], body).into_response();
    }
    let fault = {
        let mut state = fake.lock_recover();
        state
            .faults
            .iter_mut()
            .find(|fault| fault.matches(&method, &path))
            .map(|fault| {
                fault.times -= 1;
                fault.clone()
            })
    };
    if let Some(Fault {
        phase: Phase::Before,
        kind: FaultKind::Delay { delay_ms },
        ..
    }) = &fault
    {
        tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
    }
    // A fault before the effect answers instead of the route.
    let replaced = fault.as_ref().is_some_and(|fault| {
        fault.phase == Phase::Before && !matches!(fault.kind, FaultKind::Delay { .. })
    });
    let (answer, route_hold) = {
        let mut state = fake.lock_recover();
        let api_version = headers
            .get("x-github-api-version")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let answer = match replaced {
            true => None,
            false => {
                let bearer = headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.strip_prefix("Bearer "))
                    .unwrap_or_default()
                    .to_owned();
                let (status, mut value, link) =
                    route(&mut state, &method, &path, &query, &body, &bearer, address);
                if let Some(fault) = fault.as_ref().filter(|fault| fault.hide) {
                    if fault.phase == Phase::After && status.is_success() {
                        if let Some(id) = id_of(&value) {
                            state.hidden.insert(id);
                        }
                    }
                }
                if method == Method::GET {
                    hide_listed(&mut value, &state.hidden);
                }
                Some((status, value, link))
            }
        };
        let seen = match (&fault, &answer) {
            (Some(fault), _) if !matches!(fault.kind, FaultKind::Delay { .. }) => match &fault.kind
            {
                FaultKind::Status { status, .. } => *status,
                FaultKind::Malformed => 201,
                _ => 0,
            },
            (_, Some((status, _, _))) => status.as_u16(),
            _ => 0,
        };
        state.requests.push(Recorded {
            method: method.to_string(),
            path: path.clone(),
            api_version,
            status: seen,
        });
        let route_hold = state
            .route_holds
            .iter()
            .position(|(held, fragment, _)| *held == method && path.contains(fragment.as_str()))
            .map(|index| state.route_holds.remove(index).2);
        (answer, route_hold)
    };
    if let Some(hold) = route_hold {
        hold.notified().await;
    }
    match fault.map(|fault| (fault.phase, fault.kind)) {
        Some((Phase::After, FaultKind::Delay { delay_ms })) => {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        Some((
            _,
            FaultKind::Status {
                status,
                message,
                headers,
            },
        )) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            let message =
                message.unwrap_or_else(|| status.canonical_reason().unwrap_or("Error").into());
            let mut response = (status, Json(json!({"message": message}))).into_response();
            add_headers(&mut response, headers);
            return response;
        }
        Some((_, FaultKind::Malformed)) => {
            return (
                StatusCode::CREATED,
                [("content-type", "application/json")],
                "{",
            )
                .into_response();
        }
        Some((_, FaultKind::Disconnect)) => return dropped(),
        _ => {}
    }
    let Some((status, value, link)) = answer else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = if status == StatusCode::NO_CONTENT {
        status.into_response()
    } else {
        (status, Json(value)).into_response()
    };
    if let Some(link) = link {
        add_headers(&mut response, vec![("link".to_owned(), link)]);
    }
    response
}

fn add_headers(response: &mut Response, headers: Vec<(String, String)>) {
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::from_bytes(name.as_bytes()),
            axum::http::HeaderValue::from_str(&value),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
}

/// A response whose body fails, so the connection drops without an answer.
fn dropped() -> Response {
    let failing = futures_util::stream::once(async {
        Err::<Bytes, std::io::Error>(std::io::Error::other("the fake dropped the connection"))
    });
    Response::new(axum::body::Body::from_stream(failing))
}

/// The ID of a record an answer carries, as text.
fn id_of(value: &Value) -> Option<String> {
    match &value["id"] {
        Value::String(id) => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// Removes hidden records from a list answer: an array, or the array a
/// list envelope holds.
fn hide_listed(value: &mut Value, hidden: &BTreeSet<String>) {
    if hidden.is_empty() {
        return;
    }
    let visible = |item: &Value| !id_of(item).is_some_and(|id| hidden.contains(&id));
    match value {
        Value::Array(items) => items.retain(visible),
        Value::Object(object) => {
            for envelope in [
                "tasks",
                "check_runs",
                "workflow_runs",
                "statuses",
                "repositories",
            ] {
                if let Some(Value::Array(items)) = object.get_mut(envelope) {
                    items.retain(visible);
                }
            }
        }
        _ => {}
    }
}

type Answer = (StatusCode, Value, Option<String>);

fn ok(value: Value) -> Answer {
    (StatusCode::OK, value, None)
}

fn missing() -> Answer {
    (StatusCode::NOT_FOUND, json!({"message": "Not Found"}), None)
}

fn unauthorized() -> Answer {
    (
        StatusCode::UNAUTHORIZED,
        json!({"message": "Bad credentials"}),
        None,
    )
}

/// A page of `items`, with the `Link` header of the next page.
fn page(
    items: Vec<Value>,
    query: &BTreeMap<String, String>,
    address: SocketAddr,
    path: &str,
) -> Answer {
    let per_page = query
        .get("per_page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(30)
        .clamp(1, 100);
    let page = query
        .get("page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let start = (page - 1) * per_page;
    let slice: Vec<Value> = items.iter().skip(start).take(per_page).cloned().collect();
    let link = (start + per_page < items.len()).then(|| {
        let mut next: Vec<String> = query
            .iter()
            .filter(|(key, _)| key.as_str() != "page")
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        next.push(format!("page={}", page + 1));
        format!("<http://{address}/{path}?{}>; rel=\"next\"", next.join("&"))
    });
    (StatusCode::OK, Value::Array(slice), link)
}

/// A page of a delivery log (newest first), as GitHub pages one: by an
/// opaque `cursor` in the `rel="next"` link, which names the last entry of
/// the page, so entries logged meanwhile move nothing. `page` is refused
/// with `422`.
fn cursor_page(
    items: Vec<Value>,
    query: &BTreeMap<String, String>,
    address: SocketAddr,
    path: &str,
) -> Answer {
    let refused = || {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "message": "Pagination by `page` is not supported here; follow the `cursor` in the Link header",
                "documentation_url": "https://docs.github.com/rest/webhooks/repo-deliveries",
                "status": "422",
            }),
            None,
        )
    };
    if query.contains_key("page") {
        return refused();
    }
    let per_page = query
        .get("per_page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(30)
        .clamp(1, 100);
    let start = match query.get("cursor") {
        None => 0,
        Some(cursor) => match cursor
            .strip_prefix("v1_")
            .and_then(|id| id.parse::<u64>().ok())
        {
            Some(after) => items
                .iter()
                .position(|item| item["id"].as_u64().is_some_and(|id| id < after))
                .unwrap_or(items.len()),
            None => return refused(),
        },
    };
    let slice: Vec<Value> = items.iter().skip(start).take(per_page).cloned().collect();
    let link = (start + per_page < items.len())
        .then(|| slice.last().and_then(|last| last["id"].as_u64()))
        .flatten()
        .map(|last| {
            let mut next: Vec<String> = query
                .iter()
                .filter(|(key, _)| key.as_str() != "cursor")
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            next.push(format!("cursor=v1_{last}"));
            format!("<http://{address}/{path}?{}>; rel=\"next\"", next.join("&"))
        });
    (StatusCode::OK, Value::Array(slice), link)
}

fn verify_jwt(fake: &Fake, bearer: &str) -> bool {
    let Some(key) = &fake.app_key else {
        return false;
    };
    let mut parts = bearer.split('.');
    let (Some(header), Some(claims), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    use base64::Engine as _;
    let decode = |text: &str| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(text)
            .ok()
    };
    let (Some(claims_json), Some(signature)) = (decode(claims), decode(signature)) else {
        return false;
    };
    let message = format!("{header}.{claims}");
    let verified =
        ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, key)
            .verify(message.as_bytes(), &signature)
            .is_ok();
    let claims: Value = serde_json::from_slice(&claims_json).unwrap_or(Value::Null);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let issuer = match &claims["iss"] {
        Value::Number(id) => id.as_u64(),
        Value::String(id) => id.parse().ok(),
        _ => None,
    };
    verified
        && issuer == Some(fake.app_id)
        && claims["exp"]
            .as_u64()
            .is_some_and(|exp| exp > now && exp <= now + 600)
        && claims["iat"].as_u64().is_some_and(|iat| iat <= now)
}

/// Who a request with `bearer` acts as, as a webhook's `sender`.
fn fake_actor(tokens: &BTreeMap<String, User>, bearer: &str) -> Value {
    tokens
        .get(bearer)
        .cloned()
        .unwrap_or_else(|| User::new(1, "octocat"))
        .json()
}

/// What `bearer` may do with `repository`.
enum Access {
    /// Read it.
    Read,
    /// Nothing, as if it did not exist (404): an installation token
    /// restricted to other repositories, as GitHub answers one.
    Hidden,
    /// Nothing (401): another installation's token, or no token the fake
    /// knows.
    Refused,
}

/// Whether `bearer` may read `repository`, and how it is refused.
fn access(fake: &Fake, bearer: &str, repository: &str) -> Access {
    if bearer == TOKEN || fake.tokens.contains_key(bearer) {
        return Access::Read;
    }
    let Some(issued) = fake.installation_tokens.get(bearer) else {
        return Access::Refused;
    };
    if !shows(fake, bearer, repository) {
        return Access::Hidden;
    }
    if installation_for(fake, repository) == Some(issued.installation) {
        Access::Read
    } else {
        Access::Refused
    }
}

/// Whether `bearer` may read `repository`.
fn may_read(fake: &Fake, bearer: &str, repository: &str) -> bool {
    matches!(access(fake, bearer, repository), Access::Read)
}

/// The answer refusing `bearer` access to `repository`, when it may not
/// read it.
fn refusal(fake: &Fake, bearer: &str, repository: &str) -> Option<Answer> {
    match access(fake, bearer, repository) {
        Access::Read => None,
        Access::Hidden => Some(missing()),
        Access::Refused => Some(unauthorized()),
    }
}

/// Whether objects of `repository` show through `bearer`: an installation
/// token restricted to repositories shows only theirs, and GitHub leaves
/// the others out of its answers (an issue's parent, a pull request's
/// closing references); every other token shows every repository's.
fn shows(fake: &Fake, bearer: &str, repository: &str) -> bool {
    fake.installation_tokens
        .get(bearer)
        .and_then(|issued| issued.repositories.as_ref())
        .is_none_or(|repositories| repositories.contains(&repository.to_ascii_lowercase()))
}

/// GitHub's refusal of a token request naming a repository its installation
/// doesn't cover.
fn inaccessible_repositories() -> Answer {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "message": "There is at least one repository that does not exist or is not accessible to the parent installation.",
            "documentation_url": "https://docs.github.com/rest/apps/apps#create-an-installation-access-token-for-an-app",
            "status": "422",
        }),
        None,
    )
}

/// An installation token for installation `id`, restricted to the
/// repositories `body` names (`{"repositories": ["widgets"]}`, names of the
/// installation's account), as GitHub issues one.
fn issue_token(fake: &mut Fake, id: u64, body: &Value) -> Answer {
    let Some((owner, covered)) = fake.installations.get(&id).cloned() else {
        return missing();
    };
    let repositories = match body.get("repositories") {
        None | Some(Value::Null) => None,
        Some(Value::Array(names)) if !names.is_empty() => {
            let mut keys = BTreeSet::new();
            for name in names {
                let Some(name) = name.as_str() else {
                    return inaccessible_repositories();
                };
                let key = format!("{owner}/{name}").to_ascii_lowercase();
                if !fake.repos.contains_key(&key) || installation_for(fake, &key) != Some(id) {
                    return inaccessible_repositories();
                }
                keys.insert(key);
            }
            Some(keys)
        }
        Some(_) => return inaccessible_repositories(),
    };
    fake.next_id += 1;
    let token = format!("ghs_installation_{id}_{}", fake.next_id);
    fake.installation_tokens.insert(
        token.clone(),
        Issued {
            installation: id,
            repositories: repositories.clone(),
        },
    );
    let expires = chrono::Utc::now() + chrono::Duration::seconds(fake.token_lifetime_secs);
    let mut answer = json!({
        "token": token,
        "expires_at": expires.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "permissions": installation_permissions(),
        "repository_selection": if repositories.is_some() || covered.is_some() { "selected" } else { "all" },
    });
    if let Some(keys) = &repositories {
        // The fields GitHub's documented example of this answer shows.
        answer["repositories"] = keys
            .iter()
            .filter_map(|key| fake.repos.get(key))
            .map(|repo| {
                json!({
                    "id": repo.id, "node_id": format!("R_{}", repo.id),
                    "name": repo.full_name.split('/').nth(1), "full_name": repo.full_name,
                    "owner": repo.owner, "private": repo.private, "fork": false,
                    "html_url": format!("https://github.test/{}", repo.full_name),
                })
            })
            .collect();
    }
    (StatusCode::CREATED, answer, None)
}

/// What every installation of the fake App, and each token it issues, may do.
fn installation_permissions() -> Value {
    json!({"contents": "read", "issues": "read"})
}

/// Installation `id` as `GET /app/installations/{id}` answers it.
fn installation_json(fake: &Fake, id: u64, address: SocketAddr) -> Option<Value> {
    let (owner, repositories) = fake.installations.get(&id)?;
    let (owner_id, owner_type) = fake
        .owners
        .get(owner)
        .cloned()
        .unwrap_or_else(|| (0, "Organization".into()));
    let login = fake
        .repos
        .iter()
        .find(|(key, _)| key.split('/').next() == Some(owner.as_str()))
        .and_then(|(_, repo)| repo.owner["login"].as_str().map(str::to_owned))
        .unwrap_or_else(|| owner.clone());
    let created = now();
    Some(json!({
        "id": id,
        "account": owner_json(&login, owner_id, &owner_type),
        "app_id": fake.app_id,
        "app_slug": "drasi-test-app",
        "target_id": owner_id,
        "target_type": owner_type,
        "repository_selection": if repositories.is_some() { "selected" } else { "all" },
        "access_tokens_url": format!("http://{address}/app/installations/{id}/access_tokens"),
        "repositories_url": format!("http://{address}/installation/repositories"),
        "html_url": format!("https://github.test/organizations/{login}/settings/installations/{id}"),
        "permissions": installation_permissions(),
        "events": [],
        "created_at": created,
        "updated_at": created,
        "single_file_name": null,
        "has_multiple_single_files": false,
        "single_file_paths": [],
        "suspended_by": null,
        "suspended_at": null,
    }))
}

fn route(
    fake: &mut Fake,
    method: &Method,
    path: &str,
    query: &BTreeMap<String, String>,
    body: &Value,
    bearer: &str,
    address: SocketAddr,
) -> Answer {
    let parts: Vec<&str> = path.split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["app", "installations", id, "access_tokens"]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            match id.parse::<u64>() {
                Ok(id) => issue_token(fake, id, body),
                Err(_) => missing(),
            }
        }
        ("GET", ["app", "installations", id]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            match id
                .parse::<u64>()
                .ok()
                .and_then(|id| installation_json(fake, id, address))
            {
                Some(installation) => ok(installation),
                None => missing(),
            }
        }
        ("GET", ["app"]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            ok(json!({"id": fake.app_id, "slug": "drasi-test-app", "name": "Drasi test app"}))
        }
        ("GET", ["repos", owner, name, "installation"]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            match installation_for(fake, &format!("{owner}/{name}")) {
                Some(id) => ok(json!({"id": id})),
                None => missing(),
            }
        }
        ("GET", ["orgs" | "users", owner, "installation"]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            let owner = owner.to_ascii_lowercase();
            match fake
                .installations
                .iter()
                .find(|(_, (installed, _))| *installed == owner)
            {
                Some((id, _)) => ok(json!({"id": id})),
                None => missing(),
            }
        }
        ("GET", ["app", "hook", "deliveries", rest @ ..]) => {
            if !verify_jwt(fake, bearer) {
                return unauthorized();
            }
            deliveries(fake, "app", rest, query, address, path)
        }
        ("GET", ["orgs", owner, "hooks", hook, "deliveries", rest @ ..]) => {
            let owner = owner.to_ascii_lowercase();
            let installed = fake
                .installation_tokens
                .get(bearer)
                .and_then(|issued| fake.installations.get(&issued.installation))
                .is_some_and(|(installed, _)| *installed == owner);
            if !(bearer == TOKEN || fake.tokens.contains_key(bearer) || installed) {
                return unauthorized();
            }
            let log = format!("org:{owner}:{hook}");
            deliveries(fake, &log, rest, query, address, path)
        }
        ("GET", ["repos", owner, name, "hooks", hook, "deliveries", rest @ ..]) => {
            let repository = format!("{owner}/{name}");
            if let Some(refusal) = refusal(fake, bearer, &repository) {
                return refusal;
            }
            let log = format!("repo:{}:{hook}", repository.to_ascii_lowercase());
            deliveries(fake, &log, rest, query, address, path)
        }
        ("POST", ["agents", "repos", owner, name, "tasks"]) => {
            let repository = format!("{owner}/{name}").to_ascii_lowercase();
            if !fake.repos.contains_key(&repository) {
                return missing();
            }
            if let Some(refusal) = refusal(fake, bearer, &repository) {
                return refusal;
            }
            let Some(prompt) = body["prompt"]
                .as_str()
                .filter(|prompt| !prompt.trim().is_empty())
            else {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"message": "Invalid request: prompt is required"}),
                    None,
                );
            };
            if prompt.chars().count() > MAX_TASK_PROMPT_CHARS {
                return (
                    StatusCode::BAD_REQUEST,
                    json!({"message": format!(
                        "problem_statement exceeds maximum length of {MAX_TASK_PROMPT_CHARS} characters"
                    )}),
                    None,
                );
            }
            fake.next_id += 1;
            let id = format!("agent-task-{}", fake.next_id);
            let repo = &fake.repos[&repository];
            let (repository_id, full_name) = (repo.id, repo.full_name.clone());
            let name = fake
                .task_name
                .clone()
                .unwrap_or_else(|| prompt.lines().next().unwrap_or_default().to_owned());
            let creator = fake.tokens.get(bearer).map_or(1, |user| user.id);
            let created = now();
            let record = json!({
                "id": id, "name": name, "state": "queued",
                "created_at": created, "updated_at": created,
                "creator": {"id": creator}, "creator_type": "user",
                "repository": {"id": repository_id}, "session_count": 1,
                "artifacts": [], "archived_at": null,
                "html_url": format!("https://github.test/{full_name}/tasks/{id}"),
                "url": format!("http://{address}/agents/repos/{full_name}/tasks/{id}"),
            });
            fake.tasks.push(Task {
                repository: full_name,
                request: body.clone(),
                record: record.clone(),
            });
            (StatusCode::CREATED, record, None)
        }
        ("GET", ["agents", "repos", owner, name, "tasks", rest @ ..]) => {
            let repository = format!("{owner}/{name}").to_ascii_lowercase();
            if let Some(refusal) = refusal(fake, bearer, &repository) {
                return refusal;
            }
            let tasks: Vec<Value> = fake
                .tasks
                .iter()
                .filter(|task| task.repository.to_ascii_lowercase() == repository)
                .map(|task| task.record.clone())
                .collect();
            match rest {
                [] => ok(json!({"tasks": tasks})),
                [id] => match tasks.into_iter().find(|task| task["id"] == *id) {
                    Some(task) => ok(task),
                    None => missing(),
                },
                _ => missing(),
            }
        }
        ("POST", ["repos", owner, name, "actions", "workflows", file, "dispatches"]) => {
            let repository = format!("{owner}/{name}").to_ascii_lowercase();
            if !fake.repos.contains_key(&repository) {
                return missing();
            }
            if let Some(refusal) = refusal(fake, bearer, &repository) {
                return refusal;
            }
            let repo = fake.repos.get_mut(&repository).expect("repository");
            let Some(declared) = repo.workflows.get(*file) else {
                return missing();
            };
            let Some(reference) = body["ref"].as_str() else {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"message": "Invalid request: \"ref\" wasn't supplied."}),
                    None,
                );
            };
            let inputs = body["inputs"].as_object().cloned().unwrap_or_default();
            let unexpected: Vec<&String> = inputs
                .keys()
                .filter(|input| !declared.contains(input))
                .collect();
            if !unexpected.is_empty() {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"message": format!("Unexpected inputs provided: {unexpected:?}")}),
                    None,
                );
            }
            repo.dispatches
                .push(json!({"workflow": file, "ref": reference, "inputs": inputs}));
            // GitHub queues a run of the workflow for the dispatch.
            fake.next_id += 1;
            let run_id = fake.next_id;
            let actor = fake_actor(&fake.tokens, bearer);
            let installation = installation_for(fake, &repository);
            let repo = fake.repos.get_mut(&repository).expect("repository");
            let full_name = repo.full_name.clone();
            let created = now();
            let run = json!({
                "id": run_id, "node_id": format!("WFR_{run_id}"), "name": file,
                "display_title": file, "path": format!(".github/workflows/{file}"),
                "workflow_id": 7, "status": "queued", "conclusion": null,
                "head_branch": reference.trim_start_matches("refs/heads/"),
                "head_sha": "0".repeat(40), "event": "workflow_dispatch",
                "run_number": 1, "run_attempt": 1, "actor": actor, "triggering_actor": actor,
                "pull_requests": [], "created_at": created, "updated_at": created,
                "run_started_at": created,
                "url": format!("http://{address}/repos/{full_name}/actions/runs/{run_id}"),
                "html_url": format!("https://github.test/{full_name}/actions/runs/{run_id}"),
            });
            repo.runs.insert(run_id, run.clone());
            let mut payload = json!({
                "action": "requested", "workflow_run": run,
                "workflow": {"id": 7, "name": file, "path": format!(".github/workflows/{file}")},
                "repository": repository_json(repo), "sender": actor,
            });
            if let Some(installation) = installation {
                payload["installation"] = json!({"id": installation});
            }
            fake.events.push(("workflow_run".into(), payload));
            if body["return_run_details"] == true {
                return ok(json!({
                    "workflow_run_id": run_id,
                    "run_url": format!("http://{address}/repos/{full_name}/actions/runs/{run_id}"),
                    "html_url": format!("https://github.test/{full_name}/actions/runs/{run_id}"),
                }));
            }
            (StatusCode::NO_CONTENT, Value::Null, None)
        }
        ("GET", ["user", "repos"]) => {
            if bearer != TOKEN && !fake.tokens.contains_key(bearer) {
                if fake.installation_tokens.contains_key(bearer) {
                    return (
                        StatusCode::FORBIDDEN,
                        json!({"message": "Resource not accessible by integration"}),
                        None,
                    );
                }
                return unauthorized();
            }
            let repos = fake.repos.values().map(repository_json).collect();
            page(repos, query, address, path)
        }
        ("GET", ["installation", "repositories"]) => {
            if !fake.installation_tokens.contains_key(bearer) {
                return unauthorized();
            }
            let repos: Vec<Value> = fake
                .repos
                .iter()
                .filter(|(key, _)| may_read(fake, bearer, key))
                .map(|(_, repo)| repository_json(repo))
                .collect();
            let total = repos.len();
            let (status, items, next) = page(repos, query, address, path);
            (
                status,
                json!({"total_count": total, "repositories": items}),
                next,
            )
        }
        ("GET", [kind @ ("orgs" | "users"), owner, "repos"]) => {
            let owner = owner.to_ascii_lowercase();
            let owner_type = if *kind == "orgs" {
                "Organization"
            } else {
                "User"
            };
            if fake
                .owners
                .get(&owner)
                .is_none_or(|(_, actual)| actual != owner_type)
            {
                return missing();
            }
            if bearer != TOKEN
                && !fake.tokens.contains_key(bearer)
                && !fake.installation_tokens.contains_key(bearer)
            {
                return unauthorized();
            }
            let repos: Vec<Value> = fake
                .repos
                .iter()
                .filter(|(key, _)| key.split('/').next() == Some(owner.as_str()))
                .filter(|(key, _)| may_read(fake, bearer, key))
                .filter(|(_, repo)| *kind != "users" || !repo.private)
                .map(|(_, repo)| repository_json(repo))
                .collect();
            if repos.is_empty()
                && !fake
                    .repos
                    .keys()
                    .any(|key| key.starts_with(&format!("{owner}/")))
            {
                return missing();
            }
            page(repos, query, address, path)
        }
        ("POST", ["graphql"]) => graphql::answer(fake, body, bearer),
        ("GET", ["repos", owner, name, rest @ ..]) => {
            let repository = format!("{owner}/{name}").to_ascii_lowercase();
            if !fake.repos.contains_key(&repository) {
                return missing();
            }
            if let Some(refusal) = refusal(fake, bearer, &repository) {
                return refusal;
            }
            match rest {
                ["issues", number, "parent"] => {
                    let parent = number
                        .parse::<u64>()
                        .ok()
                        .and_then(|number| fake.repos[&repository].parents.get(&number))
                        .filter(|(parent_repository, _)| shows(fake, bearer, parent_repository))
                        .and_then(|(parent_repository, parent)| {
                            fake.repos
                                .get(parent_repository)?
                                .issues
                                .get(parent)
                                .cloned()
                        });
                    match parent {
                        Some(parent) => ok(parent),
                        None => missing(),
                    }
                }
                ["issues", number, "sub_issues"] => {
                    let Ok(number) = number.parse::<u64>() else {
                        return missing();
                    };
                    let subs: Vec<Value> = fake
                        .repos
                        .iter()
                        .filter(|(key, _)| shows(fake, bearer, key))
                        .flat_map(|(_, repo)| {
                            repo.parents
                                .iter()
                                .filter(|(_, (parent_repository, parent))| {
                                    *parent_repository == repository && *parent == number
                                })
                                .filter_map(|(sub, _)| repo.issues.get(sub).cloned())
                        })
                        .collect();
                    page(subs, query, address, path)
                }
                _ => repository_route(&fake.repos[&repository], rest, query, address, path),
            }
        }
        _ => (
            StatusCode::NOT_FOUND,
            json!({"message": format!("fake GitHub: no route for {method} {path}")}),
            None,
        ),
    }
}

fn deliveries(
    fake: &Fake,
    log: &str,
    rest: &[&str],
    query: &BTreeMap<String, String>,
    address: SocketAddr,
    path: &str,
) -> Answer {
    let entries = fake.logs.get(log).cloned().unwrap_or_default();
    match rest {
        [] => {
            // Newest first, as GitHub lists them.
            let listed: Vec<Value> = entries.iter().rev().map(Logged::summary).collect();
            cursor_page(listed, query, address, path)
        }
        [id] => match entries.iter().find(|entry| entry.id.to_string() == *id) {
            Some(entry) => {
                let mut detail = entry.summary();
                detail["request"] = json!({
                    "headers": {"X-GitHub-Event": entry.event, "X-GitHub-Delivery": entry.guid},
                    "payload": entry.payload,
                });
                detail["response"] = json!({"headers": {}, "payload": null});
                ok(detail)
            }
            None => missing(),
        },
        _ => missing(),
    }
}

/// A commit's combined status, as GitHub combines its contexts' latest
/// states: `failure` when one failed or errored, `pending` when one is
/// pending or there is none, else `success`.
fn combined_state(statuses: &[Value]) -> &'static str {
    let mut latest: BTreeMap<&str, &str> = BTreeMap::new();
    for status in statuses {
        if let (Some(context), Some(state)) = (status["context"].as_str(), status["state"].as_str())
        {
            latest.insert(context, state);
        }
    }
    if latest
        .values()
        .any(|state| matches!(*state, "failure" | "error"))
    {
        "failure"
    } else if latest.is_empty() || latest.values().any(|state| *state == "pending") {
        "pending"
    } else {
        "success"
    }
}

fn repository_route(
    repo: &Repo,
    rest: &[&str],
    query: &BTreeMap<String, String>,
    address: SocketAddr,
    path: &str,
) -> Answer {
    // A pull request as the issues API shows it: its issue fields and
    // `draft`, with a `pull_request` object instead of the pull fields.
    let issue_of_pull = |pull: &Value| {
        let mut issue = pull.clone();
        if let Some(object) = issue.as_object_mut() {
            for field in [
                "base",
                "head",
                "merged",
                "merged_at",
                "requested_reviewers",
                "review_comments",
            ] {
                object.remove(field);
            }
        }
        let html = pull["html_url"].as_str().unwrap_or_default();
        issue["pull_request"] = json!({
            "url": format!("http://{address}/repos/{}/pulls/{}", repo.full_name, pull["number"]),
            "html_url": html,
            "diff_url": format!("{html}.diff"),
            "patch_url": format!("{html}.patch"),
            "merged_at": pull["merged_at"],
        });
        issue
    };
    // A pull request in a list: no `merged` or comment counts, as GitHub's
    // lists omit them.
    let listed = |pull: &Value| {
        let mut pull = pull.clone();
        if let Some(object) = pull.as_object_mut() {
            for field in ["merged", "comments", "review_comments"] {
                object.remove(field);
            }
        }
        pull
    };
    match rest {
        [] => ok(repository_json(repo)),
        ["issues"] => {
            let state = query.get("state").map_or("open", String::as_str);
            let mut items: Vec<(u64, Value)> = repo
                .issues
                .iter()
                .map(|(number, issue)| (*number, issue.clone()))
                .chain(
                    repo.pulls
                        .iter()
                        .map(|(number, pull)| (*number, issue_of_pull(pull))),
                )
                .filter(|(_, item)| state == "all" || item["state"] == state)
                .collect();
            items.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
            page(
                items.into_iter().map(|(_, item)| item).collect(),
                query,
                address,
                path,
            )
        }
        ["issues", "comments", id] => {
            match id.parse::<u64>().ok().and_then(|id| repo.comments.get(&id)) {
                Some(comment) => ok(comment.clone()),
                None => missing(),
            }
        }
        ["issues", number, "comments"] => {
            let Some(number) = number.parse::<u64>().ok().filter(|number| {
                repo.issues.contains_key(number) || repo.pulls.contains_key(number)
            }) else {
                return missing();
            };
            let comments: Vec<Value> = repo
                .comments
                .values()
                .filter(|comment| {
                    crate::model::comment_parent(comment)
                        .is_some_and(|(parent, _)| parent == number)
                })
                .cloned()
                .collect();
            page(comments, query, address, path)
        }
        ["issues", number] => {
            let Ok(number) = number.parse::<u64>() else {
                return missing();
            };
            if repo.deleted.contains(&number) {
                return (
                    StatusCode::GONE,
                    json!({"message": "This issue was deleted"}),
                    None,
                );
            }
            if repo.transferred.contains(&number) {
                return (
                    StatusCode::MOVED_PERMANENTLY,
                    json!({"message": "Moved Permanently"}),
                    None,
                );
            }
            match (repo.issues.get(&number), repo.pulls.get(&number)) {
                (Some(issue), _) => ok(issue.clone()),
                (None, Some(pull)) => ok(issue_of_pull(pull)),
                _ => missing(),
            }
        }
        ["pulls"] => {
            let state = query.get("state").map_or("open", String::as_str);
            let pulls: Vec<Value> = repo
                .pulls
                .values()
                .rev()
                .filter(|pull| state == "all" || pull["state"] == state)
                .map(listed)
                .collect();
            page(pulls, query, address, path)
        }
        ["pulls", "comments", id] => match id
            .parse::<u64>()
            .ok()
            .and_then(|id| repo.review_comments.get(&id))
        {
            Some(comment) => ok(comment.clone()),
            None => missing(),
        },
        ["pulls", number, "comments"] => {
            let Some(number) = number
                .parse::<u64>()
                .ok()
                .filter(|number| repo.pulls.contains_key(number))
            else {
                return missing();
            };
            let comments: Vec<Value> = repo
                .review_comments
                .values()
                .filter(|comment| crate::model::review_comment_parent(comment) == Some(number))
                .cloned()
                .collect();
            page(comments, query, address, path)
        }
        ["pulls", number] => match number
            .parse::<u64>()
            .ok()
            .and_then(|number| repo.pulls.get(&number))
        {
            Some(pull) => ok(pull.clone()),
            None => missing(),
        },
        ["milestones"] => {
            let state = query.get("state").map_or("open", String::as_str);
            let milestones: Vec<Value> = repo
                .milestones
                .values()
                .filter(|milestone| state == "all" || milestone["state"] == state)
                .cloned()
                .collect();
            page(milestones, query, address, path)
        }
        ["milestones", number] => match number
            .parse::<u64>()
            .ok()
            .and_then(|number| repo.milestones.get(&number))
        {
            Some(milestone) => ok(milestone.clone()),
            None => missing(),
        },
        ["releases"] => {
            let releases: Vec<Value> = repo.releases.values().rev().cloned().collect();
            page(releases, query, address, path)
        }
        ["releases", "latest"] => {
            // The most recently published release that is neither a draft
            // nor a prerelease.
            let latest = repo
                .releases
                .values()
                .filter(|release| release["draft"] == false && release["prerelease"] == false)
                .max_by(|a, b| {
                    (a["published_at"].as_str(), a["id"].as_u64())
                        .cmp(&(b["published_at"].as_str(), b["id"].as_u64()))
                });
            match latest {
                Some(release) => ok(release.clone()),
                None => missing(),
            }
        }
        ["releases", id] => match id.parse::<u64>().ok().and_then(|id| repo.releases.get(&id)) {
            Some(release) => ok(release.clone()),
            None => missing(),
        },
        ["pulls", number, "reviews"] => match number
            .parse::<u64>()
            .ok()
            .and_then(|number| repo.reviews.get(&number))
        {
            Some(reviews) => page(reviews.clone(), query, address, path),
            None => missing(),
        },
        ["commits", sha, "check-runs"] => {
            let runs = repo.check_runs.get(*sha).cloned().unwrap_or_default();
            let total = runs.len();
            let (status, items, next) = page(runs, query, address, path);
            (
                status,
                json!({"total_count": total, "check_runs": items}),
                next,
            )
        }
        ["commits", sha, "statuses"] => {
            let statuses = repo
                .statuses
                .get(*sha)
                .into_iter()
                .flatten()
                .rev()
                .cloned()
                .collect();
            page(statuses, query, address, path)
        }
        ["commits", sha, "status"] => {
            let latest: BTreeMap<&str, &Value> = repo
                .statuses
                .get(*sha)
                .into_iter()
                .flatten()
                .filter_map(|status| Some((status["context"].as_str()?, status)))
                .collect();
            let mut statuses: Vec<Value> =
                latest.values().map(|status| (*status).clone()).collect();
            statuses.sort_by_key(|status| std::cmp::Reverse(status["id"].as_u64()));
            let total = statuses.len();
            let state = combined_state(&statuses);
            let (status, items, next) = page(statuses, query, address, path);
            (
                status,
                json!({
                    "state": state,
                    "statuses": items,
                    "sha": sha,
                    "total_count": total,
                }),
                next,
            )
        }
        ["commits", sha, "pulls"] => ok(Value::Array(
            repo.pulls
                .values()
                .filter(|pull| pull["head"]["sha"] == *sha)
                .map(listed)
                .collect(),
        )),
        ["actions", "runs", id] => match id.parse::<u64>().ok().and_then(|id| repo.runs.get(&id)) {
            Some(run) => ok(run.clone()),
            None => missing(),
        },
        _ => missing(),
    }
}
