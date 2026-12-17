// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Labels and element IDs of the GitHub domain model
//! (`components/sources/github/DOMAIN-MODEL.md`). An object's node is keyed
//! by its kind and GitHub ID, a shared node (a user, organization, commit or
//! label) by its identity, an event's node by its delivery ID, and a
//! relation by its label and the nodes it joins, so reading the same object
//! or receiving the same delivery again yields the same elements.

/// Node and relation labels.
pub mod label {
    /// A repository.
    pub const REPOSITORY: &str = "Repository";
    /// An issue (not a pull request).
    pub const ISSUE: &str = "Issue";
    /// A pull request.
    pub const PULL_REQUEST: &str = "PullRequest";
    /// A comment on an issue or pull request.
    pub const ISSUE_COMMENT: &str = "IssueComment";
    /// A pull request review.
    pub const PULL_REQUEST_REVIEW: &str = "PullRequestReview";
    /// A comment on a line or file of a pull request's diff.
    pub const PULL_REQUEST_REVIEW_COMMENT: &str = "PullRequestReviewComment";
    /// A check run on an open pull request's head commit.
    pub const CHECK_RUN: &str = "CheckRun";
    /// A workflow run.
    pub const WORKFLOW_RUN: &str = "WorkflowRun";
    /// A release.
    pub const RELEASE: &str = "Release";
    /// A milestone.
    pub const MILESTONE: &str = "Milestone";
    /// An account that acts, or owns a repository and is not an organization.
    pub const USER: &str = "User";
    /// An organization that owns a repository.
    pub const ORGANIZATION: &str = "Organization";
    /// A commit, in one repository.
    pub const COMMIT: &str = "Commit";
    /// A repository's label.
    pub const LABEL: &str = "Label";
    /// Every event node.
    pub const GITHUB_EVENT: &str = "GitHubEvent";
    /// A `pull_request` delivery.
    pub const PULL_REQUEST_EVENT: &str = "PullRequestEvent";
    /// An `issues` delivery.
    pub const ISSUES_EVENT: &str = "IssuesEvent";
    /// An `issue_comment` delivery.
    pub const ISSUE_COMMENT_EVENT: &str = "IssueCommentEvent";
    /// A `pull_request_review` delivery.
    pub const PULL_REQUEST_REVIEW_EVENT: &str = "PullRequestReviewEvent";
    /// A `pull_request_review_comment` delivery.
    pub const PULL_REQUEST_REVIEW_COMMENT_EVENT: &str = "PullRequestReviewCommentEvent";
    /// A `workflow_run` delivery.
    pub const WORKFLOW_RUN_EVENT: &str = "WorkflowRunEvent";
    /// A `release` delivery.
    pub const RELEASE_EVENT: &str = "ReleaseEvent";
    /// A `sub_issues` delivery.
    pub const SUB_ISSUES_EVENT: &str = "SubIssuesEvent";
    /// A `push` delivery.
    pub const PUSH_EVENT: &str = "PushEvent";
    /// A review of a pull request: `PullRequestReview` to `PullRequest`.
    pub const REVIEWS: &str = "REVIEWS";
    /// A check on a pull request's head: `CheckRun` to `PullRequest`.
    pub const CHECKS: &str = "CHECKS";
    /// What an event is about: an event node to its object's node, or a
    /// push's to the commit it pushed.
    pub const ABOUT: &str = "ABOUT";
    /// An object in its repository.
    pub const IN_REPOSITORY: &str = "IN_REPOSITORY";
    /// A repository to its owner.
    pub const OWNED_BY: &str = "OWNED_BY";
    /// A comment to its issue or pull request.
    pub const COMMENTS_ON: &str = "COMMENTS_ON";
    /// A review comment to its review.
    pub const IN_REVIEW: &str = "IN_REVIEW";
    /// A review comment to the comment it replies to.
    pub const REPLIES_TO: &str = "REPLIES_TO";
    /// A pull request to an issue it closes.
    pub const CLOSES: &str = "CLOSES";
    /// A sub-issue to its parent.
    pub const SUB_ISSUE_OF: &str = "SUB_ISSUE_OF";
    /// An object to its author.
    pub const AUTHORED_BY: &str = "AUTHORED_BY";
    /// An issue or pull request to an assignee.
    pub const ASSIGNED_TO: &str = "ASSIGNED_TO";
    /// A pull request to a requested reviewer.
    pub const REQUESTS_REVIEW_FROM: &str = "REQUESTS_REVIEW_FROM";
    /// A workflow run to who triggered it.
    pub const TRIGGERED_BY: &str = "TRIGGERED_BY";
    /// A pull request to its head commit.
    pub const HAS_HEAD: &str = "HAS_HEAD";
    /// A check run or workflow run to the commit it ran on.
    pub const RAN_ON: &str = "RAN_ON";
    /// A release to the commit its tag points to.
    pub const TARGETS: &str = "TARGETS";
    /// An issue or pull request to a label it carries.
    pub const HAS_LABEL: &str = "HAS_LABEL";
    /// An issue or pull request to its milestone.
    pub const IN_MILESTONE: &str = "IN_MILESTONE";
}

/// The kinds of GitHub object the model keeps a node for, keyed by GitHub ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectKind {
    /// An issue.
    Issue,
    /// A pull request.
    PullRequest,
    /// An issue or pull request comment.
    IssueComment,
    /// A pull request review.
    PullRequestReview,
    /// A pull request review comment.
    PullRequestReviewComment,
    /// A check run.
    CheckRun,
    /// A workflow run.
    WorkflowRun,
    /// A repository.
    Repository,
    /// A release.
    Release,
    /// A milestone.
    Milestone,
}

impl ObjectKind {
    /// Every kind.
    pub const ALL: [Self; 10] = [
        Self::Issue,
        Self::PullRequest,
        Self::IssueComment,
        Self::PullRequestReview,
        Self::PullRequestReviewComment,
        Self::CheckRun,
        Self::WorkflowRun,
        Self::Repository,
        Self::Release,
        Self::Milestone,
    ];

    /// The element ID prefix of the kind, as `X-GitHub-Event` names it.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::PullRequest => "pull_request",
            Self::IssueComment => "issue_comment",
            Self::PullRequestReview => "pull_request_review",
            Self::PullRequestReviewComment => "pull_request_review_comment",
            Self::CheckRun => "check_run",
            Self::WorkflowRun => "workflow_run",
            Self::Repository => "repository",
            Self::Release => "release",
            Self::Milestone => "milestone",
        }
    }

    /// The kind's node label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Issue => label::ISSUE,
            Self::PullRequest => label::PULL_REQUEST,
            Self::IssueComment => label::ISSUE_COMMENT,
            Self::PullRequestReview => label::PULL_REQUEST_REVIEW,
            Self::PullRequestReviewComment => label::PULL_REQUEST_REVIEW_COMMENT,
            Self::CheckRun => label::CHECK_RUN,
            Self::WorkflowRun => label::WORKFLOW_RUN,
            Self::Repository => label::REPOSITORY,
            Self::Release => label::RELEASE,
            Self::Milestone => label::MILESTONE,
        }
    }

    /// The element ID of the object with GitHub ID `id`.
    pub fn element_id(self, id: u64) -> String {
        format!("{}:{id}", self.prefix())
    }

    /// The kind and GitHub ID an object element ID names.
    pub fn parse(element_id: &str) -> Option<(Self, u64)> {
        let (prefix, id) = element_id.split_once(':')?;
        let kind = Self::ALL.into_iter().find(|kind| kind.prefix() == prefix)?;
        Some((kind, id.parse().ok()?))
    }
}

/// The webhook events the model keeps event nodes for, with their object's
/// kind (`None` for `push`, whose event node is about a commit) and the event
/// node's label.
pub const EVENTS: [(&str, Option<ObjectKind>, &str); 9] = [
    (
        "pull_request",
        Some(ObjectKind::PullRequest),
        label::PULL_REQUEST_EVENT,
    ),
    ("issues", Some(ObjectKind::Issue), label::ISSUES_EVENT),
    (
        "issue_comment",
        Some(ObjectKind::IssueComment),
        label::ISSUE_COMMENT_EVENT,
    ),
    (
        "pull_request_review",
        Some(ObjectKind::PullRequestReview),
        label::PULL_REQUEST_REVIEW_EVENT,
    ),
    (
        "pull_request_review_comment",
        Some(ObjectKind::PullRequestReviewComment),
        label::PULL_REQUEST_REVIEW_COMMENT_EVENT,
    ),
    (
        "workflow_run",
        Some(ObjectKind::WorkflowRun),
        label::WORKFLOW_RUN_EVENT,
    ),
    ("release", Some(ObjectKind::Release), label::RELEASE_EVENT),
    (
        "sub_issues",
        Some(ObjectKind::Issue),
        label::SUB_ISSUES_EVENT,
    ),
    ("push", None, label::PUSH_EVENT),
];

/// The event node label of webhook event `event`, if the model keeps event
/// nodes for it.
pub fn event_label(event: &str) -> Option<&'static str> {
    EVENTS
        .iter()
        .find(|(name, _, _)| *name == event)
        .map(|(_, _, label)| *label)
}

/// The element ID of the event node of delivery `delivery`.
pub fn event(delivery: &str) -> String {
    format!("event:{delivery}")
}

/// The element ID of the `ABOUT` relation of delivery `delivery`.
pub fn about(delivery: &str) -> String {
    format!("about:{delivery}")
}

/// The element ID of the `User` node of account `id`.
pub fn user(id: u64) -> String {
    format!("user:{id}")
}

/// The element ID of the `Organization` node of organization `id`.
pub fn organization(id: u64) -> String {
    format!("organization:{id}")
}

/// The element ID of the `Commit` node of commit `sha` in repository
/// `repository` (its GitHub ID).
pub fn commit(repository: u64, sha: &str) -> String {
    format!("commit:{repository}:{sha}")
}

/// The element ID of the `Label` node of label `id`.
pub fn label_node(id: u64) -> String {
    format!("label:{id}")
}

/// The element ID of the `REVIEWS` relation of review `review`.
pub fn reviews(review: u64) -> String {
    format!("reviews:{review}")
}

/// The element ID of the `CHECKS` relation from check run `check_run` to
/// pull request `pull_request` (GitHub IDs).
pub fn checks(check_run: u64, pull_request: u64) -> String {
    format!("checks:{check_run}:{pull_request}")
}

/// The element ID of the `IN_REPOSITORY` relation from node `from`.
pub fn in_repository(from: &str) -> String {
    format!("in_repository:{from}")
}

/// The element ID of the `OWNED_BY` relation of repository `repository`.
pub fn owned_by(repository: u64) -> String {
    format!("owned_by:{repository}")
}

/// The element ID of the `COMMENTS_ON` relation from comment node `from`.
pub fn comments_on(from: &str) -> String {
    format!("comments_on:{from}")
}

/// The element ID of the `IN_REVIEW` relation of review comment `comment`.
pub fn in_review(comment: u64) -> String {
    format!("in_review:{comment}")
}

/// The element ID of the `REPLIES_TO` relation of review comment `comment`.
pub fn replies_to(comment: u64) -> String {
    format!("replies_to:{comment}")
}

/// The element ID of the `CLOSES` relation from pull request `pull_request`
/// to issue `issue` (GitHub IDs).
pub fn closes(pull_request: u64, issue: u64) -> String {
    format!("closes:{pull_request}:{issue}")
}

/// The element ID of the `SUB_ISSUE_OF` relation of sub-issue `issue`.
pub fn sub_issue_of(issue: u64) -> String {
    format!("sub_issue_of:{issue}")
}

/// The element ID of the `AUTHORED_BY` relation from node `from`.
pub fn authored_by(from: &str) -> String {
    format!("authored_by:{from}")
}

/// The element ID of the `ASSIGNED_TO` relation from node `from` to user
/// `user`.
pub fn assigned_to(from: &str, user: u64) -> String {
    format!("assigned_to:{from}:{user}")
}

/// The element ID of the `REQUESTS_REVIEW_FROM` relation from pull request
/// `pull_request` to user `user`.
pub fn requests_review_from(pull_request: u64, user: u64) -> String {
    format!("requests_review_from:{pull_request}:{user}")
}

/// The element ID of the `TRIGGERED_BY` relation of workflow run `run`.
pub fn triggered_by(run: u64) -> String {
    format!("triggered_by:{run}")
}

/// The element ID of the `HAS_HEAD` relation of pull request `pull_request`.
pub fn has_head(pull_request: u64) -> String {
    format!("has_head:{pull_request}")
}

/// The element ID of the `RAN_ON` relation from run node `from`.
pub fn ran_on(from: &str) -> String {
    format!("ran_on:{from}")
}

/// The element ID of the `TARGETS` relation of release `release`.
pub fn targets(release: u64) -> String {
    format!("targets:{release}")
}

/// The element ID of the `HAS_LABEL` relation from node `from` to label
/// `label`.
pub fn has_label(from: &str, label: u64) -> String {
    format!("has_label:{from}:{label}")
}

/// The element ID of the `IN_MILESTONE` relation from node `from`.
pub fn in_milestone(from: &str) -> String {
    format!("in_milestone:{from}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_ids_round_trip_and_events_have_labels() {
        for kind in ObjectKind::ALL {
            assert_eq!(ObjectKind::parse(&kind.element_id(42)), Some((kind, 42)));
        }
        assert_eq!(ObjectKind::parse("event:abc"), None);
        assert_eq!(ObjectKind::parse("issue:x"), None);
        assert_eq!(ObjectKind::parse("user:7"), None);
        assert_eq!(event_label("push"), Some(label::PUSH_EVENT));
        assert_eq!(event_label("sub_issues"), Some(label::SUB_ISSUES_EVENT));
        assert_eq!(event_label("check_run"), None);
        assert_eq!(event("g-1"), "event:g-1");
        assert_eq!(checks(7, 9), "checks:7:9");
        assert_eq!(in_repository("issue:42"), "in_repository:issue:42");
        assert_eq!(commit(3, "abc"), "commit:3:abc");
    }
}
