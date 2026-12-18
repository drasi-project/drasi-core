// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    auth::{GitHubApp, StaticToken},
    rest::{GitHubClientOptions, DEFAULT_MAX_PAGES},
    testing::{app_key, FakeGitHub, User, APP_ID, TOKEN},
};
use std::sync::Arc;

const REPO: &str = "acme/widgets";

async fn setup() -> (FakeGitHub, Reader, RepositoryRef) {
    let fake = FakeGitHub::start().await;
    let id = fake.add_repository(REPO);
    let reader = reader_with_limit(&fake, DEFAULT_MAX_PAGES);
    let repository = RepositoryRef {
        id,
        full_name: REPO.into(),
    };
    (fake, reader, repository)
}

fn reader_with_limit(fake: &FakeGitHub, max_pages: usize) -> Reader {
    Reader::new(
        GitHubClient::new(
            GitHubClientOptions {
                max_pages,
                ..GitHubClientOptions::for_api(&fake.api_url()).unwrap()
            },
            Arc::new(StaticToken::new(TOKEN)),
        )
        .unwrap(),
    )
}

fn octocat() -> User {
    User::new(1, "octocat")
}

#[tokio::test]
async fn repositories_are_read_with_their_owners() {
    let (fake, reader, repository) = setup().await;
    let name = repository.name().unwrap();
    let read = reader.repository_read(&name).await.unwrap().unwrap();
    assert_eq!(
        read.facts.element_id(),
        format!("repository:{}", repository.id)
    );
    assert_eq!(read.shared[0].labels, vec!["Organization"]);
    fake.set_owner_type("acme", "User");
    let reads = reader
        .repository_reads(&RepositorySelector::Owner("acme".into()))
        .await
        .unwrap();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].shared[0].labels, vec!["User"]);
    assert_eq!(reads[0].elements[0].properties["defaultBranch"], "main");
}

#[tokio::test]
async fn closing_references_come_from_keywords_and_development_panel_links() {
    let (fake, reader, repository) = setup().await;
    let first = fake.open_issue(REPO, "First", &octocat());
    let second = fake.open_issue(REPO, "Second", &octocat());
    let pull = fake.open_pull_request(REPO, "Fix", &octocat(), "fix", "abc");
    let number = pull["number"].as_u64().unwrap();
    fake.change_pull_request(REPO, number, |pull| {
        pull["body"] = format!("Fixes #{}.", first["number"]).into();
    });
    let closing = reader
        .closing_issues(&repository, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closing.pull_request, pull["id"].as_u64().unwrap());
    assert_eq!(closing.issues, vec![first["id"].as_u64().unwrap()]);
    fake.link_issue(REPO, number, REPO, second["number"].as_u64().unwrap());
    let closing = reader
        .closing_issues(&repository, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closing.issues.len(), 2);
    assert!(reader
        .closing_issues(&repository, 999)
        .await
        .unwrap()
        .is_none());
    // A whole read gets every open pull request's links, with its review threads.
    let comment = fake.review_comment(REPO, number, &octocat(), "nit", "src/lib.rs", 3);
    fake.reply_to_review_comment(REPO, comment["id"].as_u64().unwrap(), &octocat(), "done");
    let links = reader.open_pull_request_links(&repository).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].number, number);
    assert_eq!(links[0].review_threads, 1);
    assert_eq!(links[0].closing.issues.len(), 2);
}

#[tokio::test]
async fn parents_are_read_one_at_a_time_or_for_every_open_issue() {
    let (fake, reader, repository) = setup().await;
    let epic = fake.open_issue(REPO, "Epic", &octocat());
    let part = fake.open_issue(REPO, "Part", &octocat());
    let (epic_number, part_number) = (
        epic["number"].as_u64().unwrap(),
        part["number"].as_u64().unwrap(),
    );
    assert_eq!(reader.parent(&repository, part_number).await.unwrap(), None);
    let fields = fake.add_sub_issue(REPO, epic_number, REPO, part_number);
    assert_eq!(fields["sub_issue"]["id"], part["id"]);
    assert_eq!(fields["parent_issue_repo"]["full_name"], REPO);
    assert_eq!(
        reader.parent(&repository, part_number).await.unwrap(),
        epic["id"].as_u64()
    );
    let parents = reader.open_issue_parents(&repository).await.unwrap();
    let part_parent = parents
        .iter()
        .find(|issue| issue.number == part_number)
        .unwrap();
    assert_eq!(part_parent.parent, epic["id"].as_u64());
    assert!(parents
        .iter()
        .find(|issue| issue.number == epic_number)
        .unwrap()
        .parent
        .is_none());
    fake.remove_sub_issue(REPO, epic_number, REPO, part_number);
    assert_eq!(reader.parent(&repository, part_number).await.unwrap(), None);
}

#[tokio::test]
async fn releases_milestones_and_comments_are_read() {
    let (fake, reader, repository) = setup().await;
    assert!(reader.latest_release(&repository).await.unwrap().is_none());
    let draft = fake.release(REPO, "v1.0.0", "One", "abc", true);
    let id = draft["id"].as_u64().unwrap();
    let read = reader.release(&repository, id).await.unwrap().unwrap();
    assert!(read.elements[0].properties["targetSha"].is_null());
    fake.change_release(REPO, id, |release| release["draft"] = false.into());
    let read = reader.latest_release(&repository).await.unwrap().unwrap();
    assert_eq!(read.elements[0].properties["targetSha"], "abc");
    assert_eq!(read.facts.element_id(), format!("release:{id}"));

    let milestone = fake.add_milestone(REPO, "v1", Some("2026-12-20T00:00:00Z"));
    let issue = fake.open_issue(REPO, "Planned", &octocat());
    let number = issue["number"].as_u64().unwrap();
    let issue = fake.set_milestone(REPO, number, milestone["number"].as_u64());
    assert_eq!(issue["milestone"]["open_issues"], 1);
    let milestones = reader.open_milestones(&repository).await.unwrap();
    assert_eq!(milestones.len(), 1);
    assert_eq!(milestones[0].shared[0].properties["openIssues"], 1);
    fake.change_milestone(REPO, 1, |milestone| milestone["state"] = "closed".into());
    assert!(reader
        .open_milestones(&repository)
        .await
        .unwrap()
        .is_empty());
    let read = reader.milestone(&repository, 1).await.unwrap().unwrap();
    assert!(!read.facts.open);

    fake.comment(REPO, number, &octocat(), "one");
    fake.comment(REPO, number, &octocat(), "two");
    let listing = reader.open_issue_listing(&repository).await.unwrap();
    assert_eq!(listing.issues.len(), 1);
    assert_eq!(listing.comments[&number], 2);
    let comments = reader.issue_comments(&repository, number).await.unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0].facts.number, Some(number));
    let pull = fake.open_pull_request(REPO, "Change", &octocat(), "change", "def");
    let pull_number = pull["number"].as_u64().unwrap();
    let comment = fake.review_comment(REPO, pull_number, &octocat(), "nit", "a.rs", 1);
    let review_comments = reader
        .review_comments(&repository, pull_number)
        .await
        .unwrap();
    assert_eq!(review_comments.len(), 1);
    let read = reader
        .review_comment(&repository, comment["id"].as_u64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.facts.number, Some(pull_number));
    assert_eq!(
        read.elements[1].to.as_deref(),
        Some(format!("pull_request_review:{}", comment["pull_request_review_id"]).as_str())
    );
    // Listing the open issues counts the pull request's comments too.
    fake.comment(REPO, pull_number, &octocat(), "conversation");
    let listing = reader.open_issue_listing(&repository).await.unwrap();
    assert_eq!(listing.comments[&pull_number], 1);
}

#[tokio::test]
async fn workflow_runs_and_reviews_change_in_place() {
    let (fake, reader, repository) = setup().await;
    let run = fake.workflow_run(REPO, None, "CI", "abc", "queued", None);
    let id = run["id"].as_u64().unwrap();
    fake.change_run(REPO, id, |run| {
        run["event"] = "workflow_dispatch".into();
        run["head_branch"] = "feature-x".into();
    })
    .unwrap();
    let completed = fake
        .change_run(REPO, id, |run| {
            run["status"] = "completed".into();
            run["conclusion"] = "success".into();
        })
        .unwrap();
    // The other fields stay as they were.
    assert_eq!(completed["created_at"], run["created_at"]);
    assert_eq!(completed["actor"], run["actor"]);
    let read = reader.workflow_run(&repository, id).await.unwrap().unwrap();
    let properties = &read.elements[0].properties;
    assert_eq!(properties["status"], "completed");
    assert_eq!(properties["conclusion"], "success");
    assert_eq!(properties["triggeringEvent"], "workflow_dispatch");
    assert_eq!(properties["branch"], "feature-x");
    assert!(!read.facts.open);
    assert!(fake.change_run(REPO, id + 1000, |_| {}).is_none());
    assert!(fake.change_run("acme/missing", id, |_| {}).is_none());

    let pull = fake.open_pull_request(REPO, "Change", &octocat(), "change", "abc");
    let number = pull["number"].as_u64().unwrap();
    let review = fake.review(REPO, number, &User::new(2, "reviewer"), "APPROVED");
    let review_id = review["id"].as_u64().unwrap();
    let changed = fake
        .change_review(REPO, number, review_id, |review| {
            review["body"] = "Looks good".into();
        })
        .unwrap();
    assert_eq!(changed["submitted_at"], review["submitted_at"]);
    assert_eq!(fake.reviews_of(REPO, number)[0]["body"], "Looks good");
    let read = reader
        .pull_request(&repository, number)
        .await
        .unwrap()
        .unwrap();
    assert!(read
        .elements
        .iter()
        .any(|element| element.properties.get("body") == Some(&"Looks good".into())));
    assert!(fake
        .change_review(REPO, number, review_id + 1000, |_| {})
        .is_none());
    assert!(fake
        .change_review(REPO, number + 1000, review_id, |_| {})
        .is_none());
}

#[tokio::test]
async fn statuses_beyond_the_first_page_contribute_to_pull_request_checks() {
    let (fake, reader, repository) = setup().await;
    let pull = fake.open_pull_request(REPO, "Change", &octocat(), "change", "abc");
    fake.status(REPO, "abc", "older-context", "failure");
    for index in 0..100 {
        fake.status(REPO, "abc", &format!("passing-{index}"), "success");
    }
    let read = reader
        .pull_request(&repository, pull["number"].as_u64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.elements[0].properties["checks"], "failed");
    assert_eq!(
        read.elements[0].properties["failedChecks"],
        json!(["older-context"])
    );
    assert_eq!(fake.count("GET", "commits/abc/statuses"), 2);

    let limited = reader_with_limit(&fake, 1);
    let error = limited.checks(&repository, "abc").await.unwrap_err();
    assert!(!error.transient && error.message.contains("longer than 1 pages"));
}

#[tokio::test]
async fn check_runs_and_statuses_with_the_same_name_both_count() {
    let (fake, reader, repository) = setup().await;
    let pull = fake.open_pull_request(REPO, "Change", &octocat(), "change", "abc");
    fake.check_run(REPO, "abc", "build", "completed", Some("success"));
    fake.status(REPO, "abc", "build", "failure");
    fake.status(REPO, "abc", "recovered", "failure");
    fake.status(REPO, "abc", "recovered", "success");
    let read = reader
        .pull_request(&repository, pull["number"].as_u64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.elements[0].properties["checks"], "failed");
    assert_eq!(
        read.elements[0].properties["failedChecks"],
        json!(["build"])
    );
}

#[tokio::test]
async fn missing_status_endpoints_fail_but_missing_head_shas_need_no_checks() {
    let (fake, reader, repository) = setup().await;
    fake.fail("GET", "commits/abc/statuses", 404, &[], 1);
    assert_eq!(
        reader.checks(&repository, "abc").await.unwrap_err().status,
        Some(404)
    );

    let pull = fake.open_pull_request(REPO, "Change", &octocat(), "change", "abc");
    let number = pull["number"].as_u64().unwrap();
    fake.change_pull_request(REPO, number, |pull| pull["head"]["sha"] = Value::Null);
    let before = fake.count("GET", "commits/");
    let read = reader
        .pull_request(&repository, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.elements[0].properties["checks"], "none");
    assert_eq!(fake.count("GET", "commits/"), before);
}

#[tokio::test]
async fn personal_wildcards_include_private_repositories_for_user_and_installation_tokens() {
    let (fake, reader, _) = setup().await;
    fake.set_owner_type("acme", "User");
    fake.add_repository("acme/private");
    fake.set_repository_private("acme/private", true);
    fake.add_repository("another/unrelated");
    let selector = RepositorySelector::Owner("ACME".into());
    let listed = reader.repositories(&selector).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|repo| repo.full_name == "acme/private"));
    let reads = reader.repository_reads(&selector).await.unwrap();
    assert_eq!(reads.len(), 2);
    assert!(reads
        .iter()
        .any(|read| read.elements[0].properties["private"] == true));
    assert_eq!(fake.count("GET", "user/repos"), 2);

    fake.with_app(&app_key());
    fake.install("acme", Some(&["acme/private"]));
    let options = GitHubClientOptions::for_api(&fake.api_url()).unwrap();
    let app = Arc::new(GitHubApp::new(&APP_ID.to_string(), &app_key(), options.clone()).unwrap());
    let reader = Reader::new(GitHubClient::new(options, app).unwrap());
    let listed = reader.repositories(&selector).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].full_name, "acme/private");
    assert_eq!(fake.count("GET", "installation/repositories"), 1);
}

#[tokio::test]
async fn personal_wildcards_page_accessible_repositories_and_refuse_partial_reads() {
    let (fake, reader, repository) = setup().await;
    fake.set_owner_type("acme", "User");
    for index in 0..101 {
        let name = format!("acme/private-{index}");
        fake.add_repository(&name);
        fake.set_repository_private(&name, true);
    }
    let selector = RepositorySelector::Owner("acme".into());
    assert_eq!(reader.repositories(&selector).await.unwrap().len(), 102);
    assert_eq!(fake.count("GET", "user/repos"), 2);
    let error = reader_with_limit(&fake, 1)
        .repositories(&selector)
        .await
        .unwrap_err();
    assert!(error.message.contains("longer than 1 pages"));

    for (status, headers) in [(502, vec![]), (403, vec![("x-ratelimit-remaining", "0")])] {
        fake.fail("GET", "user/repos", status, &headers, 1);
        let error = reader.repositories(&selector).await.unwrap_err();
        assert_eq!(error.status, Some(status));
        assert!(error.transient);
    }
    assert_eq!(fake.count("GET", "installation/repositories"), 0);
    fake.fail("GET", "repos/acme/widgets", 404, &[], 1);
    assert_eq!(
        reader
            .repository(&repository.name().unwrap())
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn comments_in_repositories_named_pull_keep_their_actual_parent_type() {
    let (fake, reader, _) = setup().await;
    for name in ["pull/widgets", "acme/pull"] {
        let id = fake.add_repository(name);
        let repository = RepositoryRef {
            id,
            full_name: name.into(),
        };
        let issue = fake.open_issue(name, "Issue", &octocat());
        let pull = fake.open_pull_request(name, "PR", &octocat(), "change", "abc");
        for (number, is_pull) in [
            (issue["number"].as_u64().unwrap(), false),
            (pull["number"].as_u64().unwrap(), true),
        ] {
            let comment = fake.comment(name, number, &octocat(), "Comment");
            let read = reader
                .issue_comment(&repository, comment["id"].as_u64().unwrap())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(read.elements[0].properties["pullRequest"], is_pull);
            let listed = reader.issue_comments(&repository, number).await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].elements[0].properties["pullRequest"], is_pull);
        }
    }
}

#[tokio::test]
async fn graphql_whole_reads_follow_cursors_and_enforce_the_page_limit() {
    let (fake, reader, repository) = setup().await;
    for index in 0..101 {
        fake.open_issue(REPO, &format!("Issue {index}"), &octocat());
    }
    let mut last_number = 0;
    for index in 0..51 {
        let pull =
            fake.open_pull_request(REPO, &format!("PR {index}"), &octocat(), "change", "abc");
        last_number = pull["number"].as_u64().unwrap();
    }
    let parents = reader.open_issue_parents(&repository).await.unwrap();
    assert_eq!(parents.len(), 101);
    assert_eq!(parents.last().unwrap().number, 101);
    let links = reader.open_pull_request_links(&repository).await.unwrap();
    assert_eq!(links.len(), 51);
    assert_eq!(links.last().unwrap().number, last_number);
    assert_eq!(fake.count("POST", "graphql"), 4);
    let limited = reader_with_limit(&fake, 1);
    assert!(limited
        .open_issue_parents(&repository)
        .await
        .unwrap_err()
        .message
        .contains("more than 1 pages"));
    assert!(limited
        .open_pull_request_links(&repository)
        .await
        .unwrap_err()
        .message
        .contains("more than 1 pages"));
}

#[tokio::test]
async fn graphql_pages_refuse_missing_empty_or_repeated_continuation_cursors() {
    let (fake, reader, repository) = setup().await;
    for connection in ["issues", "pullRequests"] {
        for end_cursor in [Value::Null, json!(""), json!("same")] {
            let mut answer = json!({"data": {"repository": {
                connection: {"nodes": [], "pageInfo": {"hasNextPage": true, "endCursor": end_cursor}}
            }}});
            fake.answer_next("POST", "graphql", 200, answer.to_string());
            if end_cursor == "same" {
                fake.answer_next("POST", "graphql", 200, answer.take().to_string());
            }
            let error = if connection == "issues" {
                reader.open_issue_parents(&repository).await.unwrap_err()
            } else {
                reader
                    .open_pull_request_links(&repository)
                    .await
                    .unwrap_err()
            };
            assert!(
                !error.transient && error.message.contains("endCursor"),
                "{error}"
            );
        }
    }
}

#[tokio::test]
async fn closing_references_are_complete_beyond_both_nested_page_sizes() {
    let (fake, reader, repository) = setup().await;
    let pull = fake.open_pull_request(REPO, "Many links", &octocat(), "change", "abc");
    let number = pull["number"].as_u64().unwrap();
    let mut expected = Vec::new();
    for index in 0..101 {
        let issue = fake.open_issue(REPO, &format!("Issue {index}"), &octocat());
        expected.push(issue["id"].as_u64().unwrap());
        fake.link_issue(REPO, number, REPO, issue["number"].as_u64().unwrap());
    }
    let closing = reader
        .closing_issues(&repository, number)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closing.issues, expected);
    let links = reader.open_pull_request_links(&repository).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].closing.issues, expected);
    let limited = reader_with_limit(&fake, 1);
    assert!(limited
        .closing_issues(&repository, number)
        .await
        .unwrap_err()
        .message
        .contains("more than 1 pages"));
    assert!(limited
        .open_pull_request_links(&repository)
        .await
        .unwrap_err()
        .message
        .contains("more than 1 pages"));
}
