// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;

fn repository() -> RepositoryRef {
    RepositoryRef {
        id: 77,
        full_name: "acme/widgets".into(),
    }
}

fn user(id: u64, login: &str) -> Value {
    json!({"id": id, "login": login})
}

fn pull() -> Value {
    json!({
        "id": 9001, "node_id": "PR_1", "number": 5, "title": "Add gadgets", "state": "open",
        "draft": false, "merged": false, "merged_at": null, "closed_at": null,
        "user": user(3, "alice"), "labels": [{"name": "review:design"}, {"name": "size/s"}],
        "assignees": [user(4, "bob")], "requested_reviewers": [user(5, "carol")],
        "head": {"ref": "feature", "sha": "abc"}, "base": {"ref": "main", "sha": "000"},
        "html_url": "https://github.com/acme/widgets/pull/5",
        "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
    })
}

#[test]
fn a_pull_request_carries_the_form_fields_derived_state_reviews_and_head_checks() {
    let reviews = [
        json!({"id": 1, "user": user(5, "carol"), "state": "APPROVED", "commit_id": "abc"}),
        json!({"id": 2, "user": user(6, "dave"), "state": "PENDING"}),
    ];
    let runs = [
        json!({"id": 10, "name": "build", "head_sha": "abc", "status": "completed", "conclusion": "success"}),
        json!({"id": 11, "name": "old", "head_sha": "zzz", "status": "completed", "conclusion": "failure"}),
    ];
    let read = pull_request(&repository(), &pull(), &reviews, &runs, &[]).unwrap();
    assert_eq!(read.facts.head_sha.as_deref(), Some("abc"));
    assert!(read.facts.open);
    assert_eq!(read.facts.element_id(), "pull_request:9001");
    let node = &read.elements[0];
    assert_eq!(node.labels, vec!["PullRequest"]);
    let properties = &node.properties;
    for (field, expected) in [
        ("repository", json!("acme/widgets")),
        ("repositoryOwner", json!("acme")),
        ("repositoryId", json!(77)),
        ("number", json!(5)),
        ("title", json!("Add gadgets")),
        ("url", json!("https://github.com/acme/widgets/pull/5")),
        ("state", json!("open")),
        ("draft", json!(false)),
        ("merged", json!(false)),
        ("author", json!("alice")),
        ("authorId", json!(3)),
        ("labels", json!(["review:design", "size/s"])),
        ("assignees", json!(["bob"])),
        ("requestedReviewers", json!(["carol"])),
        ("base", json!("main")),
        ("head", json!("feature")),
        ("headSha", json!("abc")),
        ("checks", json!("passed")),
        ("failedChecks", json!([])),
        ("reviewDecision", json!("approved")),
        ("approvals", json!(1)),
    ] {
        assert_eq!(properties[field], expected, "{field}");
    }
    let ids: Vec<&str> = read
        .elements
        .iter()
        .map(|element| element.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "pull_request:9001",
            "pull_request_review:1",
            "reviews:1",
            "authored_by:pull_request_review:1",
            "check_run:10",
            "checks:10:9001",
            "ran_on:check_run:10",
            "in_repository:pull_request:9001",
            "authored_by:pull_request:9001",
            "assigned_to:pull_request:9001:4",
            "requests_review_from:9001:5",
            "has_head:9001",
        ],
        "the pending review and the other commit's check are left out"
    );
    let shared: Vec<&str> = read
        .shared
        .iter()
        .map(|element| element.id.as_str())
        .collect();
    assert_eq!(
        shared,
        vec![
            "user:5",
            "commit:77:abc",
            "in_repository:commit:77:abc",
            "user:3",
            "user:4"
        ]
    );
    let relation = &read.elements[2];
    assert_eq!(relation.labels, vec!["REVIEWS"]);
    assert_eq!(relation.from.as_deref(), Some("pull_request_review:1"));
    assert_eq!(relation.to.as_deref(), Some("pull_request:9001"));
    assert_eq!(read.elements[1].properties["state"], "approved");
    // A merged pull request listed without `merged` is still merged.
    let mut listed = pull();
    listed.as_object_mut().unwrap().remove("merged");
    listed["merged_at"] = json!("2026-12-03T00:00:00Z");
    listed["state"] = json!("closed");
    let read = pull_request(&repository(), &listed, &[], &[], &[]).unwrap();
    assert_eq!(read.elements[0].properties["merged"], true);
    assert!(!read.facts.open);
    assert_eq!(read.elements[0].properties["checks"], "none");
}

#[test]
fn issues_comments_and_runs_map_to_their_nodes() {
    let issue_json = json!({
        "id": 300, "number": 7, "title": "Broken", "state": "closed", "state_reason": "completed",
        "user": user(3, "alice"), "labels": [{"name": "bug"}], "assignees": [],
        "milestone": {"title": "v1"}, "type": {"name": "Bug"},
        "html_url": "https://github.com/acme/widgets/issues/7",
    });
    let read = issue(&repository(), &issue_json).unwrap();
    assert!(!read.facts.open);
    assert_eq!(read.elements[0].id, "issue:300");
    assert_eq!(read.elements[0].properties["labels"], json!(["bug"]));
    assert_eq!(read.elements[0].properties["milestone"], "v1");
    assert_eq!(read.elements[0].properties["issueType"], "Bug");
    // A pull request's issue is not an issue node.
    let mut pr_issue = issue_json.clone();
    pr_issue["pull_request"] = json!({"url": "x"});
    assert!(issue(&repository(), &pr_issue).is_none());

    let comment = json!({
        "id": 55, "user": user(4, "bob"), "body": "LGTM", "author_association": "MEMBER",
        "issue_url": "https://api.github.com/repos/acme/widgets/issues/5",
        "html_url": "https://github.com/acme/widgets/pull/5#issuecomment-55",
    });
    let (number, pull_request) = comment_parent(&comment).unwrap();
    assert_eq!((number, pull_request), (5, true));
    let read = issue_comment(&repository(), &comment, number, pull_request).unwrap();
    assert_eq!(read.elements[0].id, "issue_comment:55");
    assert_eq!(read.elements[0].properties["pullRequest"], true);
    assert_eq!(read.elements[0].properties["body"], "LGTM");

    let run = json!({
        "id": 900, "name": "CI", "status": "in_progress", "conclusion": null,
        "head_branch": "main", "head_sha": "abc", "pull_requests": [{"number": 5}],
        "actor": user(1, "octocat"),
    });
    let read = workflow_run(&repository(), &run).unwrap();
    assert!(read.facts.open);
    assert_eq!(read.elements[0].properties["workflow"], "CI");
    assert_eq!(read.elements[0].properties["branch"], "main");
    assert_eq!(read.elements[0].properties["pullRequests"], json!([5]));
}

fn delivery(event: &str, payload: Value) -> Delivery {
    Delivery {
        id: "guid-1".into(),
        event: event.into(),
        delivered_at: "2026-12-05T10:00:00Z".into(),
        payload,
    }
}

fn payload(action: Option<&str>, fields: Value) -> Value {
    let mut payload = json!({
        "repository": {"id": 77, "full_name": "acme/widgets", "owner": {"login": "acme"}},
        "sender": user(3, "alice"), "installation": {"id": 12},
    });
    if let Some(action) = action {
        payload["action"] = action.into();
    }
    for (key, value) in fields.as_object().unwrap() {
        payload[key] = value.clone();
    }
    payload
}

#[test]
fn a_labeled_pull_request_event_is_a_moment_about_the_pull_request() {
    let read = event(&delivery(
        "pull_request",
        payload(
            Some("labeled"),
            json!({"pull_request": pull(), "label": {"name": "review:design"}}),
        ),
    ))
    .unwrap();
    let elements = &read.elements;
    assert!(
        read.shared.is_empty(),
        "event nodes name no users or labels"
    );
    let node = &elements[0];
    assert_eq!(node.id, "event:guid-1");
    assert_eq!(node.labels, vec!["GitHubEvent", "PullRequestEvent"]);
    for (field, expected) in [
        ("event", json!("pull_request")),
        ("action", json!("labeled")),
        ("label", json!("review:design")),
        ("url", json!("https://github.com/acme/widgets/pull/5")),
        ("number", json!(5)),
        ("repository", json!("acme/widgets")),
        ("repositoryOwner", json!("acme")),
        ("sender", json!("alice")),
        ("senderId", json!(3)),
        ("installationId", json!(12)),
        ("objectId", json!(9001)),
        ("deliveredAt", json!("2026-12-05T10:00:00Z")),
    ] {
        assert_eq!(node.properties[field], expected, "{field}");
    }
    assert!(node.properties.get("checks").is_none());
    assert_eq!(elements[1].id, "about:guid-1");
    assert_eq!(elements[1].to.as_deref(), Some("pull_request:9001"));
}

#[test]
fn every_supported_event_has_its_fields_and_other_events_have_none() {
    let comment = json!({"id": 55, "user": user(4, "bob"), "body": "hi",
        "html_url": "https://github.com/acme/widgets/issues/7#issuecomment-55"});
    let cases = [
        (
            "issues",
            payload(
                Some("assigned"),
                json!({"issue": {"id": 300, "number": 7, "title": "T", "state": "open", "assignees": [user(4, "bob")]}, "assignee": user(4, "bob")}),
            ),
            "IssuesEvent",
            vec![
                ("assignee", json!("bob")),
                ("assignees", json!(["bob"])),
                ("objectId", json!(300)),
            ],
        ),
        (
            "issue_comment",
            payload(
                Some("created"),
                json!({"issue": {"number": 7, "title": "T"}, "comment": comment}),
            ),
            "IssueCommentEvent",
            vec![
                ("number", json!(7)),
                ("pullRequest", json!(false)),
                ("body", json!("hi")),
                ("title", json!("T")),
                ("author", json!("bob")),
            ],
        ),
        (
            "pull_request_review",
            payload(
                Some("submitted"),
                json!({"pull_request": pull(), "review": {"id": 8, "state": "approved", "user": user(5, "carol"), "html_url": "u"}}),
            ),
            "PullRequestReviewEvent",
            vec![
                ("state", json!("approved")),
                ("number", json!(5)),
                ("author", json!("carol")),
                ("url", json!("u")),
            ],
        ),
        (
            "workflow_run",
            payload(
                Some("completed"),
                json!({"workflow_run": {"id": 900, "name": "CI", "status": "completed", "conclusion": "failure", "head_branch": "main", "head_sha": "abc", "event": "push"}}),
            ),
            "WorkflowRunEvent",
            vec![
                ("workflow", json!("CI")),
                ("conclusion", json!("failure")),
                ("headSha", json!("abc")),
                // The run's trigger does not hide the delivery's event.
                ("event", json!("workflow_run")),
                ("triggeringEvent", json!("push")),
            ],
        ),
        (
            "pull_request_review_comment",
            payload(
                Some("created"),
                json!({"pull_request": pull(), "comment": {"id": 70, "pull_request_review_id": 8,
                    "in_reply_to_id": 69, "user": user(5, "carol"), "body": "nit", "path": "src/lib.rs",
                    "line": 12, "side": "RIGHT", "commit_id": "abc"}}),
            ),
            "PullRequestReviewCommentEvent",
            vec![
                ("number", json!(5)),
                ("title", json!("Add gadgets")),
                ("reviewId", json!(8)),
                ("inReplyToId", json!(69)),
                ("path", json!("src/lib.rs")),
                ("line", json!(12)),
                ("objectId", json!(70)),
            ],
        ),
        (
            "release",
            payload(
                Some("published"),
                json!({"release": {"id": 40, "tag_name": "v1.0.0", "name": "One", "draft": false,
                    "prerelease": false, "target_commitish": "main", "author": user(3, "alice"),
                    "published_at": "2026-12-05T09:00:00Z"}}),
            ),
            "ReleaseEvent",
            vec![
                ("tag", json!("v1.0.0")),
                ("draft", json!(false)),
                ("targetCommitish", json!("main")),
                ("author", json!("alice")),
                ("objectId", json!(40)),
            ],
        ),
        (
            "sub_issues",
            payload(
                Some("sub_issue_added"),
                json!({"sub_issue": {"id": 301, "number": 8, "title": "Part", "state": "open"},
                    "sub_issue_repo": {"id": 78, "full_name": "acme/parts"},
                    "parent_issue": {"id": 300, "number": 7},
                    "parent_issue_repo": {"id": 77, "full_name": "acme/widgets"}}),
            ),
            "SubIssuesEvent",
            vec![
                ("number", json!(8)),
                ("subIssueRepository", json!("acme/parts")),
                ("parentNumber", json!(7)),
                ("parentId", json!(300)),
                ("parentRepository", json!("acme/widgets")),
                ("objectId", json!(301)),
            ],
        ),
        (
            "push",
            payload(
                None,
                json!({"ref": "refs/heads/main", "before": "a", "after": "b", "pusher": {"name": "alice"}, "compare": "https://github.com/acme/widgets/compare/a...b", "commits": [{}, {}], "forced": false}),
            ),
            "PushEvent",
            vec![
                ("ref", json!("refs/heads/main")),
                ("pusher", json!("alice")),
                ("commits", json!(2)),
                ("action", Value::Null),
                ("objectId", Value::Null),
            ],
        ),
    ];
    for (name, payload, label, fields) in cases {
        let read = event(&delivery(name, payload)).unwrap();
        let elements = &read.elements;
        assert_eq!(elements[0].labels[1], label);
        for (field, expected) in fields {
            assert_eq!(elements[0].properties[field], expected, "{name}.{field}");
        }
        assert_eq!(elements.len(), 2, "{name}");
    }
    // A push is about the commit it pushed, unless it deleted the ref.
    let read = event(&delivery(
        "push",
        payload(None, json!({"ref": "refs/heads/main", "after": "b"})),
    ))
    .unwrap();
    assert_eq!(read.elements[1].to.as_deref(), Some("commit:77:b"));
    let shared: Vec<&str> = read
        .shared
        .iter()
        .map(|element| element.id.as_str())
        .collect();
    assert_eq!(shared, vec!["commit:77:b", "in_repository:commit:77:b"]);
    let read = event(&delivery(
        "push",
        payload(
            None,
            json!({"ref": "refs/heads/old", "after": "0000000000000000000000000000000000000000", "deleted": true}),
        ),
    ))
    .unwrap();
    assert_eq!(read.elements.len(), 1);
    assert!(read.shared.is_empty());
    assert!(event(&delivery(
        "check_run",
        payload(Some("completed"), json!({}))
    ))
    .is_none());
    assert!(event(&delivery("ping", json!({"zen": "x"}))).is_none());
}

#[test]
fn deliveries_are_signals_to_read_their_objects_again() {
    let cases = [
        (
            "issues",
            json!({"issue": {"number": 7}}),
            vec![Refresh::Issue {
                repository: "acme/widgets".into(),
                number: 7,
            }],
        ),
        (
            "issue_comment",
            json!({"comment": {"id": 55}}),
            vec![Refresh::IssueComment {
                repository: "acme/widgets".into(),
                id: 55,
            }],
        ),
        (
            "pull_request",
            json!({"pull_request": {"number": 5}}),
            vec![
                Refresh::PullRequest {
                    repository: "acme/widgets".into(),
                    number: 5,
                },
                Refresh::ClosingIssues {
                    repository: "acme/widgets".into(),
                    number: 5,
                },
            ],
        ),
        (
            "pull_request_review",
            json!({"pull_request": {"number": 5}}),
            vec![Refresh::PullRequest {
                repository: "acme/widgets".into(),
                number: 5,
            }],
        ),
        (
            "check_run",
            json!({"check_run": {"head_sha": "abc"}}),
            vec![Refresh::Head {
                repository: "acme/widgets".into(),
                sha: "abc".into(),
            }],
        ),
        (
            "check_suite",
            json!({"check_suite": {"head_sha": "abc"}}),
            vec![Refresh::Head {
                repository: "acme/widgets".into(),
                sha: "abc".into(),
            }],
        ),
        (
            "status",
            json!({"sha": "abc"}),
            vec![Refresh::Head {
                repository: "acme/widgets".into(),
                sha: "abc".into(),
            }],
        ),
        (
            "workflow_run",
            json!({"workflow_run": {"id": 900, "head_sha": "abc"}}),
            vec![
                Refresh::WorkflowRun {
                    repository: "acme/widgets".into(),
                    id: 900,
                },
                Refresh::Head {
                    repository: "acme/widgets".into(),
                    sha: "abc".into(),
                },
            ],
        ),
        (
            "pull_request_review_comment",
            json!({"comment": {"id": 70}}),
            vec![Refresh::ReviewComment {
                repository: "acme/widgets".into(),
                id: 70,
            }],
        ),
        (
            "release",
            json!({"release": {"id": 40}}),
            vec![Refresh::Release {
                repository: "acme/widgets".into(),
                id: 40,
            }],
        ),
        (
            "milestone",
            json!({"milestone": {"id": 61, "number": 2}}),
            vec![Refresh::Milestone {
                repository: "acme/widgets".into(),
                number: 2,
                id: 61,
            }],
        ),
        (
            "sub_issues",
            json!({"sub_issue": {"id": 301, "number": 8}, "sub_issue_repo": {"id": 78, "full_name": "acme/parts"}}),
            vec![Refresh::Parent {
                repository: "acme/parts".into(),
                repository_id: 78,
                number: 8,
                id: 301,
            }],
        ),
        (
            "repository",
            json!({}),
            vec![Refresh::Repository {
                repository: "acme/widgets".into(),
            }],
        ),
        ("push", json!({"ref": "refs/heads/main"}), vec![]),
    ];
    for (name, fields, expected) in cases {
        assert_eq!(
            refreshes(name, &payload(Some("x"), fields)),
            expected,
            "{name}"
        );
    }
    assert!(refreshes("issues", &json!({"issue": {"number": 7}})).is_empty());
    // A sub-issue is read in its own repository.
    let parent = &refreshes(
        "sub_issues",
        &payload(
            Some("sub_issue_added"),
            json!({"sub_issue": {"id": 301, "number": 8}, "sub_issue_repo": {"id": 78, "full_name": "acme/parts"}}),
        ),
    )[0];
    assert_eq!(
        parent.own_repository(),
        Some(RepositoryRef {
            id: 78,
            full_name: "acme/parts".into()
        })
    );
    // Closing references are read again a moment after opening or editing.
    let pull = json!({"pull_request": {"number": 5}});
    for (action, later) in [("opened", true), ("edited", true), ("labeled", false)] {
        assert_eq!(
            !later_refreshes("pull_request", &payload(Some(action), pull.clone())).is_empty(),
            later,
            "{action}"
        );
    }
}

#[test]
fn elements_become_graph_changes_only_when_they_differ() {
    let read = issue(
        &repository(),
        &json!({"id": 300, "number": 7, "title": "T", "state": "open"}),
    )
    .unwrap();
    let node = &read.elements[0];
    assert!(matches!(
        node.change_from(None, "source", 1),
        Some(SourceChange::Insert { .. })
    ));
    assert_eq!(node.change_from(Some(node), "source", 1), None);
    let mut changed = node.clone();
    changed.properties.insert("title".into(), "U".into());
    assert!(matches!(
        changed.change_from(Some(node), "source", 1),
        Some(SourceChange::Replace { .. })
    ));
    let relation = GraphElement::relation("reviews:1".into(), "REVIEWS", "a".into(), "b".into());
    match relation.to_element("source", 1) {
        Element::Relation {
            in_node, out_node, ..
        } => {
            assert_eq!(in_node.element_id.as_ref(), "a");
            assert_eq!(out_node.element_id.as_ref(), "b");
        }
        Element::Node { .. } => panic!("a relation"),
    }
    let round: GraphElement =
        serde_json::from_value(serde_json::to_value(&relation).unwrap()).unwrap();
    assert_eq!(round, relation);
}

fn label_json(id: u64, name: &str) -> Value {
    json!({"id": id, "node_id": format!("LA_{id}"), "name": name, "color": "d73a4a", "default": false, "description": null})
}

fn milestone_json(state: &str) -> Value {
    json!({"id": 61, "node_id": "MI_61", "number": 2, "title": "v2", "state": state, "description": null,
        "due_on": "2026-12-20T00:00:00Z", "closed_at": null, "open_issues": 3, "closed_issues": 1,
        "html_url": "https://github.com/acme/widgets/milestone/2"})
}

#[test]
fn issues_name_their_repository_people_labels_and_milestone() {
    let issue_json = json!({
        "id": 300, "number": 7, "title": "Broken", "state": "open",
        "user": json!({"id": 3, "login": "alice", "type": "User", "node_id": "U_3", "html_url": "https://github.com/alice"}),
        "assignees": [user(4, "bob")], "labels": [label_json(555, "bug"), {"name": "no-id"}],
        "milestone": milestone_json("open"),
    });
    let read = issue(&repository(), &issue_json).unwrap();
    let elements = by_id(&read.elements);
    let to = |id: &str| elements[id].to.clone().unwrap();
    assert_eq!(to("in_repository:issue:300"), "repository:77");
    assert_eq!(to("authored_by:issue:300"), "user:3");
    assert_eq!(to("assigned_to:issue:300:4"), "user:4");
    assert_eq!(to("has_label:issue:300:555"), "label:555");
    assert_eq!(to("in_milestone:issue:300"), "milestone:61");
    assert_eq!(
        elements["in_milestone:issue:300"].labels,
        vec!["IN_MILESTONE"]
    );
    // A label GitHub gives without an ID has no node, but stays a name.
    assert_eq!(
        read.elements[0].properties["labels"],
        json!(["bug", "no-id"])
    );
    let shared = by_id(&read.shared);
    let alice = &shared["user:3"];
    assert_eq!(alice.labels, vec!["User"]);
    for (field, expected) in [
        ("id", json!(3)),
        ("login", json!("alice")),
        ("type", json!("User")),
        ("nodeId", json!("U_3")),
        ("url", json!("https://github.com/alice")),
    ] {
        assert_eq!(alice.properties[field], expected, "{field}");
    }
    let bug = &shared["label:555"];
    assert_eq!(bug.properties["name"], "bug");
    assert_eq!(bug.properties["color"], "d73a4a");
    assert_eq!(bug.properties["repository"], "acme/widgets");
    let milestone = &shared["milestone:61"];
    assert_eq!(milestone.labels, vec!["Milestone"]);
    for (field, expected) in [
        ("number", json!(2)),
        ("title", json!("v2")),
        ("state", json!("open")),
        ("dueOn", json!("2026-12-20T00:00:00Z")),
        ("openIssues", json!(3)),
        ("closedIssues", json!(1)),
        ("repository", json!("acme/widgets")),
    ] {
        assert_eq!(milestone.properties[field], expected, "{field}");
    }
    // A milestone read on its own is the same shared node.
    let read = super::milestone(&repository(), &milestone_json("open")).unwrap();
    assert!(read.elements.is_empty());
    assert_eq!(&read.shared[0], *milestone);
    assert_eq!(read.facts.element_id(), "milestone:61");
    assert!(read.facts.open);
    assert!(
        !super::milestone(&repository(), &milestone_json("closed"))
            .unwrap()
            .facts
            .open
    );
}

#[test]
fn repositories_are_owned_by_an_organization_or_a_user() {
    let repository_json = |owner_type: &str| {
        json!({"id": 77, "node_id": "R_77", "name": "widgets", "full_name": "acme/widgets",
            "owner": {"login": "acme", "id": 9, "node_id": "O_9", "type": owner_type, "html_url": "https://github.com/acme"},
            "private": false, "visibility": "public", "archived": false, "fork": false,
            "description": "Widgets", "topics": ["drasi"], "default_branch": "trunk",
            "html_url": "https://github.com/acme/widgets"})
    };
    let read = super::repository(&repository_json("Organization")).unwrap();
    assert_eq!(read.facts.element_id(), "repository:77");
    let node = &read.elements[0];
    assert_eq!(node.labels, vec!["Repository"]);
    for (field, expected) in [
        ("repository", json!("acme/widgets")),
        ("repositoryId", json!(77)),
        ("name", json!("widgets")),
        ("defaultBranch", json!("trunk")),
        ("topics", json!(["drasi"])),
        ("ownerType", json!("Organization")),
        ("url", json!("https://github.com/acme/widgets")),
    ] {
        assert_eq!(node.properties[field], expected, "{field}");
    }
    assert_eq!(read.elements[1].id, "owned_by:77");
    assert_eq!(read.elements[1].to.as_deref(), Some("organization:9"));
    assert_eq!(read.shared[0].labels, vec!["Organization"]);
    let read = super::repository(&repository_json("User")).unwrap();
    assert_eq!(read.elements[1].to.as_deref(), Some("user:9"));
    assert_eq!(read.shared[0].labels, vec!["User"]);
}

#[test]
fn review_comments_releases_and_runs_name_what_they_belong_to() {
    let comment = json!({
        "id": 70, "pull_request_review_id": 8, "in_reply_to_id": 69, "user": user(5, "carol"),
        "body": "nit", "path": "src/lib.rs", "line": 12, "start_line": null, "side": "RIGHT",
        "commit_id": "abc", "html_url": "https://github.com/acme/widgets/pull/5#discussion_r70",
        "pull_request_url": "https://api.github.com/repos/acme/widgets/pulls/5",
    });
    let read = review_comment(&repository(), &comment).unwrap();
    assert_eq!(read.facts.number, Some(5));
    assert_eq!(read.facts.kind, "pull_request_review_comment");
    let elements = by_id(&read.elements);
    assert_eq!(
        elements["pull_request_review_comment:70"].labels,
        vec!["PullRequestReviewComment"]
    );
    assert_eq!(
        elements["pull_request_review_comment:70"].properties["path"],
        "src/lib.rs"
    );
    assert_eq!(
        elements["in_review:70"].to.as_deref(),
        Some("pull_request_review:8")
    );
    assert_eq!(
        elements["replies_to:70"].to.as_deref(),
        Some("pull_request_review_comment:69")
    );
    assert_eq!(
        elements["authored_by:pull_request_review_comment:70"]
            .to
            .as_deref(),
        Some("user:5")
    );

    let release_json = json!({"id": 40, "tag_name": "v1.0.0", "name": "One", "draft": false,
        "prerelease": false, "target_commitish": "main", "author": user(3, "alice"),
        "published_at": "2026-12-05T09:00:00Z", "html_url": "https://github.com/acme/widgets/releases/tag/v1.0.0"});
    let read = release(&repository(), &release_json, Some("def")).unwrap();
    let elements = by_id(&read.elements);
    assert_eq!(elements["release:40"].properties["targetSha"], "def");
    assert_eq!(elements["release:40"].properties["tag"], "v1.0.0");
    assert_eq!(elements["targets:40"].to.as_deref(), Some("commit:77:def"));
    assert_eq!(
        elements["in_repository:release:40"].to.as_deref(),
        Some("repository:77")
    );
    assert!(by_id(&read.shared).contains_key("commit:77:def"));
    let draft = release(&repository(), &release_json, None).unwrap();
    assert!(draft.elements[0].properties["targetSha"].is_null());
    assert!(!by_id(&draft.elements).contains_key("targets:40"));

    let run = json!({"id": 900, "name": "CI", "status": "completed", "head_sha": "abc", "actor": user(1, "octocat")});
    let read = workflow_run(&repository(), &run).unwrap();
    let elements = by_id(&read.elements);
    assert_eq!(
        elements["ran_on:workflow_run:900"].to.as_deref(),
        Some("commit:77:abc")
    );
    assert_eq!(elements["triggered_by:900"].to.as_deref(), Some("user:1"));
    let commit = &by_id(&read.shared)["commit:77:abc"];
    assert_eq!(commit.labels, vec!["Commit"]);
    assert_eq!(commit.properties["sha"], "abc");
    assert_eq!(commit.properties["repository"], "acme/widgets");
}

#[test]
fn links_close_issues_and_name_parents() {
    let closes = closes(9001, &[300, 301]);
    assert_eq!(closes.len(), 2);
    assert_eq!(closes[0].id, "closes:9001:300");
    assert_eq!(closes[0].labels, vec!["CLOSES"]);
    assert_eq!(closes[0].from.as_deref(), Some("pull_request:9001"));
    assert_eq!(closes[1].to.as_deref(), Some("issue:301"));
    let parent = sub_issue_of(301, 300);
    assert_eq!(parent.id, "sub_issue_of:301");
    assert_eq!(parent.from.as_deref(), Some("issue:301"));
    assert_eq!(parent.to.as_deref(), Some("issue:300"));
    assert_eq!(github_id(&json!("3400000000")), Some(3_400_000_000));
    assert_eq!(github_id(&json!(12)), Some(12));
    assert_eq!(github_id(&Value::Null), None);
}
