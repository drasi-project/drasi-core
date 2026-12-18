// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! State the model derives so simple conditions need no aggregation: a pull
//! request's overall check status and its review decision.

use serde_json::Value;
use std::collections::BTreeMap;

/// A head commit's checks, summarized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckSummary {
    /// `failed` if any check failed, else `pending` if any has not finished,
    /// else `passed`; `none` without checks.
    pub status: &'static str,
    /// The names of the failed checks.
    pub failed: Vec<String>,
}

/// Summarizes the checks of one commit: the latest run of each check-run
/// name (by run ID), and the newest status of each commit-status context
/// (by status ID). Check-run names and status contexts are separate
/// namespaces, even when their text is the same. A run that has not completed
/// is pending; one that completed with `success`, `neutral` or `skipped`
/// passed, and any other conclusion failed. A status of `success` passed,
/// `pending` is pending, and `error` or `failure` failed.
pub fn check_summary(runs: &[Value], statuses: &[Value]) -> CheckSummary {
    let mut latest = BTreeMap::<(&str, &str), (u64, &'static str)>::new();
    for run in runs {
        let Some(name) = run["name"].as_str() else {
            continue;
        };
        let id = run["id"].as_u64().unwrap_or_default();
        let state = if run["status"] != "completed" {
            "pending"
        } else if matches!(
            run["conclusion"].as_str(),
            Some("success" | "neutral" | "skipped")
        ) {
            "passed"
        } else {
            "failed"
        };
        let key = ("run", name);
        if latest.get(&key).is_none_or(|(seen, _)| id > *seen) {
            latest.insert(key, (id, state));
        }
    }
    for status in statuses {
        if let Some(context) = status["context"].as_str() {
            let key = ("status", context);
            let id = status["id"].as_u64().unwrap_or_default();
            if latest.get(&key).is_none_or(|(seen, _)| id > *seen) {
                let state = match status["state"].as_str() {
                    Some("success") => "passed",
                    Some("pending") => "pending",
                    _ => "failed",
                };
                latest.insert(key, (id, state));
            }
        }
    }
    let mut failed: Vec<String> = latest
        .iter()
        .filter(|(_, (_, state))| *state == "failed")
        .map(|((_, name), _)| (*name).to_owned())
        .collect();
    failed.sort();
    failed.dedup();
    let status = if latest.is_empty() {
        "none"
    } else if !failed.is_empty() {
        "failed"
    } else if latest.values().any(|(_, state)| *state == "pending") {
        "pending"
    } else {
        "passed"
    };
    CheckSummary { status, failed }
}

/// A pull request's reviews, summarized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewSummary {
    /// `changes_requested` if any reviewer's standing review requests
    /// changes, else `approved` if any approves, else `none`.
    pub decision: &'static str,
    /// The reviewers whose standing review approves.
    pub approvals: u64,
}

/// Summarizes reviews, in the order GitHub lists them (oldest first). Each
/// reviewer's standing review is their latest that approves, requests
/// changes or was dismissed; a comment-only review leaves it as it was, and a
/// dismissed one withdraws it. Reviewers are told apart by user ID.
pub fn review_summary(reviews: &[Value]) -> ReviewSummary {
    let mut standing = BTreeMap::<u64, &'static str>::new();
    for review in reviews {
        let Some(reviewer) = review["user"]["id"].as_u64() else {
            continue;
        };
        match review["state"]
            .as_str()
            .map(str::to_ascii_uppercase)
            .as_deref()
        {
            Some("APPROVED") => {
                standing.insert(reviewer, "approved");
            }
            Some("CHANGES_REQUESTED") => {
                standing.insert(reviewer, "changes_requested");
            }
            Some("DISMISSED") => {
                standing.remove(&reviewer);
            }
            _ => {}
        }
    }
    let approvals = standing
        .values()
        .filter(|state| **state == "approved")
        .count() as u64;
    let decision = if standing.values().any(|state| *state == "changes_requested") {
        "changes_requested"
    } else if approvals > 0 {
        "approved"
    } else {
        "none"
    };
    ReviewSummary {
        decision,
        approvals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(id: u64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({"id": id, "name": name, "status": status, "conclusion": conclusion})
    }

    #[test]
    fn each_check_counts_its_latest_run_or_newest_status() {
        let summary = check_summary(
            &[
                run(1, "build", "completed", Some("failure")),
                run(3, "build", "completed", Some("success")),
                run(2, "lint", "in_progress", None),
            ],
            &[json!({"context": "ci/jenkins", "state": "success"})],
        );
        assert_eq!(
            summary,
            CheckSummary {
                status: "pending",
                failed: vec![]
            }
        );
        let summary = check_summary(
            &[run(5, "test", "completed", Some("timed_out"))],
            &[json!({"context": "deploy", "state": "pending"})],
        );
        assert_eq!(summary.status, "failed");
        assert_eq!(summary.failed, vec!["test".to_owned()]);
        assert_eq!(check_summary(&[], &[]).status, "none");
        assert_eq!(
            check_summary(&[run(1, "a", "completed", Some("skipped"))], &[]).status,
            "passed"
        );
    }

    #[test]
    fn run_names_and_status_contexts_are_independent_and_status_ids_choose_the_latest() {
        for (run_conclusion, status_state) in [
            ("success", "failure"),
            ("failure", "success"),
            ("failure", "failure"),
        ] {
            let summary = check_summary(
                &[run(1, "build", "completed", Some(run_conclusion))],
                &[json!({"id": 1, "context": "build", "state": status_state})],
            );
            assert_eq!(summary.status, "failed");
            assert_eq!(summary.failed, ["build"]);
        }
        let summary = check_summary(
            &[run(1, "build", "completed", Some("success"))],
            &[
                json!({"id": 3, "context": "build", "state": "pending"}),
                json!({"id": 2, "context": "build", "state": "success"}),
                json!({"id": 1, "context": "build", "state": "failure"}),
            ],
        );
        assert_eq!(summary.status, "pending");
        assert!(summary.failed.is_empty());
    }

    #[test]
    fn each_reviewers_standing_review_decides() {
        let review = |user: u64, state: &str| json!({"user": {"id": user}, "state": state});
        let summary = review_summary(&[
            review(1, "CHANGES_REQUESTED"),
            review(1, "COMMENTED"),
            review(2, "APPROVED"),
        ]);
        assert_eq!(summary.decision, "changes_requested");
        assert_eq!(summary.approvals, 1);
        let summary = review_summary(&[
            review(1, "CHANGES_REQUESTED"),
            review(1, "APPROVED"),
            review(2, "APPROVED"),
            review(2, "DISMISSED"),
        ]);
        assert_eq!(summary.decision, "approved");
        assert_eq!(summary.approvals, 1);
        assert_eq!(review_summary(&[review(3, "COMMENTED")]).decision, "none");
        assert_eq!(
            review_summary(&[review(3, "approved")]).decision,
            "approved"
        );
    }
}
