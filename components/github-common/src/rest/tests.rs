// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    auth::StaticToken,
    testing::{FakeGitHub, User, TOKEN},
    RepositoryName,
};

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    map
}

fn client(fake: &FakeGitHub, token: &str) -> GitHubClient {
    GitHubClient::new(
        GitHubClientOptions::for_api(&fake.api_url()).unwrap(),
        Arc::new(StaticToken::new(token)),
    )
    .unwrap()
}

fn scope(name: &str) -> TokenScope {
    TokenScope::Repository(RepositoryName::parse(name).unwrap())
}

#[test]
fn the_default_api_url_parses() {
    assert_eq!(default_api_url().as_str(), DEFAULT_API_URL);
    assert_eq!(
        parse_api_url("https://ghes.example.com/api/v3")
            .unwrap()
            .as_str(),
        "https://ghes.example.com/api/v3/"
    );
    for bad in [
        "ftp://x/",
        "https://user:pw@x/",
        "https://x/?q=1",
        "http://api.github.com/",
        "http://192.168.1.1/",
        "http://localhost.example.com/",
        "http://[2001:db8::1]/",
        "relative/path",
    ] {
        assert!(parse_api_url(bad).is_err(), "{bad}");
    }
    for loopback in [
        "http://localhost:8080/",
        "http://127.0.0.2/",
        "http://[::1]:8080/",
    ] {
        assert!(parse_api_url(loopback).is_ok(), "{loopback}");
    }
    let options = GitHubClientOptions {
        api_url: Url::parse("http://github.example.com/").unwrap(),
        ..GitHubClientOptions::default()
    };
    assert!(GitHubClient::new(options.clone(), Arc::new(StaticToken::new(TOKEN))).is_err());
    assert!(crate::auth::GitHubApp::new("1", &crate::testing::app_key(), options).is_err());
}

#[test]
fn the_graphql_endpoint_sits_beside_the_rest_api() {
    for (api, graphql) in [
        ("https://api.github.com/", "https://api.github.com/graphql"),
        (
            "https://ghes.example.com/api/v3/",
            "https://ghes.example.com/api/graphql",
        ),
        ("http://127.0.0.1:8080/", "http://127.0.0.1:8080/graphql"),
    ] {
        assert_eq!(
            graphql_url(&parse_api_url(api).unwrap()).as_str(),
            graphql,
            "{api}"
        );
    }
}

#[test]
fn graphql_errors_are_refusals_unless_rate_limited_and_not_found_is_null() {
    let data = graphql_data(
        serde_json::json!({"data": {"repository": {"pullRequest": null}},
        "errors": [{"type": "NOT_FOUND", "message": "Could not resolve to a PullRequest"}]}),
    )
    .unwrap();
    assert!(data["repository"]["pullRequest"].is_null());
    let limited = graphql_data(serde_json::json!({"data": null,
        "errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]}))
    .unwrap_err();
    assert!(limited.transient, "{limited:?}");
    let refused = graphql_data(serde_json::json!({"data": null,
        "errors": [{"type": "FORBIDDEN", "message": "Resource not accessible"}]}))
    .unwrap_err();
    assert!(!refused.transient);
    assert!(refused.message.contains("Resource not accessible"));
}

#[test]
fn failures_are_transient_only_when_a_retry_can_succeed() {
    let reset = (chrono::Utc::now().timestamp() + 120).to_string();
    let cases = [
        (500, headers(&[]), "{}", true, None),
        (502, headers(&[]), "{}", true, None),
        (503, headers(&[("retry-after", "7")]), "{}", true, Some(7)),
        (429, headers(&[("retry-after", "30")]), "{}", true, Some(30)),
        (
            403,
            headers(&[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", reset.as_str()),
            ]),
            r#"{"message":"API rate limit exceeded"}"#,
            true,
            Some(120),
        ),
        (
            403,
            headers(&[]),
            r#"{"message":"You have exceeded a secondary rate limit"}"#,
            true,
            None,
        ),
        (
            403,
            headers(&[]),
            r#"{"message":"Resource not accessible by integration"}"#,
            false,
            None,
        ),
        (404, headers(&[]), r#"{"message":"Not Found"}"#, false, None),
        (
            401,
            headers(&[]),
            r#"{"message":"Bad credentials"}"#,
            false,
            None,
        ),
        (422, headers(&[]), "not json", false, None),
    ];
    for (status, headers, body, transient, retry_after) in cases {
        let error = classify(
            StatusCode::from_u16(status).unwrap(),
            &headers,
            body.as_bytes(),
        );
        assert_eq!(error.transient, transient, "{status} {body}");
        assert_eq!(error.status, Some(status));
        match retry_after {
            Some(120) => assert!(error
                .retry_after
                .is_some_and(|wait| (110..=120).contains(&wait.as_secs()))),
            expected => assert_eq!(
                error.retry_after.map(|wait| wait.as_secs()),
                expected,
                "{status}"
            ),
        }
    }
    let gone = classify(StatusCode::GONE, &HeaderMap::new(), b"{}");
    assert!(gone.is_gone() && !gone.transient);
    assert_eq!(
        classify(
            StatusCode::NOT_FOUND,
            &HeaderMap::new(),
            br#"{"message":"Not Found"}"#
        )
        .to_string(),
        "GitHub returned 404: Not Found"
    );
}

#[test]
fn next_links_are_read_from_the_link_header() {
    let header = r#"<https://api.github.com/x?page=2>; rel="next", <https://api.github.com/x?page=5>; rel="last""#;
    assert_eq!(
        next_link(header).as_deref(),
        Some("https://api.github.com/x?page=2")
    );
    assert_eq!(next_link(r#"<https://a/x?page=1>; rel="prev""#), None);
    for header in [
        r#"<https://a/x?q=one,two;three&page=2>; rel=next"#,
        r#"<https://a/x?q=one,two;three&page=2>; title="a, b; rel=last"; rel="prev next""#,
    ] {
        assert_eq!(
            next_link(header).as_deref(),
            Some("https://a/x?q=one,two;three&page=2")
        );
    }
}

#[tokio::test]
async fn malformed_lists_and_next_page_urls_are_not_empty_successes() {
    use crate::testing::{Fault, FaultKind, Phase};
    let fake = FakeGitHub::start().await;
    let github = client(&fake, TOKEN);
    let path = "repos/acme/widgets/issues";
    for body in ["{}", "null", r#"{"errors":[]}"#, r#"{"items":{}}"#, "true"] {
        fake.answer_next("GET", path, 200, body);
        let error = github.list(&scope("acme/widgets"), path).await.unwrap_err();
        assert!(
            !error.transient && error.message.contains("not a list"),
            "{body}: {error}"
        );
    }
    for body in ["[]", r#"{"items":[]}"#, r#"{"check_runs":[]}"#] {
        fake.answer_next("GET", path, 200, body);
        assert!(github
            .list(&scope("acme/widgets"), path)
            .await
            .unwrap()
            .is_empty());
    }
    fake.fault(Fault::new(
        "GET",
        path,
        Phase::Before,
        FaultKind::Status {
            status: 200,
            message: None,
            headers: vec![("link".into(), r#"<not an absolute URL>; rel="next""#.into())],
        },
    ));
    let error = github.get(&scope("acme/widgets"), path).await.unwrap_err();
    assert!(!error.transient && error.message.contains("next-page URL"));
}

#[tokio::test]
async fn injected_delays_wait_once_in_the_selected_phase() {
    use crate::testing::{Fault, FaultKind, Phase};

    async fn until(phase: Phase, waiting_for: &str, ready: impl Fn() -> bool) {
        let started = std::time::Instant::now();
        while !ready() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{phase:?}: waiting for {waiting_for}"
            );
            tokio::task::yield_now().await;
        }
    }

    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let github = client(&fake, TOKEN);
    tokio::time::pause();
    // Keep virtual time under the test's control while loopback I/O advances.
    let awake = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    for phase in [Phase::Before, Phase::After] {
        let before = fake.tasks().len();
        fake.fault(Fault::new(
            "POST",
            "tasks",
            phase,
            FaultKind::Delay { delay_ms: 1000 },
        ));
        let pending = tokio::spawn({
            let github = github.clone();
            async move {
                github
                    .post(
                        &scope("acme/widgets"),
                        "agents/repos/acme/widgets/tasks",
                        &serde_json::json!({"prompt": "delayed"}),
                    )
                    .await
            }
        });
        until(phase, "fault selection", || fake.faults().is_empty()).await;
        if phase == Phase::After {
            until(phase, "the effect", || fake.tasks().len() == before + 1).await;
        } else {
            assert_eq!(fake.tasks().len(), before);
        }
        assert!(!pending.is_finished());
        // Tokio timers round their deadlines up to the next millisecond.
        tokio::time::advance(Duration::from_millis(1001)).await;
        until(phase, "the response after one delay", || {
            pending.is_finished()
        })
        .await;
        pending.await.unwrap().unwrap();
        assert_eq!(fake.tasks().len(), before + 1);
    }
    awake.abort();
    let _ = awake.await;
}

#[tokio::test]
async fn lists_follow_pages_up_to_the_limit_and_pin_the_version() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let author = User::new(1, "alice");
    for index in 0..250 {
        fake.open_issue("acme/widgets", &format!("issue {index}"), &author);
    }
    let github = client(&fake, TOKEN);
    let issues = github
        .list(
            &scope("acme/widgets"),
            "repos/acme/widgets/issues?state=open",
        )
        .await
        .unwrap();
    assert_eq!(issues.len(), 250);
    let requests = fake.requests();
    assert_eq!(requests.len(), 3, "three pages of 100");
    assert!(requests
        .iter()
        .all(|request| request.api_version.as_deref() == Some(API_VERSION)));

    let limited = GitHubClient::new(
        GitHubClientOptions {
            max_pages: 2,
            ..GitHubClientOptions::for_api(&fake.api_url()).unwrap()
        },
        Arc::new(StaticToken::new(TOKEN)),
    )
    .unwrap();
    let error = limited
        .list(
            &scope("acme/widgets"),
            "repos/acme/widgets/issues?state=open",
        )
        .await
        .unwrap_err();
    assert!(!error.transient && error.message.contains("longer than 2 pages"));
}

#[tokio::test]
async fn refusals_gone_objects_and_lost_connections_are_classified() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let github = client(&fake, TOKEN);
    let repo = scope("acme/widgets");
    assert_eq!(
        github
            .get_optional(&repo, "repos/acme/widgets/issues/99")
            .await
            .unwrap(),
        None
    );
    let refused = client(&fake, "wrong-token")
        .get(&repo, "repos/acme/widgets")
        .await
        .unwrap_err();
    assert!(refused.is_unauthorized() && !refused.transient);

    fake.fail("GET", "repos/acme/widgets", 502, &[], 1);
    let failed = github.get(&repo, "repos/acme/widgets").await.unwrap_err();
    assert!(failed.transient && failed.status == Some(502));
    assert_eq!(
        github.get(&repo, "repos/acme/widgets").await.unwrap()["full_name"],
        "acme/widgets"
    );

    // Nothing listens on the port of a dropped listener.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let lost = GitHubClient::new(
        GitHubClientOptions::for_api(&format!("http://{closed}/")).unwrap(),
        Arc::new(StaticToken::new(TOKEN)),
    )
    .unwrap()
    .get(&repo, "repos/acme/widgets")
    .await
    .unwrap_err();
    assert!(lost.transient && lost.status.is_none());
}

#[tokio::test]
async fn paths_and_links_cannot_leave_the_api() {
    let fake = FakeGitHub::start().await;
    let github = client(&fake, TOKEN);
    assert!(github.url("https://elsewhere.test/steal").is_err());
    assert!(github.url("repos/acme/widgets").is_ok());
    let base = GitHubClient::new(
        GitHubClientOptions::for_api("https://ghes.example.com/api/v3/").unwrap(),
        Arc::new(StaticToken::new(TOKEN)),
    )
    .unwrap();
    assert_eq!(
        base.url("/repos/a/b").unwrap().as_str(),
        "https://ghes.example.com/api/v3/repos/a/b"
    );
    assert!(base
        .check_origin(&Url::parse("https://ghes.example.com/other").unwrap())
        .is_err());
}

#[tokio::test]
async fn the_fake_starts_agent_tasks_and_dispatches_declared_workflows() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.set_default_branch("acme/widgets", "trunk");
    fake.add_workflow(
        "acme/widgets",
        "pr-design-reviewer.lock.yml",
        &["pr_url", "call_id"],
    );
    let github = client(&fake, TOKEN);
    let repo = scope("acme/widgets");
    assert_eq!(
        github.get(&repo, "repos/acme/widgets").await.unwrap()["default_branch"],
        "trunk"
    );
    let task = github
        .post(
            &repo,
            "agents/repos/acme/widgets/tasks",
            &serde_json::json!({"prompt": "Fix it\n\ncall_1", "custom_agent": "issue-fixer"}),
        )
        .await
        .unwrap();
    assert!(task["id"].as_str().unwrap().starts_with("agent-task-"));
    assert_eq!(fake.tasks()[0]["custom_agent"], "issue-fixer");
    let empty = github
        .post(
            &repo,
            "agents/repos/acme/widgets/tasks",
            &serde_json::json!({}),
        )
        .await
        .unwrap_err();
    assert_eq!(empty.status, Some(422));

    let dispatch = |file: &str, inputs: Value| {
        let github = github.clone();
        let repo = repo.clone();
        let path = format!("repos/acme/widgets/actions/workflows/{file}/dispatches");
        async move {
            github
                .post(
                    &repo,
                    &path,
                    &serde_json::json!({"ref": "trunk", "inputs": inputs}),
                )
                .await
        }
    };
    assert_eq!(
        dispatch(
            "pr-design-reviewer.lock.yml",
            serde_json::json!({"pr_url": "u"})
        )
        .await
        .unwrap(),
        Value::Null
    );
    assert_eq!(
        dispatch("missing.yml", serde_json::json!({}))
            .await
            .unwrap_err()
            .status,
        Some(404)
    );
    let undeclared = dispatch(
        "pr-design-reviewer.lock.yml",
        serde_json::json!({"other": "x"}),
    )
    .await
    .unwrap_err();
    assert!(undeclared.status == Some(422) && !undeclared.transient);
    assert_eq!(
        fake.dispatches("acme/widgets"),
        vec![
            serde_json::json!({"workflow": "pr-design-reviewer.lock.yml", "ref": "trunk", "inputs": {"pr_url": "u"}})
        ]
    );
}

#[tokio::test]
async fn the_fake_loses_answers_after_their_effect_and_can_hide_what_they_made() {
    use crate::testing::{Fault, FaultKind, Phase};
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let github = client(&fake, TOKEN);
    let repo = scope("acme/widgets");
    let start = |prompt: &str| {
        let (github, repo) = (github.clone(), repo.clone());
        let body = serde_json::json!({"prompt": prompt});
        async move {
            github
                .post(&repo, "agents/repos/acme/widgets/tasks", &body)
                .await
        }
    };
    // Refused before the effect: nothing is made.
    fake.fault(Fault::new(
        "POST",
        "agents/repos/acme/widgets/tasks",
        Phase::Before,
        FaultKind::status(403),
    ));
    assert_eq!(start("refused").await.unwrap_err().status, Some(403));
    assert!(fake.tasks().is_empty());
    // Made, then the answer is lost, and the list does not show it yet.
    fake.fault(
        Fault::new(
            "POST",
            "agents/repos/acme/widgets/tasks",
            Phase::After,
            FaultKind::status(502),
        )
        .hiding(),
    );
    let lost = start("made but lost").await.unwrap_err();
    assert!(lost.transient && lost.status == Some(502), "{lost:?}");
    let made = fake.tasks()[0]["id"].as_str().unwrap().to_owned();
    let listed = github
        .get(&repo, "agents/repos/acme/widgets/tasks")
        .await
        .unwrap();
    assert_eq!(listed["tasks"], serde_json::json!([]));
    let detail = github
        .get(&repo, &format!("agents/repos/acme/widgets/tasks/{made}"))
        .await
        .unwrap();
    assert_eq!(detail["id"], made.as_str());
    fake.reveal();
    let listed = github
        .get(&repo, "agents/repos/acme/widgets/tasks")
        .await
        .unwrap();
    assert_eq!(listed["tasks"][0]["id"], made.as_str());
    // A dropped connection after the effect is a transient failure too.
    fake.fault(Fault::new(
        "POST",
        "agents/repos/acme/widgets/tasks",
        Phase::After,
        FaultKind::Disconnect,
    ));
    assert!(start("dropped").await.unwrap_err().transient);
    assert_eq!(fake.tasks().len(), 2);
    // A malformed answer fails the request; the task was made.
    fake.fault(Fault::new(
        "POST",
        "agents/repos/acme/widgets/tasks",
        Phase::After,
        FaultKind::Malformed,
    ));
    assert!(start("malformed").await.is_err());
    assert_eq!(fake.tasks().len(), 3);
    // A delay answers as usual, later.
    fake.fault(Fault::new(
        "GET",
        "repos/acme/widgets",
        Phase::Before,
        FaultKind::Delay { delay_ms: 150 },
    ));
    let started = std::time::Instant::now();
    github.get(&repo, "repos/acme/widgets").await.unwrap();
    assert!(started.elapsed() >= std::time::Duration::from_millis(150));
    assert!(fake.faults().is_empty());
    let statuses: Vec<u16> = fake
        .requests()
        .iter()
        .map(|request| request.status)
        .collect();
    assert_eq!(&statuses[..2], &[403, 502]);
}

#[tokio::test]
async fn agent_tasks_follow_githubs_limit_shape_and_naming() {
    let fake = FakeGitHub::start().await;
    let id = fake.add_repository("acme/widgets");
    let user = crate::testing::User::new(77, "starter");
    fake.add_token("sim-token", &user);
    let github = client(&fake, "sim-token");
    let repo = scope("acme/widgets");
    let too_long = "x".repeat(crate::testing::MAX_TASK_PROMPT_CHARS + 1);
    let refused = github
        .post(
            &repo,
            "agents/repos/acme/widgets/tasks",
            &serde_json::json!({"prompt": too_long}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.status, Some(400));
    assert!(refused
        .message
        .contains("exceeds maximum length of 30000 characters"));
    fake.summarize_task_names(Some("Implementing the requested change"));
    let task = github
        .post(
            &repo,
            "agents/repos/acme/widgets/tasks",
            &serde_json::json!({"prompt": "Fix the widget\n\nDetails"}),
        )
        .await
        .unwrap();
    assert_eq!(task["name"], "Implementing the requested change");
    assert_eq!(task["state"], "queued");
    assert_eq!(task["repository"], serde_json::json!({"id": id}));
    assert_eq!(task["creator"], serde_json::json!({"id": 77}));
    assert_eq!(task["session_count"], 1);
    // The test view keeps the request with the task's identity.
    assert_eq!(fake.tasks()[0]["prompt"], "Fix the widget\n\nDetails");
    assert_eq!(fake.tasks()[0]["repository"], "acme/widgets");
    let task_id = task["id"].as_str().unwrap();
    let artifacts = serde_json::json!([{"type": "pull", "provider": "github", "data": {"id": 5}}]);
    fake.set_task_state(task_id, "completed", Some(artifacts.clone()));
    let read = github
        .get(&repo, &format!("agents/repos/acme/widgets/tasks/{task_id}"))
        .await
        .unwrap();
    assert_eq!(
        (&read["state"], &read["artifacts"]),
        (&"completed".into(), &artifacts)
    );
}

#[tokio::test]
async fn a_held_route_answers_only_when_released_after_its_effect() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    let github = client(&fake, TOKEN);
    let release = fake.hold("POST", "agents/repos/acme/widgets/tasks");
    let pending = tokio::spawn({
        let github = github.clone();
        async move {
            github
                .post(
                    &scope("acme/widgets"),
                    "agents/repos/acme/widgets/tasks",
                    &serde_json::json!({"prompt": "held"}),
                )
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while fake.tasks().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // Other routes still answer.
    github
        .get(&scope("acme/widgets"), "repos/acme/widgets")
        .await
        .unwrap();
    assert!(!pending.is_finished());
    release.notify_one();
    let task = pending.await.unwrap().unwrap();
    assert_eq!(task["name"], "held");
}

#[tokio::test]
async fn a_dispatch_queues_a_run_and_its_webhook_event() {
    let fake = FakeGitHub::start().await;
    fake.add_repository("acme/widgets");
    fake.add_workflow("acme/widgets", "ci.yml", &[]);
    let github = client(&fake, TOKEN);
    let repo = scope("acme/widgets");
    let details = github
        .post(
            &repo,
            "repos/acme/widgets/actions/workflows/ci.yml/dispatches",
            &serde_json::json!({"ref": "main", "return_run_details": true}),
        )
        .await
        .unwrap();
    let run = details["workflow_run_id"].as_u64().unwrap();
    assert!(details["html_url"]
        .as_str()
        .unwrap()
        .ends_with(&run.to_string()));
    let read = github
        .get(&repo, &format!("repos/acme/widgets/actions/runs/{run}"))
        .await
        .unwrap();
    assert_eq!(
        (&read["status"], &read["event"]),
        (&"queued".into(), &"workflow_dispatch".into())
    );
    let events = fake.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "workflow_run");
    assert_eq!(events[0].1["action"], "requested");
    assert_eq!(events[0].1["workflow_run"]["id"], run);
    assert!(fake.take_events().is_empty());
}
