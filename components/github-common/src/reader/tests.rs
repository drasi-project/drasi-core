// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    auth::StaticToken,
    rest::GitHubClientOptions,
    testing::{FakeGitHub, User, TOKEN},
};
use std::sync::Arc;

const REPO: &str = "acme/widgets";

async fn setup() -> (FakeGitHub, Reader, RepositoryRef) {
    let fake = FakeGitHub::start().await;
    let id = fake.add_repository(REPO);
    let reader = Reader::new(
        GitHubClient::new(
            GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
            Arc::new(StaticToken::new(TOKEN)),
        )
        .unwrap(),
    );
    let repository = RepositoryRef {
        id,
        full_name: REPO.into(),
    };
    (fake, reader, repository)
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
