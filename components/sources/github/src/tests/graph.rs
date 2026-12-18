// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The connected graph: shared nodes and the relations between objects, the
//! deliveries that keep them current, and what reading every repository
//! reads.

use super::*;
use drasi_github_common::ids::{self, label, ObjectKind};

fn guid() -> String {
    Uuid::new_v4().to_string()
}

/// What `changes` leave of each element: its last write, unless deleted.
fn current(changes: &[Change]) -> BTreeMap<String, Change> {
    let mut state = BTreeMap::new();
    for change in changes {
        if change.kind == "delete" {
            state.remove(&change.id);
        } else {
            state.insert(change.id.clone(), change.clone());
        }
    }
    state
}

/// Whether `changes` leave relation `id` pointing at `to`.
fn points(changes: &[Change], id: &str, to: &str) -> bool {
    current(changes)
        .get(id)
        .is_some_and(|change| change.to.as_deref() == Some(to))
}

/// Whether `changes` leave element `id`, accepted by `test`.
fn holds(changes: &[Change], id: &str, test: impl Fn(&Change) -> bool) -> bool {
    current(changes).get(id).is_some_and(test)
}

fn alice() -> User {
    User::new(3, "alice")
}

fn bob() -> User {
    User::new(4, "bob")
}

fn object(kind: ObjectKind, value: &Value) -> String {
    kind.element_id(value["id"].as_u64().unwrap())
}

#[tokio::test]
async fn objects_name_their_repository_people_labels_milestones_and_commits() {
    let fake = FakeGitHub::start().await;
    let repository_id = fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let milestone = fake.add_milestone(REPO, "v1", Some("2026-12-20T00:00:00Z"));
    let issue = fake.open_issue(REPO, "Broken", &alice());
    fake.label_issue(REPO, 1, "bug");
    fake.change_issue(REPO, 1, |issue| issue["assignees"] = json!([bob().json()]));
    let issue_now = fake.set_milestone(REPO, 1, milestone["number"].as_u64());
    let opened = fake.payload(REPO, Some("opened"), &alice(), json!({"issue": issue_now}));
    assert_eq!(running.deliver("issues", &guid(), &opened).await, 202);
    let issue_id = object(ObjectKind::Issue, &issue);
    let repository = ObjectKind::Repository.element_id(repository_id);
    let bug = fake.label(REPO, "bug");
    let label_node = ids::label_node(bug["id"].as_u64().unwrap());
    let milestone_node = object(ObjectKind::Milestone, &milestone);
    let all = running
        .until(|changes| {
            points(changes, &ids::in_repository(&issue_id), &repository)
                && points(changes, &ids::authored_by(&issue_id), "user:3")
                && points(changes, &ids::assigned_to(&issue_id, 4), "user:4")
                && points(
                    changes,
                    &ids::has_label(&issue_id, bug["id"].as_u64().unwrap()),
                    &label_node,
                )
                && points(changes, &ids::in_milestone(&issue_id), &milestone_node)
                && holds(changes, &repository, |_| true)
        })
        .await;
    let state = current(&all);
    assert_eq!(state["user:3"].labels, vec![label::USER]);
    assert_eq!(state["user:3"].property("login"), "alice");
    assert_eq!(state[&label_node].property("name"), "bug");
    assert_eq!(state[&milestone_node].property("title"), "v1");
    assert_eq!(state[&milestone_node].property("openIssues"), 1);
    // The first delivery about the repository read it, with its owner.
    assert_eq!(state[&repository].labels, vec![label::REPOSITORY]);
    assert_eq!(state[&repository].property("ownerType"), "Organization");
    let owned_by = &state[&ids::owned_by(repository_id)];
    assert!(owned_by.to.as_deref().unwrap().starts_with("organization:"));

    // A milestone delivery reads the milestone again.
    let closed = fake.change_milestone(REPO, 1, |milestone| milestone["state"] = "closed".into());
    let payload = fake.payload(REPO, Some("closed"), &alice(), json!({"milestone": closed}));
    assert_eq!(running.deliver("milestone", &guid(), &payload).await, 202);
    running
        .until(|changes| {
            holds(changes, &milestone_node, |change| {
                change.property("state") == "closed"
            })
        })
        .await;

    // A pull request names its head commit; check runs and workflow runs ran on it.
    let sha = "aaaa111122223333444455556666777788889999";
    fake.check_run(REPO, sha, "build", "completed", Some("success"));
    let pull = fake.open_pull_request(REPO, "Fix", &alice(), "fix", sha);
    let payload = fake.payload(
        REPO,
        Some("opened"),
        &alice(),
        json!({"pull_request": pull}),
    );
    assert_eq!(
        running.deliver("pull_request", &guid(), &payload).await,
        202
    );
    let run = fake.workflow_run(REPO, None, "CI", sha, "completed", Some("success"));
    let payload = fake.payload(
        REPO,
        Some("completed"),
        &alice(),
        json!({"workflow_run": run}),
    );
    assert_eq!(
        running.deliver("workflow_run", &guid(), &payload).await,
        202
    );
    let pull_id = object(ObjectKind::PullRequest, &pull);
    let run_id = object(ObjectKind::WorkflowRun, &run);
    let commit = ids::commit(repository_id, sha);
    let all = running
        .until(|changes| {
            points(
                changes,
                &ids::has_head(pull["id"].as_u64().unwrap()),
                &commit,
            ) && points(changes, &ids::ran_on(&run_id), &commit)
                && points(
                    changes,
                    &ids::triggered_by(run["id"].as_u64().unwrap()),
                    "user:1",
                )
                && current(changes)
                    .keys()
                    .any(|id| id.starts_with("ran_on:check_run:"))
        })
        .await;
    let state = current(&all);
    assert_eq!(state[&commit].labels, vec![label::COMMIT]);
    assert_eq!(state[&commit].property("sha"), sha);
    assert!(points(&all, &ids::in_repository(&commit), &repository));
    assert!(points(&all, &ids::in_repository(&pull_id), &repository));

    // A push is about the commit it pushed.
    let payload = fake.payload(
        REPO,
        None,
        &alice(),
        json!({"ref": "refs/heads/fix", "before": "0".repeat(40), "after": sha}),
    );
    let delivery = guid();
    assert_eq!(running.deliver("push", &delivery, &payload).await, 202);
    running
        .until(|changes| points(changes, &ids::about(&delivery), &commit))
        .await;
    conforms_to_schema(
        &running
            .sent
            .iter()
            .flat_map(|(_, changes)| changes.clone())
            .collect::<Vec<_>>(),
    );
}

#[tokio::test]
async fn comments_reviews_releases_and_sub_issues_link_to_what_they_belong_to() {
    let fake = FakeGitHub::start().await;
    let repository_id = fake.add_repository(REPO);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(dir.path(), &fake, 0, json!({}))).await;
    let epic = fake.open_issue(REPO, "Epic", &alice());
    let part = fake.open_issue(REPO, "Part", &alice());
    for issue in [&epic, &part] {
        let payload = fake.payload(REPO, Some("opened"), &alice(), json!({"issue": issue}));
        assert_eq!(running.deliver("issues", &guid(), &payload).await, 202);
    }
    let (epic_id, part_id) = (
        object(ObjectKind::Issue, &epic),
        object(ObjectKind::Issue, &part),
    );

    // A comment names its issue.
    let comment = fake.comment(REPO, 1, &bob(), "Me too");
    let payload = fake.payload(
        REPO,
        Some("created"),
        &bob(),
        json!({"issue": epic, "comment": comment}),
    );
    assert_eq!(
        running.deliver("issue_comment", &guid(), &payload).await,
        202
    );
    let comment_id = object(ObjectKind::IssueComment, &comment);
    running
        .until(|changes| {
            points(changes, &ids::comments_on(&comment_id), &epic_id)
                && points(changes, &ids::authored_by(&comment_id), "user:4")
        })
        .await;

    // A sub-issue names its parent, and stops when it no longer has one.
    let fields = fake.add_sub_issue(REPO, 1, REPO, 2);
    let payload = fake.payload(REPO, Some("sub_issue_added"), &alice(), fields);
    let delivery = guid();
    assert_eq!(
        running.deliver("sub_issues", &delivery, &payload).await,
        202
    );
    let parent = ids::sub_issue_of(part["id"].as_u64().unwrap());
    let all = running
        .until(|changes| points(changes, &parent, &epic_id))
        .await;
    let moment = &current(&all)[&ids::event(&delivery)];
    assert!(moment
        .labels
        .iter()
        .any(|label| label == label::SUB_ISSUES_EVENT));
    assert_eq!(moment.property("parentNumber"), 1);
    assert!(points(&all, &ids::about(&delivery), &part_id));
    let fields = fake.remove_sub_issue(REPO, 1, REPO, 2);
    let payload = fake.payload(REPO, Some("sub_issue_removed"), &alice(), fields);
    assert_eq!(running.deliver("sub_issues", &guid(), &payload).await, 202);
    running
        .until(|changes| !holds(changes, &parent, |_| true))
        .await;

    // A pull request names the issues it closes; a Development-panel link
    // brings no delivery of its own, and appears at the pull request's next.
    let pull = fake.open_pull_request(REPO, "Fix", &alice(), "fix", "bbbb");
    let number = pull["number"].as_u64().unwrap();
    let pull = fake.change_pull_request(REPO, number, |pull| pull["body"] = "Fixes #1".into());
    let payload = fake.payload(
        REPO,
        Some("opened"),
        &alice(),
        json!({"pull_request": pull}),
    );
    assert_eq!(
        running.deliver("pull_request", &guid(), &payload).await,
        202
    );
    let pull_number = pull["id"].as_u64().unwrap();
    let closes_epic = ids::closes(pull_number, epic["id"].as_u64().unwrap());
    let closes_part = ids::closes(pull_number, part["id"].as_u64().unwrap());
    running
        .until(|changes| points(changes, &closes_epic, &epic_id))
        .await;
    fake.link_issue(REPO, number, REPO, 2);
    let pull = fake.label_pull_request(REPO, number, "ready");
    let payload = fake.payload(
        REPO,
        Some("labeled"),
        &alice(),
        json!({"pull_request": pull, "label": {"name": "ready"}}),
    );
    assert_eq!(
        running.deliver("pull_request", &guid(), &payload).await,
        202
    );
    running
        .until(|changes| points(changes, &closes_part, &part_id))
        .await;

    // A review comment names its pull request, its review, and the comment it replies to.
    let first = fake.review_comment(REPO, number, &bob(), "Rename this", "src/lib.rs", 3);
    let reply = fake.reply_to_review_comment(REPO, first["id"].as_u64().unwrap(), &alice(), "Done");
    for comment in [&first, &reply] {
        let payload = fake.payload(
            REPO,
            Some("created"),
            &bob(),
            json!({"pull_request": pull, "comment": comment}),
        );
        assert_eq!(
            running
                .deliver("pull_request_review_comment", &guid(), &payload)
                .await,
            202
        );
    }
    let pull_id = object(ObjectKind::PullRequest, &pull);
    let reply_id = object(ObjectKind::PullRequestReviewComment, &reply);
    let all = running
        .until(|changes| {
            points(changes, &ids::comments_on(&reply_id), &pull_id)
                && points(
                    changes,
                    &ids::replies_to(reply["id"].as_u64().unwrap()),
                    &object(ObjectKind::PullRequestReviewComment, &first),
                )
                && points(
                    changes,
                    &ids::in_review(reply["id"].as_u64().unwrap()),
                    &format!("pull_request_review:{}", reply["pull_request_review_id"]),
                )
        })
        .await;
    assert_eq!(current(&all)[&reply_id].property("path"), "src/lib.rs");

    // A deleted comment goes; the user it named stays while something else names them.
    fake.delete_comment(REPO, comment["id"].as_u64().unwrap());
    let payload = fake.payload(
        REPO,
        Some("deleted"),
        &bob(),
        json!({"issue": epic, "comment": comment}),
    );
    assert_eq!(
        running.deliver("issue_comment", &guid(), &payload).await,
        202
    );
    let all = running
        .until(|changes| !holds(changes, &comment_id, |_| true))
        .await;
    assert!(!holds(&all, &ids::comments_on(&comment_id), |_| true));
    assert!(holds(&all, "user:4", |_| true), "bob still reviews");

    // A published release targets the commit its tag points to.
    let sha = "cccc111122223333444455556666777788889999";
    let release = fake.release(REPO, "v1.0.0", "One", sha, false);
    let payload = fake.payload(
        REPO,
        Some("published"),
        &alice(),
        json!({"release": release}),
    );
    assert_eq!(running.deliver("release", &guid(), &payload).await, 202);
    let release_id = object(ObjectKind::Release, &release);
    let all = running
        .until(|changes| {
            points(
                changes,
                &ids::targets(release["id"].as_u64().unwrap()),
                &ids::commit(repository_id, sha),
            )
        })
        .await;
    assert_eq!(current(&all)[&release_id].property("tag"), "v1.0.0");
    conforms_to_schema(
        &running
            .sent
            .iter()
            .flat_map(|(_, changes)| changes.clone())
            .collect::<Vec<_>>(),
    );
}

#[tokio::test]
async fn reading_every_repository_reads_its_links_comments_milestones_and_latest_release() {
    let fake = FakeGitHub::start().await;
    let repository_id = fake.add_repository(REPO);
    let epic = fake.open_issue(REPO, "Epic", &alice());
    let part = fake.open_issue(REPO, "Part", &alice());
    fake.add_sub_issue(REPO, 1, REPO, 2);
    let comment = fake.comment(REPO, 1, &bob(), "Me too");
    let pull = fake.open_pull_request(REPO, "Fix", &alice(), "fix", "dddd");
    fake.change_pull_request(REPO, 3, |pull| pull["body"] = "Closes #2".into());
    let conversation = fake.comment(REPO, 3, &bob(), "Looks good");
    let review_comment = fake.review_comment(REPO, 3, &bob(), "nit", "a.rs", 1);
    let milestone = fake.add_milestone(REPO, "v2", None);
    let release = fake.release(REPO, "v0.9.0", "Nine", "eeee", false);
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &fake,
        0,
        json!({"readOnStart": true}),
    ))
    .await;
    let (epic_id, part_id, pull_id) = (
        object(ObjectKind::Issue, &epic),
        object(ObjectKind::Issue, &part),
        object(ObjectKind::PullRequest, &pull),
    );
    let comment_id = object(ObjectKind::IssueComment, &comment);
    let conversation_id = object(ObjectKind::IssueComment, &conversation);
    let review_comment_id = object(ObjectKind::PullRequestReviewComment, &review_comment);
    running
        .until(|changes| {
            holds(
                changes,
                &ObjectKind::Repository.element_id(repository_id),
                |_| true,
            ) && points(
                changes,
                &ids::sub_issue_of(part["id"].as_u64().unwrap()),
                &epic_id,
            ) && points(
                changes,
                &ids::closes(pull["id"].as_u64().unwrap(), part["id"].as_u64().unwrap()),
                &part_id,
            ) && points(changes, &ids::comments_on(&comment_id), &epic_id)
                && points(changes, &ids::comments_on(&conversation_id), &pull_id)
                && points(changes, &ids::comments_on(&review_comment_id), &pull_id)
                && holds(changes, &object(ObjectKind::Milestone, &milestone), |_| {
                    true
                })
                && points(
                    changes,
                    &ids::targets(release["id"].as_u64().unwrap()),
                    &ids::commit(repository_id, "eeee"),
                )
        })
        .await;
    conforms_to_schema(
        &running
            .sent
            .iter()
            .flat_map(|(_, changes)| changes.clone())
            .collect::<Vec<_>>(),
    );
    running.stop().await;

    // Without `readComments`, the read reads no comments.
    let quiet = FakeGitHub::start().await;
    quiet.add_repository(REPO);
    quiet.open_issue(REPO, "Epic", &alice());
    quiet.open_issue(REPO, "Part", &alice());
    quiet.add_sub_issue(REPO, 1, REPO, 2);
    quiet.comment(REPO, 1, &bob(), "Me too");
    let dir = tempfile::tempdir().unwrap();
    let mut running = Running::start(&configuration(
        dir.path(),
        &quiet,
        0,
        json!({"readOnStart": true, "readComments": false}),
    ))
    .await;
    running
        .until(|changes| {
            current(changes)
                .keys()
                .any(|id| id.starts_with("sub_issue_of:"))
        })
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(quiet.count("GET", "/comments"), 0);
}
