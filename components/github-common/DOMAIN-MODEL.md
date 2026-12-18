# GitHub domain model

The GitHub source (`drasi.source/github`) and its paired bootstrap provider
(`drasi.bootstrap-provider/github-coordinated`) write GitHub into the graph as the
nodes and relations below. This document is their contract: queries, and
hosts that compile their own forms into queries, rely on the labels,
properties and element IDs it names. Both components produce them through
`drasi-github-common`, so a snapshot and the live stream always agree.

## Summary

- **Objects are nodes keyed by their GitHub ID.** Each repository, issue, pull
  request, issue comment, pull request review, review comment, check run,
  workflow run, release and milestone is one node. Every event about it
  updates that node from GitHub's current state, read from the REST API (and
  from GraphQL for the links REST lacks), so a redelivered or out-of-order
  webhook never moves it backwards. Deleting the object on GitHub deletes the
  node.
- **Shared nodes last while something names them.** Users, organizations,
  commits and labels are one node each, however many objects name them. Each
  stays while a node or relation the source holds names it, and goes with
  the last. A milestone is shared the same way, and also stays while it is
  open.
- **Relations connect them.** Objects are in their repository, which its
  owner owns. Comments, reviews and review comments are on their issue or
  pull request. A pull request has a head commit, which check runs and
  workflow runs ran on, and names the issues it closes. A sub-issue names its
  parent. Objects name their authors, assignees, requested reviewers,
  labels and milestone, and a release the commit it targets.
- **Moments are event nodes.** Each webhook delivery of the nine supported
  events becomes one event node, keyed by its delivery ID
  (`X-GitHub-Delivery`), holding the action and the object's fields as the
  payload states them. A redelivery has the same key and changes nothing. A
  push, which has no object node, has an event node about the commit it
  pushed.
- **Retention bounds the graph.** Event nodes, closed issues and pull
  requests, completed workflow runs, releases and orphaned comments are
  deleted after a configured time.
- **Derived state is computed by the source**, such as a pull request's
  overall check status and review decision, so simple conditions need no
  aggregation.
- **An element's effective time is when the source wrote its last change.**
  A write that leaves an element as it was changes nothing, and a snapshot
  gives each element the time of its last change, as the live stream did, so
  a time condition (`drasi.trueFor`) keeps its clock through a rebuild. A
  change to an existing element is a replacement, never a deletion and an
  insertion.

## Labels and element IDs

### Nodes

| Node | Labels | Element ID | Read from |
|---|---|---|---|
| Repository | `Repository` | `repository:{id}` | `GET /repos/{o}/{r}`, or the owner's repository list |
| Issue | `Issue` | `issue:{id}` | `GET /repos/{o}/{r}/issues/{number}` |
| Pull request | `PullRequest` | `pull_request:{id}` | `GET /repos/{o}/{r}/pulls/{number}`, with its reviews and the checks of its head commit |
| Issue comment | `IssueComment` | `issue_comment:{id}` | `GET /repos/{o}/{r}/issues/comments/{id}` |
| Pull request review | `PullRequestReview` | `pull_request_review:{id}` | its pull request's reviews |
| Review comment | `PullRequestReviewComment` | `pull_request_review_comment:{id}` | `GET /repos/{o}/{r}/pulls/comments/{id}` |
| Check run | `CheckRun` | `check_run:{id}` | the check runs of an open pull request's head commit |
| Workflow run | `WorkflowRun` | `workflow_run:{id}` | `GET /repos/{o}/{r}/actions/runs/{id}` |
| Release | `Release` | `release:{id}` | `GET /repos/{o}/{r}/releases/{id}`, and its tag's commit from GraphQL |
| Milestone | `Milestone` | `milestone:{id}` | `GET /repos/{o}/{r}/milestones/{number}`, and the issues and pull requests in it |
| User | `User` | `user:{id}` | the objects that name the account |
| Organization | `Organization` | `organization:{id}` | the repositories it owns |
| Commit | `Commit` | `commit:{repository id}:{sha}` | the objects that name the commit |
| Label | `Label` | `label:{id}` | the issues and pull requests that carry it |
| Event | `GitHubEvent` and the event's label (below) | `event:{delivery}` | the webhook payload |

### Relations

| Relation | Label | Element ID | From → to |
|---|---|---|---|
| A review of a pull request | `REVIEWS` | `reviews:{review id}` | `PullRequestReview` → `PullRequest` |
| A check on a pull request's head | `CHECKS` | `checks:{check run id}:{pull request id}` | `CheckRun` → `PullRequest` |
| What an event is about | `ABOUT` | `about:{delivery}` | event → its object's node; a `PushEvent` → the `Commit` it pushed |
| In a repository | `IN_REPOSITORY` | `in_repository:{from}` | `Issue`, `PullRequest`, `WorkflowRun`, `Release`, `Commit` → `Repository` |
| A repository's owner | `OWNED_BY` | `owned_by:{repository id}` | `Repository` → `Organization` or `User` |
| A comment's issue or pull request | `COMMENTS_ON` | `comments_on:{from}` | `IssueComment` → `Issue` or `PullRequest`; `PullRequestReviewComment` → `PullRequest` |
| A review comment's review | `IN_REVIEW` | `in_review:{comment id}` | `PullRequestReviewComment` → `PullRequestReview` |
| A reply in a review thread | `REPLIES_TO` | `replies_to:{comment id}` | `PullRequestReviewComment` → `PullRequestReviewComment` |
| An issue a pull request closes | `CLOSES` | `closes:{pull request id}:{issue id}` | `PullRequest` → `Issue` |
| A sub-issue's parent | `SUB_ISSUE_OF` | `sub_issue_of:{issue id}` | `Issue` → `Issue` |
| The author | `AUTHORED_BY` | `authored_by:{from}` | `Issue`, `PullRequest`, `IssueComment`, `PullRequestReview`, `PullRequestReviewComment`, `Release` → `User` |
| An assignee | `ASSIGNED_TO` | `assigned_to:{from}:{user id}` | `Issue`, `PullRequest` → `User` |
| A requested reviewer | `REQUESTS_REVIEW_FROM` | `requests_review_from:{pull request id}:{user id}` | `PullRequest` → `User` |
| Who triggered a run | `TRIGGERED_BY` | `triggered_by:{run id}` | `WorkflowRun` → `User` |
| A pull request's head commit | `HAS_HEAD` | `has_head:{pull request id}` | `PullRequest` → `Commit` |
| The commit a run ran on | `RAN_ON` | `ran_on:{from}` | `CheckRun`, `WorkflowRun` → `Commit` |
| The commit a release's tag points to | `TARGETS` | `targets:{release id}` | `Release` → `Commit` |
| A label an issue or pull request carries | `HAS_LABEL` | `has_label:{from}:{label id}` | `Issue`, `PullRequest` → `Label` |
| The milestone an issue or pull request is in | `IN_MILESTONE` | `in_milestone:{from}` | `Issue`, `PullRequest` → `Milestone` |

`{id}` is the object's GitHub ID (the REST `id`, an integer), `{delivery}`
the delivery's GUID, `{sha}` a full commit SHA, and `{from}` the start
node's element ID, as in `in_repository:issue:42`. Element IDs are scoped by
the source's component ID, so two GitHub sources never collide. A relation
may name a node the source has not written yet (an event whose object is
still being read), or one it does not hold (an issue in a repository it does
not serve); it matches once the node exists.

### Events

| `X-GitHub-Event` | Object label | Event label |
|---|---|---|
| `pull_request` | `PullRequest` | `PullRequestEvent` |
| `issues` | `Issue` | `IssuesEvent` |
| `issue_comment` | `IssueComment` | `IssueCommentEvent` |
| `pull_request_review` | `PullRequestReview` | `PullRequestReviewEvent` |
| `pull_request_review_comment` | `PullRequestReviewComment` | `PullRequestReviewCommentEvent` |
| `workflow_run` | `WorkflowRun` | `WorkflowRunEvent` |
| `release` | `Release` | `ReleaseEvent` |
| `sub_issues` | `Issue` (the sub-issue) | `SubIssuesEvent` |
| `push` | none (`ABOUT` names the commit pushed) | `PushEvent` |

The source also takes `check_run`, `check_suite` and `status` deliveries as
signals to read again the pull requests whose head commit they name,
`repository` deliveries to read the repository again, and `milestone`
deliveries (`created`, `edited`, `closed`, `opened`, `deleted`) to read the
milestone again; they make no event nodes. `ping` is answered and changes
nothing. Other events are acknowledged and ignored. A webhook (or GitHub App)
subscribed to fewer events leaves what they would update as current as the
last whole read (below).

## Properties

Property names are lowerCamelCase. The fields the activation API's GitHub
form names (`githubEvents` in Agent Activator's `api.mjs`) are properties of
the same name, so `where` and `send` map one to one. Times are RFC 3339
strings in UTC; IDs and counts are integers; a value GitHub leaves out is
`null`. People are named by `login` for display and by numeric ID (the
`…Id` properties) for identity: logins can change, IDs cannot. The
properties that name people and labels (`author`, `assignees`, `labels`, …)
stay alongside the relations to their nodes.

Every object node has:

| Property | Value |
|---|---|
| `id` | The GitHub ID |
| `nodeId` | The GraphQL node ID |
| `repository` | `owner/name` |
| `repositoryOwner` | The owner's login |
| `repositoryId` | The repository's ID |
| `url` | The web URL |
| `createdAt`, `updatedAt` | When GitHub created and last changed it, as GitHub reports them; `null` for kinds GitHub gives no such times (reviews, check runs) |

### Repository

Its `repository`, `repositoryOwner` and `repositoryId` name itself. It also
has `name`, `description`, `private`, `visibility` (`public`, `private`,
`internal`), `archived`, `fork`, `defaultBranch`, `topics` (a list) and
`ownerType` (`Organization` or `User`).

### Issue

`number`, `title`, `state` (`open`, `closed`), `stateReason`
(`completed`, `not_planned`, `reopened`, or `null`), `closedAt`, `author`,
`authorId`, `labels` (label names), `assignees` (logins), `milestone`
(title), `issueType` (name). Pull requests are not issues here: they are
`PullRequest` nodes.

### PullRequest

`number`, `title`, `state` (`open`, `closed`), `draft`, `merged`,
`mergedAt`, `closedAt`, `author`, `authorId`, `labels`, `assignees`,
`requestedReviewers` (logins), `base` and `head` (branch names), `baseSha`,
`headSha`, and the derived state:

| Property | Value |
|---|---|
| `checks` | The head commit's overall check status: `failed` if any check failed, else `pending` if any has not finished, else `passed`; `none` without checks. A check is the latest run of each check-run name and the newest status of each commit-status context; `success`, `neutral` and `skipped` pass. |
| `failedChecks` | The names of the failed checks |
| `reviewDecision` | From each reviewer's latest approving, change-requesting or dismissed review: `changes_requested` if any requests changes, else `approved` if any approves, else `none` |
| `approvals` | The number of reviewers whose latest such review approves |

Check-run names and commit-status contexts are separate namespaces. A passing
check run cannot mask a failing status with the same name, or vice versa.
`failedChecks` lists each failed name once, even when both namespaces fail it.

### IssueComment

`number` (of the issue or pull request), `pullRequest` (`true` on a pull
request), `author`, `authorId`, `authorAssociation` (`OWNER`, `MEMBER`,
`COLLABORATOR`, `CONTRIBUTOR`, `NONE`, …), `body`.

### PullRequestReview

`number` and `pullRequestId` (of the pull request), `author`, `authorId`,
`authorAssociation`, `state` (`approved`, `changes_requested`, `commented`,
`dismissed`, `pending`), `body`, `commitId` (the head it reviewed),
`submittedAt`.

### PullRequestReviewComment

A comment on a line or file of a pull request's diff. `number` (of the pull
request), `reviewId` (its review), `inReplyToId` (the comment it replies to,
`null` for a thread's first), `author`, `authorId`, `authorAssociation`,
`body`, `path`, `line` and `startLine` (`null` once the line is outdated),
`side` (`LEFT`, `RIGHT`), `commitId`.

### CheckRun

`name`, `status` (`queued`, `in_progress`, `completed`, …), `conclusion`
(`success`, `failure`, `neutral`, `cancelled`, `skipped`, `timed_out`,
`action_required`, … or `null`), `headSha`, `app` (the app's slug),
`startedAt`, `completedAt`. Check runs are kept for the head commits of open
pull requests the source holds.

### WorkflowRun

`workflow` (the workflow's name), `workflowId`, `title` (the run's display
title), `status`, `conclusion`, `branch`, `headSha`, `triggeringEvent` (the
event that triggered it, such as `push`; not `event`, which an event node uses
for the delivery's event), `runNumber`, `runAttempt`, `actor`, `actorId`,
`pullRequests` (numbers).

### Release

`tag`, `name`, `draft`, `prerelease`, `targetCommitish` (the branch or commit
it was created from), `targetSha` (the commit its tag points to; `null` for a
draft, whose tag does not exist yet), `author`, `authorId`, `publishedAt`.

### Milestone

`number`, `title`, `description`, `state` (`open`, `closed`), `dueOn`,
`closedAt`, `openIssues` and `closedIssues` (how many issues and pull
requests are in it, by state). Its issues and pull requests keep their
`milestone` property (its title) beside their `IN_MILESTONE` relation.

```cypher
MATCH (i:Issue)-[:IN_MILESTONE]->(m:Milestone)
WHERE i.state = 'open' AND 'critical' IN i.labels AND m.state = 'open'
  AND datetime(m.dueOn) < datetime() + duration({days: 2})
RETURN i.url AS url, m.title AS milestone
```

### Shared nodes

Shared nodes carry identity only, the same whichever object names them, so
two objects read at different times never disagree about one. (A
`Milestone` is shared too, with the properties above; a read older than the
one that last changed it never moves it back.)

| Node | Properties |
|---|---|
| `User` | `id`, `nodeId`, `login`, `type` (`User`, `Bot`, `Organization`, `Mannequin`), `url` |
| `Organization` | `id`, `nodeId`, `login`, `url` |
| `Commit` | `sha`, `repository`, `repositoryOwner`, `repositoryId` |
| `Label` | `id`, `nodeId`, `name`, `color`, `description`, `default`, `repository`, `repositoryOwner`, `repositoryId` |

An account that acts (an author, assignee, requested reviewer or run actor)
is a `User` node whatever its type. A repository's owner is an
`Organization` node when GitHub's type says so, and otherwise the same `User`
node its other roles name. A commit is a node per repository, so a fork's
copy is a node of its own; a pull request's head commit is named in the
pull request's (base) repository, as its check runs are.

### Event nodes

Every event node has `delivery` (the GUID), `event` (`pull_request`, …),
`action` (`null` for `push`), `deliveredAt` (when the source received it; for a
delivery recovered from a delivery log, when GitHub attempted it),
`sender` and `senderId` (who caused it), `installationId` (`null` without an
app), `repository`, `repositoryOwner`, `repositoryId` (of the delivery), and
`objectId` (the object's GitHub ID, `null` for `push`).

It also has the object's fields as the payload states them at that moment,
named as on the object's node: for `pull_request`, the `PullRequest`
properties without the derived ones; for `issues`, the `Issue` properties;
for `issue_comment`, the `IssueComment` properties and the issue's `title`;
for `pull_request_review`, the `PullRequestReview` properties; for
`pull_request_review_comment`, the `PullRequestReviewComment` properties and
the pull request's `title`; for `workflow_run`, the `WorkflowRun` properties;
for `release`, the `Release` properties without `targetSha`; for
`sub_issues`, the sub-issue's `Issue` properties, with `subIssueRepository`
(its `owner/name`), `parentNumber`, `parentId` and `parentRepository`. Some
actions add:

| Action | Properties |
|---|---|
| `labeled`, `unlabeled` | `label`: the label added or removed |
| `assigned`, `unassigned` | `assignee`, `assigneeId` |
| `review_requested`, `review_request_removed` | `requestedReviewer` (login, or `null` for a team), `requestedTeam` (slug) |

A `PushEvent` has `ref`, `before`, `after`, `pusher` (login), `url` (the
compare URL), `created`, `deleted`, `forced` and `commits` (the number of
commits). It is `ABOUT` the `after` commit, unless the push deleted the ref.

Event nodes name no users or labels: a payload states a login as it was when
GitHub sent it, which a redelivery could bring back after a rename.

## Relations

| Relation | Read from | Kept up to date by |
|---|---|---|
| `IN_REPOSITORY` | The repository the object was read in | Its object's reads |
| `OWNED_BY` | The repository's `owner` | The repository's reads |
| `COMMENTS_ON` | The comment's issue or pull request number | The comment's reads; it exists while the source holds both ends, and appears when the issue or pull request does |
| `IN_MILESTONE` | The object's `milestone` | Its object's reads; the milestone's own reads keep its node current |
| `IN_REVIEW`, `REPLIES_TO` | The review comment's `pull_request_review_id` and `in_reply_to_id` | The review comment's reads |
| `CLOSES` | GraphQL `closingIssuesReferences`: closing keywords in the description, and issues linked in the Development panel (including one whose branch was created from the issue) | Every `pull_request` delivery, and once more about 30 s after `opened` and `edited`, because GitHub can attach the link a moment late; every whole read, for open pull requests |
| `SUB_ISSUE_OF` | `GET /repos/{o}/{r}/issues/{number}/parent`; GraphQL `parent` | `sub_issues` deliveries (either side's); every whole read, for open issues |
| `AUTHORED_BY`, `ASSIGNED_TO`, `REQUESTS_REVIEW_FROM`, `TRIGGERED_BY`, `HAS_LABEL` | The object's `user`, `assignees`, `requested_reviewers`, `actor` and `labels` | Its object's reads. Requested teams are not modeled. |
| `HAS_HEAD`, `RAN_ON` | The pull request's head SHA; the run's `head_sha` | Their object's reads; a pull request's head moves with `synchronize` |
| `TARGETS` | GraphQL: the commit the release's tag points to | The release's reads |
| `ABOUT` from a `PushEvent` | The payload's `after` | The delivery |

An issue or pull request in another repository, even one the source does not
serve, can be named by `CLOSES` or `SUB_ISSUE_OF`; the relation matches when
the source holds that issue.

A Development-panel link added after the pull request opened may bring no
`pull_request` delivery; `CLOSES` then updates at the pull request's next
`pull_request` delivery or the next whole read.

## Reads and their cost

Users, organizations, labels, commits and every relation but `CLOSES`,
`SUB_ISSUE_OF` and `TARGETS` come from JSON the source already reads, at no
extra cost. The rest:

| Read | When | Cost |
|---|---|---|
| A repository and its owner | Every whole read; a `repository` delivery; the first delivery about a repository since the source started | None at a whole read, which lists the repositories already; otherwise 1 REST request |
| One pull request's closing references | Every `pull_request` delivery, and once more about 30 s after `opened` and `edited` | 1 GraphQL point each |
| Open pull requests' closing references and review threads | Every whole read | 1 GraphQL point per 50 open pull requests |
| One issue's parent | A `sub_issues` delivery | 1 REST request |
| Open issues' parents | Every whole read | 1 GraphQL point per 100 open issues |
| A review comment | A `pull_request_review_comment` delivery | 1 REST request |
| A release and its tag's commit | A `release` delivery | 1 REST request, and 1 GraphQL point once it is published |
| Each repository's latest release | Every whole read | 1 REST request and 1 GraphQL point per repository |
| One milestone | A `milestone` delivery | 1 REST request |
| Open milestones | Every whole read | 1 REST request per 100 open milestones |
| Comments of open issues and pull requests | Every whole read, with `readComments` (the default) | 1 REST request per 100 comments of each open issue or pull request that has any; the listing of open issues counts them, so one without comments costs nothing |
| Review comments of open pull requests | Every whole read, with `readComments` | 1 REST request per 100 review comments of each open pull request with review threads, which the closing-references query counts |

A whole read is the read of every served repository at start (with
`readOnStart`), when a delivery log has a gap, and for a new subscriber's
snapshot. For a very large repository, `readComments: false` leaves comments
to the deliveries that bring them. A comment the source holds that a whole
read no longer lists is read on its own, and goes if GitHub deleted it.
GraphQL has its own budget, counted in points, beside the REST API's: 5,000
points an hour for a token. The source's endpoint for it follows `apiUrl`
(`https://api.github.com/graphql`, or `https://HOST/api/graphql` on GitHub
Enterprise Server). The GitHub App or token needs read access to contents
(releases and tags), issues, pull requests, checks and actions.

## Retention

| What | Kept until |
|---|---|
| Event nodes | `eventRetentionMs` after the source admitted them (default one day) |
| Repositories | The source stops serving them: a repository deleted, or transferred or renamed out of the configured set, goes with every issue and pull request the source holds of it |
| Open issues and pull requests | They close, are deleted, or are transferred away |
| Closed issues and pull requests | `closedRetentionMs` after the source saw them close (default seven days); reopening keeps them |
| Reviews and check runs | Their pull request is deleted, or (check runs) its head moves |
| Comments and review comments | Their issue or pull request is deleted, or the comment is; a comment on an object the source does not hold, `closedRetentionMs` after its last change |
| Workflow runs and releases | `closedRetentionMs` after their last change; every whole read reads each repository's latest release again |
| Milestones | While open, and while an issue or pull request the source holds names them; a closed milestone's own hold ends `closedRetentionMs` after the source saw it close, and a deleted milestone's at once |
| Users, organizations, commits and labels | The last node or relation the source holds that names them goes |
| `CLOSES` and `SUB_ISSUE_OF` | Their start node goes, or a read no longer finds them |

Deleting a node deletes its relations. Retention is measured on the source's
clock, from when it admitted the change, so deliveries recovered after a long
outage are still seen.

## Snapshots

A new subscriber's snapshot is what the source holds once it has read every
served repository again: each repository and its owner; the open issues and
pull requests, with their reviews, head commits and check runs, users,
labels and milestones, their comments and review comments (with
`readComments`), the closing references of the open pull requests and the
parents of the open issues; the open milestones; each repository's latest
release; and whatever deliveries brought that is still retained (closed
issues and pull requests and their comments, workflow runs, releases and
event nodes).

## Writing queries

A condition on what happened matches event nodes; a condition on how things
are matches object nodes, and can be held with `drasi.trueFor`:

```cypher
MATCH (e:PullRequestEvent)
WHERE e.action = 'labeled' AND e.repository = 'drasi-project/drasi-server'
  AND e.label = 'review:design'
RETURN e.url AS url

MATCH (p:PullRequest)
WHERE p.repositoryOwner = 'drasi-project'
  AND drasi.trueFor(p.state = 'open' AND p.draft = false, duration({hours: 24}))
RETURN p.url AS url
```

Relations follow the links between objects:

```cypher
MATCH (p:PullRequest)-[:CLOSES]->(i:Issue)
WHERE p.repository = 'drasi-project/drasi-server' AND p.checks = 'passed'
RETURN i.url AS issue, p.url AS pullRequest

MATCH (s:Issue)-[:SUB_ISSUE_OF]->(epic:Issue)
WHERE epic.repository = 'drasi-project/drasi-server' AND epic.number = 12
  AND s.state = 'open'
RETURN s.url AS url

MATCH (p:PullRequest)-[:HAS_HEAD]->(c:Commit)<-[:RAN_ON]-(r:WorkflowRun)
WHERE p.state = 'open' AND r.conclusion = 'failure'
RETURN p.url AS pullRequest, r.workflow AS workflow
```

For Agent Activator's GitHub form (`{github: {event, action, repository},
where, send, for}`):

- with `action` (one or a list), match the event label and add
  `e.action = …` or `e.action IN […]`; without it, match the object label,
  except `push`, which has only event nodes;
- `repository: owner/name` is `x.repository = 'owner/name'`, and
  `owner/*` is `x.repositoryOwner = 'owner'`;
- each `where` field is the property of the same name; `labels` and
  `assignees` are lists (`'review:design' IN x.labels`), and `label` exists
  only on `labeled` and `unlabeled` event nodes;
- `send` names properties: `RETURN x.url AS url`;
- `for` wraps the condition in `drasi.trueFor(…)`, on object nodes only.

A query's first snapshot holds the event nodes still retained, so a host
that ignores rows already matching at registration calls only for events
after it.
