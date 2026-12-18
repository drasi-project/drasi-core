// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reads GitHub's current state into the domain model, through a
//! [`GitHubClient`]. An object that is gone (404, 410, or 301 for an issue
//! transferred away) reads as `None`.

use crate::{
    auth::TokenScope,
    model::{self, github_id, ObjectRead, RepositoryRef},
    repository::{RepositoryName, RepositorySelector},
    rest::{GitHubClient, GitHubError},
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The GraphQL documents the reader runs, as `(operation, document)`: each
/// names its operation, so a server can tell them apart. IDs are read as
/// `fullDatabaseId`, the REST ID as a `BigInt` string.
pub mod queries {
    /// The issues one pull request closes.
    pub const CLOSING_ISSUES: (&str, &str) = (
        "ClosingIssues",
        "query ClosingIssues($owner: String!, $name: String!, $number: Int!, $cursor: String) { \
         repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
         fullDatabaseId closingIssuesReferences(first: 100, after: $cursor) { \
         pageInfo { hasNextPage endCursor } nodes { fullDatabaseId } } } } }",
    );
    /// A page of a repository's open pull requests: the issues each closes,
    /// and how many review threads it has.
    pub const OPEN_PULL_REQUEST_LINKS: (&str, &str) = (
        "OpenPullRequestLinks",
        "query OpenPullRequestLinks($owner: String!, $name: String!, $cursor: String) { \
         repository(owner: $owner, name: $name) { \
         pullRequests(states: OPEN, first: 50, after: $cursor) { \
         pageInfo { hasNextPage endCursor } \
         nodes { number fullDatabaseId reviewThreads { totalCount } \
         closingIssuesReferences(first: 25) { \
         pageInfo { hasNextPage endCursor } nodes { fullDatabaseId } } } } } }",
    );
    /// A page of a repository's open issues, with each one's parent.
    pub const OPEN_ISSUE_PARENTS: (&str, &str) = (
        "OpenIssueParents",
        "query OpenIssueParents($owner: String!, $name: String!, $cursor: String) { \
         repository(owner: $owner, name: $name) { \
         issues(states: OPEN, first: 100, after: $cursor) { \
         pageInfo { hasNextPage endCursor } \
         nodes { number fullDatabaseId parent { fullDatabaseId } } } } }",
    );
    /// The commit a release's tag points to.
    pub const RELEASE_COMMIT: (&str, &str) = (
        "ReleaseCommit",
        "query ReleaseCommit($owner: String!, $name: String!, $tag: String!) { \
         repository(owner: $owner, name: $name) { release(tagName: $tag) { \
         tagCommit { oid } } } }",
    );
}

/// The issues a pull request closes, as GraphQL's
/// `closingIssuesReferences` gives them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingIssues {
    /// The pull request's GitHub ID.
    pub pull_request: u64,
    /// The issues' GitHub IDs.
    pub issues: Vec<u64>,
}

/// An open pull request's links, from a whole read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestLinks {
    /// Its number.
    pub number: u64,
    /// The issues it closes.
    pub closing: ClosingIssues,
    /// How many review threads it has: none means no review comments.
    pub review_threads: u64,
}

/// An open issue and its parent, from a whole read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueParent {
    /// Its number.
    pub number: u64,
    /// Its GitHub ID.
    pub id: u64,
    /// Its parent's GitHub ID.
    pub parent: Option<u64>,
}

/// A repository's open issues, and how many comments each open issue and
/// pull request has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IssueListing {
    /// The open issues (pull requests excluded).
    pub issues: Vec<ObjectRead>,
    /// The number of comments of each open issue and pull request, by number.
    pub comments: BTreeMap<u64, u64>,
}

/// Reads objects and repositories.
#[derive(Clone, Debug)]
pub struct Reader {
    client: GitHubClient,
}

impl Reader {
    /// A reader using `client`.
    pub fn new(client: GitHubClient) -> Self {
        Self { client }
    }

    /// The client.
    pub fn client(&self) -> &GitHubClient {
        &self.client
    }

    fn scope(repository: &RepositoryRef) -> Result<TokenScope, GitHubError> {
        repository
            .name()
            .map(TokenScope::Repository)
            .map_err(|error| GitHubError::refused(format!("{error:#}")))
    }

    /// The scope of a read that follows links out of the repository (the
    /// issues a pull request closes, an issue's parent): the owner's, so a
    /// token restricted by repository still reaches every served
    /// repository of that owner the link can name. A link to another owner
    /// is outside any one installation token.
    fn link_scope(repository: &RepositoryRef) -> Result<TokenScope, GitHubError> {
        repository
            .name()
            .map(|name| TokenScope::Owner(name.owner().to_owned()))
            .map_err(|error| GitHubError::refused(format!("{error:#}")))
    }

    fn path(repository: &RepositoryRef, suffix: &str) -> String {
        format!("repos/{}/{suffix}", repository.full_name)
    }

    /// The repository named `name`, or `None` when it doesn't exist or the
    /// token can't see it.
    ///
    /// # Errors
    ///
    /// Returns any other [`GitHubError`].
    pub async fn repository(
        &self,
        name: &RepositoryName,
    ) -> Result<Option<RepositoryRef>, GitHubError> {
        Ok(self
            .repository_json(name)
            .await?
            .as_ref()
            .and_then(RepositoryRef::from_json))
    }

    /// The repository named `name` as read, with its owner, or `None` when it
    /// doesn't exist or the token can't see it.
    ///
    /// # Errors
    ///
    /// Returns any other [`GitHubError`].
    pub async fn repository_read(
        &self,
        name: &RepositoryName,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .repository_json(name)
            .await?
            .as_ref()
            .and_then(model::repository))
    }

    async fn repository_json(&self, name: &RepositoryName) -> Result<Option<Value>, GitHubError> {
        self.client
            .get_optional(
                &TokenScope::Repository(name.clone()),
                &format!("repos/{}/{}", name.owner(), name.name()),
            )
            .await
    }

    /// The repositories `selector` names that exist: the one repository, or
    /// every visible repository of the owner (an organization's, else a user's,
    /// including private personal repositories accessible to the token).
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn repositories(
        &self,
        selector: &RepositorySelector,
    ) -> Result<Vec<RepositoryRef>, GitHubError> {
        Ok(self
            .repository_jsons(selector)
            .await?
            .iter()
            .filter_map(RepositoryRef::from_json)
            .collect())
    }

    /// The repositories `selector` names that exist, as read, with their
    /// owners.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn repository_reads(
        &self,
        selector: &RepositorySelector,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        Ok(self
            .repository_jsons(selector)
            .await?
            .iter()
            .filter_map(model::repository)
            .collect())
    }

    async fn repository_jsons(
        &self,
        selector: &RepositorySelector,
    ) -> Result<Vec<Value>, GitHubError> {
        match selector {
            RepositorySelector::Repository(name) => {
                Ok(self.repository_json(name).await?.into_iter().collect())
            }
            RepositorySelector::Owner(owner) => {
                let scope = TokenScope::Owner(owner.clone());
                let listed = match self
                    .client
                    .list(&scope, &format!("orgs/{owner}/repos?type=all"))
                    .await
                {
                    Err(error) if error.status == Some(404) => {
                        let mut public = self
                            .client
                            .list(&scope, &format!("users/{owner}/repos?type=owner"))
                            .await?;
                        let accessible =
                            match self.client.list(&scope, "user/repos?visibility=all").await {
                                Err(error) if error.status == Some(403) && !error.transient => {
                                    self.client
                                        .list(&scope, "installation/repositories")
                                        .await?
                                }
                                other => other?,
                            };
                        public.extend(accessible);
                        let mut seen = std::collections::BTreeSet::new();
                        public.retain(|repository| {
                            repository["id"].as_u64().is_some_and(|id| seen.insert(id))
                        });
                        public
                    }
                    other => other?,
                };
                Ok(listed
                    .into_iter()
                    .filter(|repository| {
                        RepositoryRef::from_json(repository)
                            .is_some_and(|reference| reference.owner().eq_ignore_ascii_case(owner))
                    })
                    .collect())
            }
        }
    }

    /// Issue `number`. A pull request's issue reads as `None`: pull requests
    /// have nodes of their own.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn issue(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("issues/{number}")),
            )
            .await?
            .and_then(|issue| model::issue(repository, &issue)))
    }

    /// Pull request `number`, with its reviews and its head's checks.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn pull_request(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        let Some(pull) = self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("pulls/{number}")),
            )
            .await?
        else {
            return Ok(None);
        };
        self.with_reviews_and_checks(repository, &pull).await
    }

    /// A pull request already read (from a list), with its reviews and its
    /// head's checks.
    async fn with_reviews_and_checks(
        &self,
        repository: &RepositoryRef,
        pull: &Value,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        let scope = Self::scope(repository)?;
        let Some(number) = pull["number"].as_u64() else {
            return Ok(None);
        };
        let reviews = self
            .client
            .list(
                &scope,
                &Self::path(repository, &format!("pulls/{number}/reviews")),
            )
            .await?;
        let (runs, statuses) = match pull["head"]["sha"].as_str() {
            Some(sha) => self.checks(repository, sha).await?,
            None => (Vec::new(), Vec::new()),
        };
        Ok(model::pull_request(
            repository, pull, &reviews, &runs, &statuses,
        ))
    }

    /// The check runs and commit statuses of commit `sha`.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn checks(
        &self,
        repository: &RepositoryRef,
        sha: &str,
    ) -> Result<(Vec<Value>, Vec<Value>), GitHubError> {
        let scope = Self::scope(repository)?;
        let runs = self
            .client
            .list(
                &scope,
                &Self::path(repository, &format!("commits/{sha}/check-runs")),
            )
            .await?;
        let statuses = self
            .client
            .list(
                &scope,
                &Self::path(repository, &format!("commits/{sha}/statuses")),
            )
            .await?;
        Ok((runs, statuses))
    }

    /// Comment `id`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn issue_comment(
        &self,
        repository: &RepositoryRef,
        id: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("issues/comments/{id}")),
            )
            .await?
            .and_then(|comment| {
                let (number, pull_request) = model::comment_parent(&comment)?;
                model::issue_comment(repository, &comment, number, pull_request)
            }))
    }

    /// Workflow run `id`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn workflow_run(
        &self,
        repository: &RepositoryRef,
        id: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("actions/runs/{id}")),
            )
            .await?
            .and_then(|run| model::workflow_run(repository, &run)))
    }

    /// Review comment `id`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn review_comment(
        &self,
        repository: &RepositoryRef,
        id: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("pulls/comments/{id}")),
            )
            .await?
            .and_then(|comment| model::review_comment(repository, &comment)))
    }

    /// The comments of issue or pull request `number`.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`].
    pub async fn issue_comments(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("issues/{number}/comments")),
            )
            .await?
            .iter()
            .filter_map(|comment| {
                let (_, pull_request) = model::comment_parent(comment)?;
                model::issue_comment(repository, comment, number, pull_request)
            })
            .collect())
    }

    /// The review comments of pull request `number`.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`].
    pub async fn review_comments(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("pulls/{number}/comments")),
            )
            .await?
            .iter()
            .filter_map(|comment| model::review_comment(repository, comment))
            .collect())
    }

    /// Release `id`, with the commit its tag points to once published.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn release(
        &self,
        repository: &RepositoryRef,
        id: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        let release = self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("releases/{id}")),
            )
            .await?;
        self.with_tag_commit(repository, release).await
    }

    /// The repository's latest release, if it has one.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn latest_release(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        let release = self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, "releases/latest"),
            )
            .await?;
        self.with_tag_commit(repository, release).await
    }

    async fn with_tag_commit(
        &self,
        repository: &RepositoryRef,
        release: Option<Value>,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        let Some(release) = release else {
            return Ok(None);
        };
        let target = match release["tag_name"].as_str() {
            Some(tag) if release["draft"] != true => self.tag_commit(repository, tag).await?,
            _ => None,
        };
        Ok(model::release(repository, &release, target.as_deref()))
    }

    /// The commit tag `tag` points to, if the tag exists.
    ///
    /// # Errors
    ///
    /// Returns the query's [`GitHubError`].
    pub async fn tag_commit(
        &self,
        repository: &RepositoryRef,
        tag: &str,
    ) -> Result<Option<String>, GitHubError> {
        let data = self
            .graphql(
                repository,
                Self::scope(repository)?,
                queries::RELEASE_COMMIT,
                json!({"tag": tag}),
            )
            .await?;
        Ok(data["repository"]["release"]["tagCommit"]["oid"]
            .as_str()
            .map(str::to_owned))
    }

    /// Milestone `number`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn milestone(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Option<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("milestones/{number}")),
            )
            .await?
            .and_then(|milestone| model::milestone(repository, &milestone)))
    }

    /// Every open milestone.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`].
    pub async fn open_milestones(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, "milestones?state=open"),
            )
            .await?
            .iter()
            .filter_map(|milestone| model::milestone(repository, milestone))
            .collect())
    }

    /// The issues pull request `number` closes, or `None` when it doesn't
    /// exist.
    ///
    /// # Errors
    ///
    /// Returns the query's [`GitHubError`].
    pub async fn closing_issues(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Option<ClosingIssues>, GitHubError> {
        let scope = Self::link_scope(repository)?;
        let mut cursor = Value::Null;
        let mut result: Option<ClosingIssues> = None;
        for _ in 0..self.client.options().max_pages {
            let data = self
                .graphql(
                    repository,
                    scope.clone(),
                    queries::CLOSING_ISSUES,
                    json!({"number": number, "cursor": cursor}),
                )
                .await?;
            let pull = &data["repository"]["pullRequest"];
            let Some(page) = closing(pull) else {
                return Ok(None);
            };
            match &mut result {
                Some(result) => result.issues.extend(page.issues),
                None => result = Some(page),
            }
            match next_cursor(&pull["closingIssuesReferences"], &cursor)? {
                Some(next) => cursor = next.into(),
                None => return Ok(result),
            }
        }
        Err(GitHubError::refused(format!(
            "the closing issues of pull request {number} are more than {} pages",
            self.client.options().max_pages
        )))
    }

    /// The open pull requests' links: the issues each closes, and how many
    /// review threads each has.
    ///
    /// # Errors
    ///
    /// Returns the first failed query's [`GitHubError`].
    pub async fn open_pull_request_links(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Vec<PullRequestLinks>, GitHubError> {
        let mut links = Vec::new();
        let mut incomplete = std::collections::BTreeSet::new();
        self.graphql_pages(
            repository,
            Self::link_scope(repository)?,
            queries::OPEN_PULL_REQUEST_LINKS,
            "pullRequests",
            |pull| {
                if let (Some(number), Some(closing)) = (pull["number"].as_u64(), closing(pull)) {
                    if pull["closingIssuesReferences"]["pageInfo"]["hasNextPage"] == true {
                        incomplete.insert(number);
                    }
                    links.push(PullRequestLinks {
                        number,
                        closing,
                        review_threads: pull["reviewThreads"]["totalCount"]
                            .as_u64()
                            .unwrap_or_default(),
                    });
                }
            },
        )
        .await?;
        for link in &mut links {
            if incomplete.contains(&link.number) {
                link.closing = self
                    .closing_issues(repository, link.number)
                    .await?
                    .ok_or_else(|| {
                        GitHubError::refused(
                            "a pull request disappeared while reading its closing issues",
                        )
                    })?;
            }
        }
        Ok(links)
    }

    /// Issue `number`'s parent's GitHub ID, or `None` without one.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn parent(
        &self,
        repository: &RepositoryRef,
        number: u64,
    ) -> Result<Option<u64>, GitHubError> {
        Ok(self
            .client
            .get_optional(
                &Self::link_scope(repository)?,
                &Self::path(repository, &format!("issues/{number}/parent")),
            )
            .await?
            .and_then(|parent| parent["id"].as_u64()))
    }

    /// The open issues' parents.
    ///
    /// # Errors
    ///
    /// Returns the first failed query's [`GitHubError`].
    pub async fn open_issue_parents(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Vec<IssueParent>, GitHubError> {
        let mut parents = Vec::new();
        self.graphql_pages(
            repository,
            Self::link_scope(repository)?,
            queries::OPEN_ISSUE_PARENTS,
            "issues",
            |issue| {
                if let (Some(number), Some(id)) = (
                    issue["number"].as_u64(),
                    github_id(&issue["fullDatabaseId"]),
                ) {
                    parents.push(IssueParent {
                        number,
                        id,
                        parent: github_id(&issue["parent"]["fullDatabaseId"]),
                    });
                }
            },
        )
        .await?;
        Ok(parents)
    }

    /// Runs `query` on `repository` (its `$owner` and `$name`) with
    /// `variables`.
    async fn graphql(
        &self,
        repository: &RepositoryRef,
        scope: TokenScope,
        (operation, query): (&str, &str),
        mut variables: Value,
    ) -> Result<Value, GitHubError> {
        let name = repository
            .name()
            .map_err(|error| GitHubError::refused(format!("{error:#}")))?;
        variables["owner"] = name.owner().into();
        variables["name"] = name.name().into();
        self.client
            .graphql(&scope, operation, query, variables)
            .await
    }

    /// Runs a paged query, `$cursor` after `$cursor`, over the repository's
    /// `connection`, for at most the client's page limit.
    async fn graphql_pages(
        &self,
        repository: &RepositoryRef,
        scope: TokenScope,
        query: (&str, &str),
        connection: &str,
        mut each: impl FnMut(&Value),
    ) -> Result<(), GitHubError> {
        let mut cursor = Value::Null;
        for _ in 0..self.client.options().max_pages {
            let data = self
                .graphql(repository, scope.clone(), query, json!({"cursor": cursor}))
                .await?;
            let page = &data["repository"][connection];
            for node in page["nodes"].as_array().into_iter().flatten() {
                each(node);
            }
            if page.is_null() && data["repository"].is_null() {
                return Ok(());
            }
            match next_cursor(page, &cursor)? {
                Some(next) => cursor = next.into(),
                None => return Ok(()),
            }
        }
        Err(GitHubError::refused(format!(
            "the {connection} of {} are more than {} pages",
            repository.full_name,
            self.client.options().max_pages
        )))
    }

    /// Every open issue (pull requests excluded), and how many comments each
    /// open issue and pull request has, from one list.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`].
    pub async fn open_issue_listing(
        &self,
        repository: &RepositoryRef,
    ) -> Result<IssueListing, GitHubError> {
        let mut listing = IssueListing::default();
        for item in self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, "issues?state=open"),
            )
            .await?
        {
            if let Some(number) = item["number"].as_u64() {
                listing
                    .comments
                    .insert(number, item["comments"].as_u64().unwrap_or_default());
            }
            listing.issues.extend(model::issue(repository, &item));
        }
        Ok(listing)
    }

    /// Every open issue (pull requests excluded), from one list.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`].
    pub async fn open_issues(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        Ok(self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, "issues?state=open"),
            )
            .await?
            .iter()
            .filter_map(|issue| model::issue(repository, issue))
            .collect())
    }

    /// Every open pull request, with its reviews and its head's checks.
    ///
    /// # Errors
    ///
    /// Returns the first failed request's [`GitHubError`].
    pub async fn open_pull_requests(
        &self,
        repository: &RepositoryRef,
    ) -> Result<Vec<ObjectRead>, GitHubError> {
        let pulls = self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, "pulls?state=open"),
            )
            .await?;
        let mut reads = Vec::with_capacity(pulls.len());
        for pull in &pulls {
            if let Some(read) = self.with_reviews_and_checks(repository, pull).await? {
                reads.push(read);
            }
        }
        Ok(reads)
    }

    /// The numbers of the open pull requests whose head is commit `sha`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn pull_requests_with_head(
        &self,
        repository: &RepositoryRef,
        sha: &str,
    ) -> Result<Vec<u64>, GitHubError> {
        Ok(self
            .client
            .list(
                &Self::scope(repository)?,
                &Self::path(repository, &format!("commits/{sha}/pulls")),
            )
            .await?
            .iter()
            .filter(|pull| pull["state"] == "open" && pull["head"]["sha"].as_str() == Some(sha))
            .filter_map(|pull| pull["number"].as_u64())
            .collect())
    }
}

#[cfg(test)]
mod tests;

fn next_cursor<'a>(page: &'a Value, current: &Value) -> Result<Option<&'a str>, GitHubError> {
    match page["pageInfo"]["hasNextPage"].as_bool() {
        Some(false) => Ok(None),
        Some(true) => page["pageInfo"]["endCursor"]
            .as_str()
            .filter(|next| !next.is_empty() && current.as_str() != Some(*next))
            .map(Some)
            .ok_or_else(|| GitHubError::refused("the GraphQL page has no advancing endCursor")),
        None => Err(GitHubError::refused("the GraphQL page has no hasNextPage")),
    }
}

/// A pull request's closing references, from a GraphQL pull request with
/// `fullDatabaseId` and `closingIssuesReferences`.
fn closing(pull: &Value) -> Option<ClosingIssues> {
    Some(ClosingIssues {
        pull_request: github_id(&pull["fullDatabaseId"])?,
        issues: pull["closingIssuesReferences"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|issue| github_id(&issue["fullDatabaseId"]))
            .collect(),
    })
}
