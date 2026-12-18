// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GitHub domain model: how GitHub's objects and webhook deliveries
//! become graph elements. `components/github-common/DOMAIN-MODEL.md` is the
//! contract this module implements.
//!
//! The functions read GitHub's JSON as the REST API and webhook payloads give
//! it (the two agree on these objects), and return [`ObjectRead`]s: the
//! elements an object owns, the shared nodes it names (users, organizations,
//! commits, labels and milestones, with the relations that belong to them),
//! and the facts its holder needs to keep it (its repository, number,
//! whether it is still open, its head commit).

use crate::{
    ids::{self, label, ObjectKind},
    repository::RepositoryName,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

mod derived;
pub use derived::{check_summary, review_summary, CheckSummary, ReviewSummary};

/// How long after a pull request is opened or edited its closing references
/// are read again: GitHub can attach a link a moment after the event.
pub const LATER_REFRESH: Duration = Duration::from_secs(30);

/// One node or relation of the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GraphElement {
    /// The element ID ([`ids`]).
    pub id: String,
    /// The labels; a relation has one.
    pub labels: Vec<String>,
    /// A relation's start node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// A relation's end node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The properties.
    pub properties: Map<String, Value>,
}

impl GraphElement {
    /// A node.
    pub fn node(id: String, labels: &[&str], properties: Map<String, Value>) -> Self {
        Self {
            id,
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            from: None,
            to: None,
            properties,
        }
    }

    /// A relation from node `from` to node `to`, without properties.
    pub fn relation(id: String, label: &str, from: String, to: String) -> Self {
        Self {
            id,
            labels: vec![label.to_owned()],
            from: Some(from),
            to: Some(to),
            properties: Map::new(),
        }
    }

    /// Whether this is a relation.
    pub fn is_relation(&self) -> bool {
        self.from.is_some() && self.to.is_some()
    }

    /// The element's metadata in `namespace` (the source's component ID).
    pub fn metadata(&self, namespace: &str, effective_from: u64) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new(namespace, &self.id),
            labels: self
                .labels
                .iter()
                .map(|label| Arc::<str>::from(label.as_str()))
                .collect(),
            effective_from,
        }
    }

    /// The graph element in `namespace`.
    pub fn to_element(&self, namespace: &str, effective_from: u64) -> Element {
        let metadata = self.metadata(namespace, effective_from);
        let properties = ElementPropertyMap::from(Value::Object(self.properties.clone()));
        match (&self.from, &self.to) {
            (Some(from), Some(to)) => Element::Relation {
                metadata,
                in_node: ElementReference::new(namespace, from),
                out_node: ElementReference::new(namespace, to),
                properties,
            },
            _ => Element::Node {
                metadata,
                properties,
            },
        }
    }

    /// The change that makes `previous` (or nothing) into this element:
    /// `None` when they are equal.
    pub fn change_from(
        &self,
        previous: Option<&GraphElement>,
        namespace: &str,
        effective_from: u64,
    ) -> Option<SourceChange> {
        match previous {
            Some(previous) if previous == self => None,
            Some(_) => Some(SourceChange::Replace {
                element: self.to_element(namespace, effective_from),
            }),
            None => Some(SourceChange::Insert {
                element: self.to_element(namespace, effective_from),
            }),
        }
    }

    /// The change that deletes this element.
    pub fn delete(&self, namespace: &str, effective_from: u64) -> SourceChange {
        SourceChange::Delete {
            metadata: self.metadata(namespace, effective_from),
        }
    }
}

/// The repository an object belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryRef {
    /// The repository's GitHub ID.
    pub id: u64,
    /// `owner/name`, as GitHub spells it.
    pub full_name: String,
}

impl RepositoryRef {
    /// The repository a REST or payload `repository` object describes.
    pub fn from_json(repository: &Value) -> Option<Self> {
        Some(Self {
            id: repository["id"].as_u64()?,
            full_name: repository["full_name"].as_str()?.to_owned(),
        })
    }

    /// The repository's name.
    ///
    /// # Errors
    ///
    /// Returns an error if GitHub's name is not `owner/name`.
    pub fn name(&self) -> anyhow::Result<RepositoryName> {
        RepositoryName::parse(&self.full_name)
    }

    /// The owner's login.
    pub fn owner(&self) -> &str {
        self.full_name
            .split_once('/')
            .map_or(self.full_name.as_str(), |(owner, _)| owner)
    }

    fn insert(&self, properties: &mut Map<String, Value>) {
        properties.insert("repository".into(), self.full_name.clone().into());
        properties.insert("repositoryOwner".into(), self.owner().into());
        properties.insert("repositoryId".into(), self.id.into());
    }
}

/// What the holder of an object's elements needs to know about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectFacts {
    /// The kind's element ID prefix ([`ObjectKind::prefix`]).
    pub kind: String,
    /// The object's GitHub ID.
    pub id: u64,
    /// Its repository.
    pub repository: RepositoryRef,
    /// The number of the issue or pull request it is, or belongs to, or of
    /// the milestone it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// Still open: an open issue, pull request or milestone, or a workflow
    /// run that has not completed. Repositories, comments, reviews and
    /// releases are open.
    pub open: bool,
    /// A pull request's head commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

impl ObjectFacts {
    /// The object's kind.
    pub fn object_kind(&self) -> Option<ObjectKind> {
        ObjectKind::parse(&format!("{}:{}", self.kind, self.id)).map(|(kind, _)| kind)
    }

    /// The element ID of the object's node.
    pub fn element_id(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

/// An object as read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectRead {
    /// What its holder keeps.
    pub facts: ObjectFacts,
    /// Its node, then the nodes and relations it owns (a pull request's
    /// reviews and checks, and every object's relations to what it names).
    /// A milestone's node is shared instead: issues name it too.
    pub elements: Vec<GraphElement>,
    /// The shared nodes it names, and their relations: users,
    /// organizations, commits, labels and milestones. Each stays while
    /// something holds it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<GraphElement>,
}

fn text(value: &Value) -> Value {
    value.as_str().map_or(Value::Null, |text| text.into())
}

fn number(value: &Value) -> Value {
    value.as_u64().map_or(Value::Null, Value::from)
}

fn boolean(value: &Value) -> Value {
    value.as_bool().map_or(Value::Null, Value::from)
}

fn login(user: &Value) -> Value {
    text(&user["login"])
}

fn names(items: &Value, field: &str) -> Value {
    Value::Array(
        items
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item[field].as_str().map(Value::from))
            .collect(),
    )
}

fn lowercase(value: &Value) -> Value {
    value
        .as_str()
        .map_or(Value::Null, |text| text.to_ascii_lowercase().into())
}

/// A GitHub ID as REST gives it (a number) or GraphQL's `fullDatabaseId`
/// does (a `BigInt` string).
pub fn github_id(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// The properties every object node has.
fn object_properties(repository: &RepositoryRef, object: &Value) -> Map<String, Value> {
    let mut properties = Map::new();
    properties.insert("id".into(), number(&object["id"]));
    properties.insert("nodeId".into(), text(&object["node_id"]));
    repository.insert(&mut properties);
    properties.insert("url".into(), text(&object["html_url"]));
    properties.insert("createdAt".into(), text(&object["created_at"]));
    properties.insert("updatedAt".into(), text(&object["updated_at"]));
    properties
}

/// The `User` node of a REST or payload user object; `None` without an ID.
/// It carries identity only, so every object naming the account agrees.
pub fn user_node(user: &Value) -> Option<GraphElement> {
    let id = user["id"].as_u64()?;
    let mut properties = Map::new();
    properties.insert("id".into(), id.into());
    properties.insert("nodeId".into(), text(&user["node_id"]));
    properties.insert("login".into(), login(user));
    properties.insert("type".into(), text(&user["type"]));
    properties.insert("url".into(), text(&user["html_url"]));
    Some(GraphElement::node(
        ids::user(id),
        &[label::USER],
        properties,
    ))
}

/// A repository owner's node: an `Organization` when GitHub's type says so,
/// else its `User` node.
fn owner_node(owner: &Value) -> Option<GraphElement> {
    if owner["type"] != "Organization" {
        return user_node(owner);
    }
    let id = owner["id"].as_u64()?;
    let mut properties = Map::new();
    properties.insert("id".into(), id.into());
    properties.insert("nodeId".into(), text(&owner["node_id"]));
    properties.insert("login".into(), login(owner));
    properties.insert("url".into(), text(&owner["html_url"]));
    Some(GraphElement::node(
        ids::organization(id),
        &[label::ORGANIZATION],
        properties,
    ))
}

/// The `Label` node of a label of `repository`; `None` without an ID.
fn label_node(repository: &RepositoryRef, item: &Value) -> Option<GraphElement> {
    let id = item["id"].as_u64()?;
    let mut properties = Map::new();
    properties.insert("id".into(), id.into());
    properties.insert("nodeId".into(), text(&item["node_id"]));
    properties.insert("name".into(), text(&item["name"]));
    properties.insert("color".into(), text(&item["color"]));
    properties.insert("description".into(), text(&item["description"]));
    properties.insert("default".into(), boolean(&item["default"]));
    repository.insert(&mut properties);
    Some(GraphElement::node(
        ids::label_node(id),
        &[label::LABEL],
        properties,
    ))
}

/// The `Milestone` node of a milestone of `repository`; `None` without an
/// ID or number.
fn milestone_node(repository: &RepositoryRef, milestone: &Value) -> Option<GraphElement> {
    let id = milestone["id"].as_u64()?;
    milestone["number"].as_u64()?;
    let mut properties = object_properties(repository, milestone);
    properties.insert("number".into(), number(&milestone["number"]));
    properties.insert("title".into(), text(&milestone["title"]));
    properties.insert("description".into(), text(&milestone["description"]));
    properties.insert("state".into(), text(&milestone["state"]));
    properties.insert("dueOn".into(), text(&milestone["due_on"]));
    properties.insert("closedAt".into(), text(&milestone["closed_at"]));
    properties.insert("openIssues".into(), number(&milestone["open_issues"]));
    properties.insert("closedIssues".into(), number(&milestone["closed_issues"]));
    Some(GraphElement::node(
        ObjectKind::Milestone.element_id(id),
        &[label::MILESTONE],
        properties,
    ))
}

/// The elements an object read owns and the shared ones it names.
#[derive(Default)]
struct Elements {
    owned: Vec<GraphElement>,
    shared: Vec<GraphElement>,
}

impl Elements {
    fn own(&mut self, element: GraphElement) {
        self.owned.push(element);
    }

    fn share(&mut self, element: GraphElement) {
        if !self.shared.iter().any(|held| held.id == element.id) {
            self.shared.push(element);
        }
    }

    /// Relation `id` (`relation`) from node `from` to `user`, and the user's
    /// node.
    fn user(&mut self, id: String, relation: &str, from: &str, user: &Value) {
        if let Some(node) = user_node(user) {
            self.own(GraphElement::relation(
                id,
                relation,
                from.to_owned(),
                node.id.clone(),
            ));
            self.share(node);
        }
    }

    /// Relation `id` (`relation`) from node `from` to commit `sha`, and the
    /// commit's node with its `IN_REPOSITORY` relation.
    fn commit(
        &mut self,
        id: String,
        relation: &str,
        from: &str,
        repository: &RepositoryRef,
        sha: &str,
    ) {
        let commit = ids::commit(repository.id, sha);
        self.own(GraphElement::relation(
            id,
            relation,
            from.to_owned(),
            commit.clone(),
        ));
        for element in commit_elements(repository, sha) {
            self.share(element);
        }
    }

    /// `IN_REPOSITORY` from node `from`.
    fn in_repository(&mut self, from: &str, repository: &RepositoryRef) {
        self.own(GraphElement::relation(
            ids::in_repository(from),
            label::IN_REPOSITORY,
            from.to_owned(),
            ObjectKind::Repository.element_id(repository.id),
        ));
    }

    /// What an issue or pull request names: its repository, author,
    /// assignees, labels and milestone.
    fn work_item(&mut self, from: &str, repository: &RepositoryRef, item: &Value) {
        self.in_repository(from, repository);
        self.user(
            ids::authored_by(from),
            label::AUTHORED_BY,
            from,
            &item["user"],
        );
        for assignee in item["assignees"].as_array().into_iter().flatten() {
            if let Some(user) = assignee["id"].as_u64() {
                self.user(
                    ids::assigned_to(from, user),
                    label::ASSIGNED_TO,
                    from,
                    assignee,
                );
            }
        }
        for item in item["labels"].as_array().into_iter().flatten() {
            if let Some(node) = label_node(repository, item) {
                let id = item["id"].as_u64().unwrap_or_default();
                self.own(GraphElement::relation(
                    ids::has_label(from, id),
                    label::HAS_LABEL,
                    from.to_owned(),
                    node.id.clone(),
                ));
                self.share(node);
            }
        }
        if let Some(node) = milestone_node(repository, &item["milestone"]) {
            self.own(GraphElement::relation(
                ids::in_milestone(from),
                label::IN_MILESTONE,
                from.to_owned(),
                node.id.clone(),
            ));
            self.share(node);
        }
    }

    fn read(self, facts: ObjectFacts) -> ObjectRead {
        ObjectRead {
            facts,
            elements: self.owned,
            shared: self.shared,
        }
    }
}

/// The `Commit` node of commit `sha` in `repository`, and its
/// `IN_REPOSITORY` relation.
pub fn commit_elements(repository: &RepositoryRef, sha: &str) -> [GraphElement; 2] {
    let id = ids::commit(repository.id, sha);
    let mut properties = Map::new();
    properties.insert("sha".into(), sha.into());
    repository.insert(&mut properties);
    [
        GraphElement::node(id.clone(), &[label::COMMIT], properties),
        GraphElement::relation(
            ids::in_repository(&id),
            label::IN_REPOSITORY,
            id,
            ObjectKind::Repository.element_id(repository.id),
        ),
    ]
}

fn issue_fields(properties: &mut Map<String, Value>, issue: &Value) {
    properties.insert("number".into(), number(&issue["number"]));
    properties.insert("title".into(), text(&issue["title"]));
    properties.insert("state".into(), text(&issue["state"]));
    properties.insert("stateReason".into(), text(&issue["state_reason"]));
    properties.insert("closedAt".into(), text(&issue["closed_at"]));
    properties.insert("author".into(), login(&issue["user"]));
    properties.insert("authorId".into(), number(&issue["user"]["id"]));
    properties.insert("labels".into(), names(&issue["labels"], "name"));
    properties.insert("assignees".into(), names(&issue["assignees"], "login"));
    properties.insert("milestone".into(), text(&issue["milestone"]["title"]));
    properties.insert("issueType".into(), text(&issue["type"]["name"]));
}

fn pull_request_fields(properties: &mut Map<String, Value>, pull: &Value) {
    properties.insert("number".into(), number(&pull["number"]));
    properties.insert("title".into(), text(&pull["title"]));
    properties.insert("state".into(), text(&pull["state"]));
    properties.insert("draft".into(), Value::Bool(pull["draft"] == true));
    // List responses omit `merged`; `merged_at` says the same.
    let merged = pull["merged"]
        .as_bool()
        .unwrap_or_else(|| pull["merged_at"].is_string());
    properties.insert("merged".into(), merged.into());
    properties.insert("mergedAt".into(), text(&pull["merged_at"]));
    properties.insert("closedAt".into(), text(&pull["closed_at"]));
    properties.insert("author".into(), login(&pull["user"]));
    properties.insert("authorId".into(), number(&pull["user"]["id"]));
    properties.insert("labels".into(), names(&pull["labels"], "name"));
    properties.insert("assignees".into(), names(&pull["assignees"], "login"));
    properties.insert(
        "requestedReviewers".into(),
        names(&pull["requested_reviewers"], "login"),
    );
    properties.insert("base".into(), text(&pull["base"]["ref"]));
    properties.insert("head".into(), text(&pull["head"]["ref"]));
    properties.insert("baseSha".into(), text(&pull["base"]["sha"]));
    properties.insert("headSha".into(), text(&pull["head"]["sha"]));
}

fn comment_fields(
    properties: &mut Map<String, Value>,
    comment: &Value,
    number: u64,
    pull_request: bool,
) {
    properties.insert("number".into(), number.into());
    properties.insert("pullRequest".into(), pull_request.into());
    properties.insert("author".into(), login(&comment["user"]));
    properties.insert(
        "authorId".into(),
        crate::model::number(&comment["user"]["id"]),
    );
    properties.insert(
        "authorAssociation".into(),
        text(&comment["author_association"]),
    );
    properties.insert("body".into(), text(&comment["body"]));
}

fn review_fields(
    properties: &mut Map<String, Value>,
    review: &Value,
    pull_number: u64,
    pull_id: u64,
) {
    properties.insert("number".into(), pull_number.into());
    properties.insert("pullRequestId".into(), pull_id.into());
    properties.insert("author".into(), login(&review["user"]));
    properties.insert("authorId".into(), number(&review["user"]["id"]));
    properties.insert(
        "authorAssociation".into(),
        text(&review["author_association"]),
    );
    properties.insert("state".into(), lowercase(&review["state"]));
    properties.insert("body".into(), text(&review["body"]));
    properties.insert("commitId".into(), text(&review["commit_id"]));
    properties.insert("submittedAt".into(), text(&review["submitted_at"]));
}

fn review_comment_fields(properties: &mut Map<String, Value>, comment: &Value, pull_number: u64) {
    properties.insert("number".into(), pull_number.into());
    properties.insert(
        "reviewId".into(),
        number(&comment["pull_request_review_id"]),
    );
    properties.insert("inReplyToId".into(), number(&comment["in_reply_to_id"]));
    properties.insert("author".into(), login(&comment["user"]));
    properties.insert("authorId".into(), number(&comment["user"]["id"]));
    properties.insert(
        "authorAssociation".into(),
        text(&comment["author_association"]),
    );
    properties.insert("body".into(), text(&comment["body"]));
    properties.insert("path".into(), text(&comment["path"]));
    properties.insert("line".into(), number(&comment["line"]));
    properties.insert("startLine".into(), number(&comment["start_line"]));
    properties.insert("side".into(), text(&comment["side"]));
    properties.insert("commitId".into(), text(&comment["commit_id"]));
}

fn workflow_run_fields(properties: &mut Map<String, Value>, run: &Value) {
    properties.insert("workflow".into(), text(&run["name"]));
    properties.insert("workflowId".into(), number(&run["workflow_id"]));
    properties.insert("title".into(), text(&run["display_title"]));
    properties.insert("status".into(), text(&run["status"]));
    properties.insert("conclusion".into(), text(&run["conclusion"]));
    properties.insert("branch".into(), text(&run["head_branch"]));
    properties.insert("headSha".into(), text(&run["head_sha"]));
    // Not `event`: on an event node that names the delivery's event.
    properties.insert("triggeringEvent".into(), text(&run["event"]));
    properties.insert("runNumber".into(), number(&run["run_number"]));
    properties.insert("runAttempt".into(), number(&run["run_attempt"]));
    properties.insert("actor".into(), login(&run["actor"]));
    properties.insert("actorId".into(), number(&run["actor"]["id"]));
    properties.insert(
        "pullRequests".into(),
        Value::Array(
            run["pull_requests"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pull| pull["number"].as_u64().map(Value::from))
                .collect(),
        ),
    );
}

fn release_fields(properties: &mut Map<String, Value>, release: &Value) {
    properties.insert("tag".into(), text(&release["tag_name"]));
    properties.insert("name".into(), text(&release["name"]));
    properties.insert("draft".into(), Value::Bool(release["draft"] == true));
    properties.insert(
        "prerelease".into(),
        Value::Bool(release["prerelease"] == true),
    );
    properties.insert("targetCommitish".into(), text(&release["target_commitish"]));
    properties.insert("author".into(), login(&release["author"]));
    properties.insert("authorId".into(), number(&release["author"]["id"]));
    properties.insert("publishedAt".into(), text(&release["published_at"]));
}

/// A repository's node, its `OWNED_BY` relation and its owner's node, from
/// a REST repository object. `None` for a malformed one.
pub fn repository(repository: &Value) -> Option<ObjectRead> {
    let reference = RepositoryRef::from_json(repository)?;
    let id = reference.id;
    let node = ObjectKind::Repository.element_id(id);
    let mut properties = object_properties(&reference, repository);
    properties.insert("name".into(), text(&repository["name"]));
    properties.insert("description".into(), text(&repository["description"]));
    properties.insert("private".into(), boolean(&repository["private"]));
    properties.insert("visibility".into(), text(&repository["visibility"]));
    properties.insert("archived".into(), boolean(&repository["archived"]));
    properties.insert("fork".into(), boolean(&repository["fork"]));
    properties.insert("defaultBranch".into(), text(&repository["default_branch"]));
    properties.insert(
        "topics".into(),
        Value::Array(
            repository["topics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|topic| topic.is_string())
                .cloned()
                .collect(),
        ),
    );
    properties.insert("ownerType".into(), text(&repository["owner"]["type"]));
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::REPOSITORY],
        properties,
    ));
    if let Some(owner) = owner_node(&repository["owner"]) {
        elements.own(GraphElement::relation(
            ids::owned_by(id),
            label::OWNED_BY,
            node,
            owner.id.clone(),
        ));
        elements.share(owner);
    }
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::Repository.prefix().into(),
        id,
        repository: reference,
        number: None,
        open: true,
        head_sha: None,
    }))
}

/// An issue's node, with what it names. `None` for a malformed issue or one
/// that is a pull request (which has its own node).
pub fn issue(repository: &RepositoryRef, issue: &Value) -> Option<ObjectRead> {
    if !issue["pull_request"].is_null() {
        return None;
    }
    let id = issue["id"].as_u64()?;
    let number = issue["number"].as_u64()?;
    let node = ObjectKind::Issue.element_id(id);
    let mut properties = object_properties(repository, issue);
    issue_fields(&mut properties, issue);
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::ISSUE],
        properties,
    ));
    elements.work_item(&node, repository, issue);
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::Issue.prefix().into(),
        id,
        repository: repository.clone(),
        number: Some(number),
        open: issue["state"] == "open",
        head_sha: None,
    }))
}

/// A pull request's node with its reviews and the checks of its head commit,
/// and what it names: `reviews` from its reviews list, `runs` from its head's
/// check runs and `statuses` from its head's combined status. `None` for a
/// malformed one.
pub fn pull_request(
    repository: &RepositoryRef,
    pull: &Value,
    reviews: &[Value],
    runs: &[Value],
    statuses: &[Value],
) -> Option<ObjectRead> {
    let id = pull["id"].as_u64()?;
    let number = pull["number"].as_u64()?;
    let node_id = ObjectKind::PullRequest.element_id(id);
    let head_sha = pull["head"]["sha"].as_str().map(str::to_owned);
    let mut properties = object_properties(repository, pull);
    pull_request_fields(&mut properties, pull);
    // Only the head's checks: a run on another commit says nothing of this head.
    let runs: Vec<&Value> = runs
        .iter()
        .filter(|run| head_sha.is_none() || run["head_sha"].as_str() == head_sha.as_deref())
        .collect();
    let head_runs: Vec<Value> = runs.iter().map(|run| (*run).clone()).collect();
    let checks = check_summary(&head_runs, statuses);
    properties.insert("checks".into(), checks.status.into());
    properties.insert(
        "failedChecks".into(),
        Value::Array(checks.failed.iter().cloned().map(Value::from).collect()),
    );
    let decision = review_summary(reviews);
    properties.insert("reviewDecision".into(), decision.decision.into());
    properties.insert("approvals".into(), decision.approvals.into());
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node_id.clone(),
        &[label::PULL_REQUEST],
        properties,
    ));
    for review in reviews {
        // A pending review is visible only to its author and changes nothing.
        let Some(review_id) = review["id"].as_u64() else {
            continue;
        };
        if review["state"] == "PENDING" {
            continue;
        }
        let mut properties = object_properties(repository, review);
        review_fields(&mut properties, review, number, id);
        let review_node = ObjectKind::PullRequestReview.element_id(review_id);
        elements.own(GraphElement::node(
            review_node.clone(),
            &[label::PULL_REQUEST_REVIEW],
            properties,
        ));
        elements.own(GraphElement::relation(
            ids::reviews(review_id),
            label::REVIEWS,
            review_node.clone(),
            node_id.clone(),
        ));
        elements.user(
            ids::authored_by(&review_node),
            label::AUTHORED_BY,
            &review_node,
            &review["user"],
        );
    }
    for run in runs {
        let Some(run_id) = run["id"].as_u64() else {
            continue;
        };
        let run_node = ObjectKind::CheckRun.element_id(run_id);
        elements.own(GraphElement::node(
            run_node.clone(),
            &[label::CHECK_RUN],
            check_run_properties(repository, run),
        ));
        elements.own(GraphElement::relation(
            ids::checks(run_id, id),
            label::CHECKS,
            run_node.clone(),
            node_id.clone(),
        ));
        if let Some(sha) = run["head_sha"].as_str() {
            elements.commit(
                ids::ran_on(&run_node),
                label::RAN_ON,
                &run_node,
                repository,
                sha,
            );
        }
    }
    elements.work_item(&node_id, repository, pull);
    for reviewer in pull["requested_reviewers"].as_array().into_iter().flatten() {
        if let Some(user) = reviewer["id"].as_u64() {
            elements.user(
                ids::requests_review_from(id, user),
                label::REQUESTS_REVIEW_FROM,
                &node_id,
                reviewer,
            );
        }
    }
    if let Some(sha) = &head_sha {
        elements.commit(
            ids::has_head(id),
            label::HAS_HEAD,
            &node_id,
            repository,
            sha,
        );
    }
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::PullRequest.prefix().into(),
        id,
        repository: repository.clone(),
        number: Some(number),
        open: pull["state"] == "open",
        head_sha,
    }))
}

fn check_run_properties(repository: &RepositoryRef, run: &Value) -> Map<String, Value> {
    let mut properties = Map::new();
    properties.insert("id".into(), number(&run["id"]));
    properties.insert("nodeId".into(), text(&run["node_id"]));
    repository.insert(&mut properties);
    properties.insert("url".into(), text(&run["html_url"]));
    properties.insert("createdAt".into(), Value::Null);
    properties.insert("updatedAt".into(), Value::Null);
    properties.insert("name".into(), text(&run["name"]));
    properties.insert("status".into(), text(&run["status"]));
    properties.insert("conclusion".into(), text(&run["conclusion"]));
    properties.insert("headSha".into(), text(&run["head_sha"]));
    properties.insert("app".into(), text(&run["app"]["slug"]));
    properties.insert("startedAt".into(), text(&run["started_at"]));
    properties.insert("completedAt".into(), text(&run["completed_at"]));
    properties
}

/// The number of the issue or pull request a REST comment belongs to (from
/// its `issue_url`), and whether it is a pull request (from its web URL).
pub fn comment_parent(comment: &Value) -> Option<(u64, bool)> {
    let number = comment["issue_url"]
        .as_str()?
        .rsplit('/')
        .next()?
        .parse()
        .ok()?;
    let pull_request = comment["html_url"]
        .as_str()
        .and_then(|url| url::Url::parse(url).ok())
        .and_then(|url| {
            let mut segments = url.path_segments()?.rev();
            let parent_number = segments.next()?.parse::<u64>().ok()?;
            Some(segments.next()? == "pull" && parent_number == number)
        })
        .unwrap_or(false);
    Some((number, pull_request))
}

/// The number of the pull request a review comment belongs to (from its
/// `pull_request_url`).
pub fn review_comment_parent(comment: &Value) -> Option<u64> {
    comment["pull_request_url"]
        .as_str()?
        .rsplit('/')
        .next()?
        .parse()
        .ok()
}

/// A comment's node and its author, on issue or pull request `number`.
/// `None` for a malformed one. Its `COMMENTS_ON` relation is the store's to
/// make, once it holds the issue or pull request.
pub fn issue_comment(
    repository: &RepositoryRef,
    comment: &Value,
    number: u64,
    pull_request: bool,
) -> Option<ObjectRead> {
    let id = comment["id"].as_u64()?;
    let node = ObjectKind::IssueComment.element_id(id);
    let mut properties = object_properties(repository, comment);
    comment_fields(&mut properties, comment, number, pull_request);
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::ISSUE_COMMENT],
        properties,
    ));
    elements.user(
        ids::authored_by(&node),
        label::AUTHORED_BY,
        &node,
        &comment["user"],
    );
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::IssueComment.prefix().into(),
        id,
        repository: repository.clone(),
        number: Some(number),
        open: true,
        head_sha: None,
    }))
}

/// A review comment's node, its review, the comment it replies to and its
/// author. `None` for a malformed one. Its `COMMENTS_ON` relation is the
/// store's to make, once it holds the pull request.
pub fn review_comment(repository: &RepositoryRef, comment: &Value) -> Option<ObjectRead> {
    let id = comment["id"].as_u64()?;
    let number = review_comment_parent(comment)?;
    let node = ObjectKind::PullRequestReviewComment.element_id(id);
    let mut properties = object_properties(repository, comment);
    review_comment_fields(&mut properties, comment, number);
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::PULL_REQUEST_REVIEW_COMMENT],
        properties,
    ));
    if let Some(review) = comment["pull_request_review_id"].as_u64() {
        elements.own(GraphElement::relation(
            ids::in_review(id),
            label::IN_REVIEW,
            node.clone(),
            ObjectKind::PullRequestReview.element_id(review),
        ));
    }
    if let Some(reply) = comment["in_reply_to_id"].as_u64() {
        elements.own(GraphElement::relation(
            ids::replies_to(id),
            label::REPLIES_TO,
            node.clone(),
            ObjectKind::PullRequestReviewComment.element_id(reply),
        ));
    }
    elements.user(
        ids::authored_by(&node),
        label::AUTHORED_BY,
        &node,
        &comment["user"],
    );
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::PullRequestReviewComment.prefix().into(),
        id,
        repository: repository.clone(),
        number: Some(number),
        open: true,
        head_sha: None,
    }))
}

/// A workflow run's node, its head commit and who triggered it. `None` for
/// a malformed one.
pub fn workflow_run(repository: &RepositoryRef, run: &Value) -> Option<ObjectRead> {
    let id = run["id"].as_u64()?;
    let node = ObjectKind::WorkflowRun.element_id(id);
    let mut properties = object_properties(repository, run);
    workflow_run_fields(&mut properties, run);
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::WORKFLOW_RUN],
        properties,
    ));
    elements.in_repository(&node, repository);
    elements.user(
        ids::triggered_by(id),
        label::TRIGGERED_BY,
        &node,
        &run["actor"],
    );
    if let Some(sha) = run["head_sha"].as_str() {
        elements.commit(ids::ran_on(&node), label::RAN_ON, &node, repository, sha);
    }
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::WorkflowRun.prefix().into(),
        id,
        repository: repository.clone(),
        number: None,
        open: run["status"] != "completed",
        head_sha: run["head_sha"].as_str().map(str::to_owned),
    }))
}

/// A release's node, its author and, with `target_sha` (the commit its tag
/// points to; `None` for a draft), that commit. `None` for a malformed one.
pub fn release(
    repository: &RepositoryRef,
    release: &Value,
    target_sha: Option<&str>,
) -> Option<ObjectRead> {
    let id = release["id"].as_u64()?;
    let node = ObjectKind::Release.element_id(id);
    let mut properties = object_properties(repository, release);
    release_fields(&mut properties, release);
    properties.insert(
        "targetSha".into(),
        target_sha.map_or(Value::Null, Value::from),
    );
    let mut elements = Elements::default();
    elements.own(GraphElement::node(
        node.clone(),
        &[label::RELEASE],
        properties,
    ));
    elements.in_repository(&node, repository);
    elements.user(
        ids::authored_by(&node),
        label::AUTHORED_BY,
        &node,
        &release["author"],
    );
    if let Some(sha) = target_sha {
        elements.commit(ids::targets(id), label::TARGETS, &node, repository, sha);
    }
    Some(elements.read(ObjectFacts {
        kind: ObjectKind::Release.prefix().into(),
        id,
        repository: repository.clone(),
        number: None,
        open: true,
        head_sha: None,
    }))
}

/// A milestone's node, which its issues and pull requests share. `None` for
/// a malformed one.
pub fn milestone(repository: &RepositoryRef, milestone: &Value) -> Option<ObjectRead> {
    let node = milestone_node(repository, milestone)?;
    Some(ObjectRead {
        facts: ObjectFacts {
            kind: ObjectKind::Milestone.prefix().into(),
            id: milestone["id"].as_u64()?,
            repository: repository.clone(),
            number: milestone["number"].as_u64(),
            open: milestone["state"] == "open",
            head_sha: None,
        },
        elements: Vec::new(),
        shared: vec![node],
    })
}

/// The `CLOSES` relations from pull request `pull_request` to the issues it
/// closes (GitHub IDs).
pub fn closes(pull_request: u64, issues: &[u64]) -> Vec<GraphElement> {
    let from = ObjectKind::PullRequest.element_id(pull_request);
    issues
        .iter()
        .map(|issue| {
            GraphElement::relation(
                ids::closes(pull_request, *issue),
                label::CLOSES,
                from.clone(),
                ObjectKind::Issue.element_id(*issue),
            )
        })
        .collect()
}

/// The `SUB_ISSUE_OF` relation from sub-issue `issue` to its parent
/// `parent` (GitHub IDs).
pub fn sub_issue_of(issue: u64, parent: u64) -> GraphElement {
    GraphElement::relation(
        ids::sub_issue_of(issue),
        label::SUB_ISSUE_OF,
        ObjectKind::Issue.element_id(issue),
        ObjectKind::Issue.element_id(parent),
    )
}

/// A webhook delivery: its event, ID, payload, and when GitHub first
/// delivered it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delivery {
    /// The delivery's GUID (`X-GitHub-Delivery`).
    pub id: String,
    /// The event (`X-GitHub-Event`).
    pub event: String,
    /// When GitHub first delivered it, RFC 3339.
    pub delivered_at: String,
    /// The payload.
    pub payload: Value,
}

impl Delivery {
    /// The repository the delivery is about, if it names one.
    pub fn repository(&self) -> Option<RepositoryRef> {
        RepositoryRef::from_json(&self.payload["repository"])
    }

    /// The installation that sent it, for a GitHub App.
    pub fn installation(&self) -> Option<u64> {
        self.payload["installation"]["id"].as_u64()
    }
}

/// What a delivery says to read again, from GitHub's current state.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum Refresh {
    /// An issue, by number.
    Issue {
        /// The repository.
        repository: String,
        /// The issue's number.
        number: u64,
    },
    /// A pull request, by number, with its reviews and checks.
    PullRequest {
        /// The repository.
        repository: String,
        /// The pull request's number.
        number: u64,
    },
    /// A comment, by ID.
    IssueComment {
        /// The repository.
        repository: String,
        /// The comment's ID.
        id: u64,
    },
    /// A workflow run, by ID.
    WorkflowRun {
        /// The repository.
        repository: String,
        /// The run's ID.
        id: u64,
    },
    /// The open pull requests whose head is a commit.
    Head {
        /// The repository.
        repository: String,
        /// The commit.
        sha: String,
    },
    /// The repository and its owner.
    Repository {
        /// The repository.
        repository: String,
    },
    /// A review comment, by ID.
    ReviewComment {
        /// The repository.
        repository: String,
        /// The comment's ID.
        id: u64,
    },
    /// A release, by ID, and the commit its tag points to.
    Release {
        /// The repository.
        repository: String,
        /// The release's ID.
        id: u64,
    },
    /// A milestone, by number.
    Milestone {
        /// The repository.
        repository: String,
        /// The milestone's number.
        number: u64,
        /// The milestone's ID.
        id: u64,
    },
    /// The issues a pull request closes, by its number.
    ClosingIssues {
        /// The repository.
        repository: String,
        /// The pull request's number.
        number: u64,
    },
    /// An issue's parent, by the issue's number, in its own repository.
    Parent {
        /// The issue's repository.
        repository: String,
        /// That repository's ID.
        repository_id: u64,
        /// The issue's number.
        number: u64,
        /// The issue's ID.
        id: u64,
    },
}

impl Refresh {
    /// The repository to read in.
    pub fn repository(&self) -> &str {
        match self {
            Self::Issue { repository, .. }
            | Self::PullRequest { repository, .. }
            | Self::IssueComment { repository, .. }
            | Self::WorkflowRun { repository, .. }
            | Self::Head { repository, .. }
            | Self::Repository { repository }
            | Self::ReviewComment { repository, .. }
            | Self::Release { repository, .. }
            | Self::Milestone { repository, .. }
            | Self::ClosingIssues { repository, .. }
            | Self::Parent { repository, .. } => repository,
        }
    }

    /// The repository to read in when it is not the delivery's: a
    /// sub-issue's, which can be in another repository than its parent.
    pub fn own_repository(&self) -> Option<RepositoryRef> {
        match self {
            Self::Parent {
                repository,
                repository_id,
                ..
            } => Some(RepositoryRef {
                id: *repository_id,
                full_name: repository.clone(),
            }),
            _ => None,
        }
    }
}

/// What delivery `event` with `payload` says to read again now. A pull
/// request, review or check is a signal to read the object's current state,
/// never a state to apply, so a late or repeated delivery cannot move it
/// backwards.
pub fn refreshes(event: &str, payload: &Value) -> Vec<Refresh> {
    let Some(repository) = payload["repository"]["full_name"].as_str() else {
        return Vec::new();
    };
    let repository = repository.to_owned();
    let head = |sha: &Value| {
        sha.as_str().map(|sha| Refresh::Head {
            repository: repository.clone(),
            sha: sha.to_owned(),
        })
    };
    match event {
        "issues" => payload["issue"]["number"]
            .as_u64()
            .map(|number| Refresh::Issue {
                repository: repository.clone(),
                number,
            })
            .into_iter()
            .collect(),
        "issue_comment" => payload["comment"]["id"]
            .as_u64()
            .map(|id| Refresh::IssueComment {
                repository: repository.clone(),
                id,
            })
            .into_iter()
            .collect(),
        "pull_request" => payload["pull_request"]["number"]
            .as_u64()
            .into_iter()
            .flat_map(|number| {
                [
                    Refresh::PullRequest {
                        repository: repository.clone(),
                        number,
                    },
                    Refresh::ClosingIssues {
                        repository: repository.clone(),
                        number,
                    },
                ]
            })
            .collect(),
        "pull_request_review" => payload["pull_request"]["number"]
            .as_u64()
            .map(|number| Refresh::PullRequest {
                repository: repository.clone(),
                number,
            })
            .into_iter()
            .collect(),
        "pull_request_review_comment" => payload["comment"]["id"]
            .as_u64()
            .map(|id| Refresh::ReviewComment {
                repository: repository.clone(),
                id,
            })
            .into_iter()
            .collect(),
        "check_run" => head(&payload["check_run"]["head_sha"])
            .into_iter()
            .collect(),
        "check_suite" => head(&payload["check_suite"]["head_sha"])
            .into_iter()
            .collect(),
        "status" => head(&payload["sha"]).into_iter().collect(),
        "workflow_run" => payload["workflow_run"]["id"]
            .as_u64()
            .map(|id| Refresh::WorkflowRun {
                repository: repository.clone(),
                id,
            })
            .into_iter()
            .chain(head(&payload["workflow_run"]["head_sha"]))
            .collect(),
        "release" => payload["release"]["id"]
            .as_u64()
            .map(|id| Refresh::Release {
                repository: repository.clone(),
                id,
            })
            .into_iter()
            .collect(),
        "milestone" => {
            let milestone = &payload["milestone"];
            match (milestone["number"].as_u64(), milestone["id"].as_u64()) {
                (Some(number), Some(id)) => vec![Refresh::Milestone {
                    repository: repository.clone(),
                    number,
                    id,
                }],
                _ => Vec::new(),
            }
        }
        "sub_issues" => {
            let issue = &payload["sub_issue"];
            let own =
                RepositoryRef::from_json(&payload["sub_issue_repo"]).unwrap_or(RepositoryRef {
                    id: payload["repository"]["id"].as_u64().unwrap_or_default(),
                    full_name: repository.clone(),
                });
            match (issue["number"].as_u64(), issue["id"].as_u64()) {
                (Some(number), Some(id)) => vec![Refresh::Parent {
                    repository: own.full_name,
                    repository_id: own.id,
                    number,
                    id,
                }],
                _ => Vec::new(),
            }
        }
        "repository" => vec![Refresh::Repository {
            repository: repository.clone(),
        }],
        _ => Vec::new(),
    }
}

/// What delivery `event` with `payload` says to read again
/// [`LATER_REFRESH`] from now: a pull request's closing references after it
/// is opened or edited, which GitHub can attach a moment late.
pub fn later_refreshes(event: &str, payload: &Value) -> Vec<Refresh> {
    let opened_or_edited = matches!(payload["action"].as_str(), Some("opened" | "edited"));
    match (
        event,
        opened_or_edited,
        payload["repository"]["full_name"].as_str(),
        payload["pull_request"]["number"].as_u64(),
    ) {
        ("pull_request", true, Some(repository), Some(number)) => vec![Refresh::ClosingIssues {
            repository: repository.to_owned(),
            number,
        }],
        _ => Vec::new(),
    }
}

/// A delivery's event node and its `ABOUT` relation, and the shared nodes
/// they name (a push's commit).
#[derive(Clone, Debug, PartialEq)]
pub struct EventRead {
    /// The event node, then its `ABOUT` relation.
    pub elements: Vec<GraphElement>,
    /// The commit a push pushed, with its `IN_REPOSITORY` relation.
    pub shared: Vec<GraphElement>,
}

/// Whether `sha` names a commit: a push that deletes a ref has all zeros.
fn names_commit(sha: &str) -> bool {
    !sha.is_empty() && sha.bytes().any(|byte| byte != b'0')
}

/// A delivery's event node and its `ABOUT` relation. `None` for an event
/// without event nodes, or a payload without a repository.
pub fn event(delivery: &Delivery) -> Option<EventRead> {
    let event_label = ids::event_label(&delivery.event)?;
    let payload = &delivery.payload;
    let repository = delivery.repository()?;
    let mut properties = Map::new();
    properties.insert("delivery".into(), delivery.id.clone().into());
    properties.insert("event".into(), delivery.event.clone().into());
    properties.insert("action".into(), text(&payload["action"]));
    properties.insert("deliveredAt".into(), delivery.delivered_at.clone().into());
    properties.insert("sender".into(), login(&payload["sender"]));
    properties.insert("senderId".into(), number(&payload["sender"]["id"]));
    properties.insert(
        "installationId".into(),
        number(&payload["installation"]["id"]),
    );
    repository.insert(&mut properties);
    let action = payload["action"].as_str().unwrap_or_default();
    let mut shared = Vec::new();
    let about = match delivery.event.as_str() {
        "pull_request" => {
            let pull = &payload["pull_request"];
            pull_request_fields(&mut properties, pull);
            insert_object_times(&mut properties, pull);
            object(&mut properties, ObjectKind::PullRequest, &pull["id"])
        }
        "issues" => {
            let issue = &payload["issue"];
            issue_fields(&mut properties, issue);
            insert_object_times(&mut properties, issue);
            object(&mut properties, ObjectKind::Issue, &issue["id"])
        }
        "issue_comment" => {
            let comment = &payload["comment"];
            let issue = &payload["issue"];
            comment_fields(
                &mut properties,
                comment,
                issue["number"].as_u64().unwrap_or_default(),
                !issue["pull_request"].is_null(),
            );
            properties.insert("title".into(), text(&issue["title"]));
            insert_object_times(&mut properties, comment);
            object(&mut properties, ObjectKind::IssueComment, &comment["id"])
        }
        "pull_request_review" => {
            let review = &payload["review"];
            let pull = &payload["pull_request"];
            review_fields(
                &mut properties,
                review,
                pull["number"].as_u64().unwrap_or_default(),
                pull["id"].as_u64().unwrap_or_default(),
            );
            insert_object_times(&mut properties, review);
            object(
                &mut properties,
                ObjectKind::PullRequestReview,
                &review["id"],
            )
        }
        "pull_request_review_comment" => {
            let comment = &payload["comment"];
            let pull = &payload["pull_request"];
            review_comment_fields(
                &mut properties,
                comment,
                pull["number"].as_u64().unwrap_or_default(),
            );
            properties.insert("title".into(), text(&pull["title"]));
            insert_object_times(&mut properties, comment);
            object(
                &mut properties,
                ObjectKind::PullRequestReviewComment,
                &comment["id"],
            )
        }
        "workflow_run" => {
            let run = &payload["workflow_run"];
            workflow_run_fields(&mut properties, run);
            insert_object_times(&mut properties, run);
            object(&mut properties, ObjectKind::WorkflowRun, &run["id"])
        }
        "release" => {
            let release = &payload["release"];
            release_fields(&mut properties, release);
            insert_object_times(&mut properties, release);
            object(&mut properties, ObjectKind::Release, &release["id"])
        }
        "sub_issues" => {
            let issue = &payload["sub_issue"];
            let parent = &payload["parent_issue"];
            issue_fields(&mut properties, issue);
            insert_object_times(&mut properties, issue);
            let own = payload["sub_issue_repo"]["full_name"]
                .as_str()
                .unwrap_or(repository.full_name.as_str());
            properties.insert("subIssueRepository".into(), own.into());
            properties.insert("parentNumber".into(), number(&parent["number"]));
            properties.insert("parentId".into(), number(&parent["id"]));
            properties.insert(
                "parentRepository".into(),
                text(&payload["parent_issue_repo"]["full_name"]),
            );
            object(&mut properties, ObjectKind::Issue, &issue["id"])
        }
        _ => {
            properties.insert("ref".into(), text(&payload["ref"]));
            properties.insert("before".into(), text(&payload["before"]));
            properties.insert("after".into(), text(&payload["after"]));
            let pusher = payload["pusher"]["name"]
                .as_str()
                .map_or_else(|| login(&payload["sender"]), Value::from);
            properties.insert("pusher".into(), pusher);
            properties.insert("url".into(), text(&payload["compare"]));
            properties.insert("created".into(), boolean(&payload["created"]));
            properties.insert("deleted".into(), boolean(&payload["deleted"]));
            properties.insert("forced".into(), boolean(&payload["forced"]));
            properties.insert(
                "commits".into(),
                payload["commits"]
                    .as_array()
                    .map_or(Value::Null, |commits| commits.len().into()),
            );
            properties.insert("objectId".into(), Value::Null);
            match payload["after"].as_str() {
                Some(sha) if payload["deleted"] != true && names_commit(sha) => {
                    let elements = commit_elements(&repository, sha);
                    let commit = elements[0].id.clone();
                    shared.extend(elements);
                    Some(commit)
                }
                _ => None,
            }
        }
    };
    match action {
        "labeled" | "unlabeled" => {
            properties.insert("label".into(), text(&payload["label"]["name"]));
        }
        "assigned" | "unassigned" => {
            properties.insert("assignee".into(), login(&payload["assignee"]));
            properties.insert("assigneeId".into(), number(&payload["assignee"]["id"]));
        }
        "review_requested" | "review_request_removed" => {
            properties.insert(
                "requestedReviewer".into(),
                login(&payload["requested_reviewer"]),
            );
            properties.insert(
                "requestedTeam".into(),
                text(&payload["requested_team"]["slug"]),
            );
        }
        _ => {}
    }
    let node_id = ids::event(&delivery.id);
    let mut elements = vec![GraphElement::node(
        node_id.clone(),
        &[label::GITHUB_EVENT, event_label],
        properties,
    )];
    if let Some(about) = about {
        elements.push(GraphElement::relation(
            ids::about(&delivery.id),
            label::ABOUT,
            node_id,
            about,
        ));
    }
    Some(EventRead { elements, shared })
}

/// The node an event is about, by its object's kind and payload `id`, whose
/// GitHub ID becomes the event's `objectId`. A payload without the ID names
/// none.
fn object(properties: &mut Map<String, Value>, kind: ObjectKind, id: &Value) -> Option<String> {
    properties.insert("objectId".into(), number(id));
    id.as_u64().map(|id| kind.element_id(id))
}

fn insert_object_times(properties: &mut Map<String, Value>, object: &Value) {
    properties.insert("url".into(), text(&object["html_url"]));
    properties.insert("nodeId".into(), text(&object["node_id"]));
    properties.insert("createdAt".into(), text(&object["created_at"]));
    properties.insert("updatedAt".into(), text(&object["updated_at"]));
}

/// The elements of `read` by element ID.
pub fn by_id(elements: &[GraphElement]) -> BTreeMap<&str, &GraphElement> {
    elements
        .iter()
        .map(|element| (element.id.as_str(), element))
        .collect()
}

#[cfg(test)]
mod tests;
