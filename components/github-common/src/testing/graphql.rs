// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The fake's GraphQL endpoint: the operations the reader runs
//! ([`crate::reader::queries`]), told apart by their names. IDs are
//! `fullDatabaseId`s, the REST ID as a string, as GitHub gives them. An
//! installation token restricted to repositories reads only theirs: another
//! repository is not found, and its issues and pull requests are left out
//! of the answers, as GitHub returns only the nodes a token can read.

use super::{access, ok, shows, unauthorized, Access, Answer, Fake, Repo};
use serde_json::{json, Value};

/// The page sizes of the paged operations, as their documents ask.
const PULL_REQUESTS_PER_PAGE: usize = 50;
const ISSUES_PER_PAGE: usize = 100;

/// The words that make a pull request close the issue they name.
const CLOSING_KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// GitHub's answer to GraphQL request `body`.
pub(super) fn answer(fake: &Fake, body: &Value, bearer: &str) -> Answer {
    let variables = &body["variables"];
    let (Some(owner), Some(name)) = (variables["owner"].as_str(), variables["name"].as_str())
    else {
        return ok(json!({"errors": [{"message": "fake GitHub: owner and name are required"}]}));
    };
    let repository = format!("{owner}/{name}").to_ascii_lowercase();
    let readable = match access(fake, bearer, &repository) {
        Access::Read => true,
        Access::Hidden => false,
        Access::Refused => return unauthorized(),
    };
    let Some(repo) = fake.repos.get(&repository).filter(|_| readable) else {
        return ok(json!({
            "data": {"repository": null},
            "errors": [{"type": "NOT_FOUND", "path": ["repository"],
                "message": format!("Could not resolve to a Repository with the name '{owner}/{name}'.")}],
        }));
    };
    let operation = body["operationName"].as_str().unwrap_or_default();
    let data = match operation {
        "ClosingIssues" => {
            let number = variables["number"].as_u64().unwrap_or_default();
            match repo.pulls.get(&number) {
                Some(pull) => {
                    json!({"repository": {"pullRequest": closing(fake, &repository, pull, bearer, variables, 100)}})
                }
                None => {
                    return ok(json!({
                        "data": {"repository": {"pullRequest": null}},
                        "errors": [{"type": "NOT_FOUND", "path": ["repository", "pullRequest"],
                            "message": format!("Could not resolve to a PullRequest with the number of {number}.")}],
                    }))
                }
            }
        }
        "OpenPullRequestLinks" => {
            let open: Vec<&Value> = repo
                .pulls
                .values()
                .filter(|pull| pull["state"] == "open")
                .collect();
            let (nodes, page_info) = page(&open, variables, PULL_REQUESTS_PER_PAGE, |pull| {
                let number = pull["number"].as_u64().unwrap_or_default();
                let threads = repo
                    .review_comments
                    .values()
                    .filter(|comment| {
                        crate::model::review_comment_parent(comment) == Some(number)
                            && comment["in_reply_to_id"].is_null()
                    })
                    .count();
                let mut node = closing(fake, &repository, pull, bearer, &json!({}), 25);
                node["number"] = number.into();
                node["reviewThreads"] = json!({"totalCount": threads});
                node
            });
            json!({"repository": {"pullRequests": {"nodes": nodes, "pageInfo": page_info}}})
        }
        "OpenIssueParents" => {
            let open: Vec<&Value> = repo
                .issues
                .values()
                .filter(|issue| issue["state"] == "open")
                .collect();
            let (nodes, page_info) = page(&open, variables, ISSUES_PER_PAGE, |issue| {
                let number = issue["number"].as_u64().unwrap_or_default();
                let parent = repo
                    .parents
                    .get(&number)
                    .filter(|(parent_repository, _)| shows(fake, bearer, parent_repository))
                    .and_then(|(parent_repository, parent)| {
                        fake.repos.get(parent_repository)?.issues.get(parent)
                    })
                    .map_or(Value::Null, |parent| json!({"fullDatabaseId": id(parent)}));
                json!({"number": number, "fullDatabaseId": id(issue), "parent": parent})
            });
            json!({"repository": {"issues": {"nodes": nodes, "pageInfo": page_info}}})
        }
        "ReleaseCommit" => {
            let tag = variables["tag"].as_str().unwrap_or_default();
            let release = repo
                .releases
                .values()
                .find(|release| release["tag_name"] == tag)
                .map_or(Value::Null, |release| {
                    let commit = if release["draft"] == true {
                        Value::Null
                    } else {
                        json!({"oid": release["target_commitish"]})
                    };
                    json!({"tagCommit": commit})
                });
            json!({"repository": {"release": release}})
        }
        other => {
            return ok(json!({"errors": [{
                "message": format!("fake GitHub: no GraphQL operation {other:?}"),
            }]}))
        }
    };
    ok(json!({"data": data}))
}

/// An object's `fullDatabaseId`.
fn id(object: &Value) -> Value {
    object["id"]
        .as_u64()
        .map_or(Value::Null, |id| id.to_string().into())
}

/// A GraphQL pull request with its `fullDatabaseId` and
/// `closingIssuesReferences`: the issues it closes that `bearer` can read.
fn closing(
    fake: &Fake,
    repository: &str,
    pull: &Value,
    bearer: &str,
    variables: &Value,
    size: usize,
) -> Value {
    let number = pull["number"].as_u64().unwrap_or_default();
    let nodes: Vec<Value> = shown_closing_issues(fake, repository, number, |target| {
        shows(fake, bearer, target)
    })
    .into_iter()
    .map(|issue| json!({"fullDatabaseId": issue.to_string()}))
    .collect();
    let items: Vec<&Value> = nodes.iter().collect();
    let (nodes, page_info) = page(&items, variables, size, Value::clone);
    json!({"fullDatabaseId": id(pull), "closingIssuesReferences": {"nodes": nodes, "pageInfo": page_info}})
}

/// The IDs of the issues pull request `number` of `repository` (lowercase
/// `owner/name`) closes: those linked to it, then those its description
/// names after a closing keyword (`Fixes #3`, `closes acme/widgets#4`).
pub(super) fn closing_issues(fake: &Fake, repository: &str, number: u64) -> Vec<u64> {
    shown_closing_issues(fake, repository, number, |_| true)
}

/// [`closing_issues`] in the repositories `shown` accepts (lowercase
/// `owner/name`).
fn shown_closing_issues(
    fake: &Fake,
    repository: &str,
    number: u64,
    shown: impl Fn(&str) -> bool,
) -> Vec<u64> {
    let Some(repo) = fake.repos.get(repository) else {
        return Vec::new();
    };
    let mut named: Vec<(String, u64)> = repo.links.get(&number).cloned().unwrap_or_default();
    if let Some(body) = repo
        .pulls
        .get(&number)
        .and_then(|pull| pull["body"].as_str())
    {
        let words: Vec<&str> = body.split_whitespace().collect();
        for pair in words.windows(2) {
            let keyword = pair[0].trim_end_matches(':').to_ascii_lowercase();
            if !CLOSING_KEYWORDS.contains(&keyword.as_str()) {
                continue;
            }
            let reference = pair[1].trim_end_matches(|c: char| ",.;)".contains(c));
            if let Some((target, issue)) = reference.split_once('#') {
                let target = if target.is_empty() {
                    repository.to_owned()
                } else {
                    target.to_ascii_lowercase()
                };
                if let Ok(issue) = issue.parse() {
                    named.push((target, issue));
                }
            }
        }
    }
    let mut ids = Vec::new();
    for (target, issue) in named.into_iter().filter(|(target, _)| shown(target)) {
        if let Some(id) = fake
            .repos
            .get(&target)
            .and_then(|repo: &Repo| repo.issues.get(&issue))
            .and_then(|issue| issue["id"].as_u64())
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// The page of `items` after `$cursor` (an opaque offset), as `nodes` and
/// `pageInfo`.
fn page(
    items: &[&Value],
    variables: &Value,
    size: usize,
    node: impl Fn(&Value) -> Value,
) -> (Vec<Value>, Value) {
    let start = variables["cursor"]
        .as_str()
        .and_then(|cursor| cursor.strip_prefix("offset:"))
        .and_then(|offset| offset.parse::<usize>().ok())
        .unwrap_or(0);
    let nodes: Vec<Value> = items
        .iter()
        .skip(start)
        .take(size)
        .map(|item| node(item))
        .collect();
    let end = start + nodes.len();
    let page_info = json!({
        "hasNextPage": end < items.len(),
        "endCursor": format!("offset:{end}"),
    });
    (nodes, page_info)
}
