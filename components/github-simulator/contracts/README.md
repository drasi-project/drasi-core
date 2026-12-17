# Contract fixtures

GitHub's answers to the REST operations and GraphQL queries that Drasi's
GitHub components use.
`tests/contracts.rs` checks the simulator's fake GitHub against them, so the
fake can't drift from GitHub in a way those components would notice. Nothing
here contacts GitHub.

## Layout

| Directory | Holds |
|---|---|
| `observed/` | Answers recorded from api.github.com, redacted. |
| `documented/` | Shapes written from GitHub's REST reference (`openapi-example`) or GraphQL reference (`graphql-reference`), or derived from a recording (`derived`), for operations with no recording yet. |

When both directories have a fixture, `observed/` wins, so a recording replaces
a documented shape by being added.

Each fixture is JSON:

```json
{
  "provenance": {"source": "live api.github.com", "recorded": "2026-11-17", "api_version": "2022-11-28"},
  "request": {"method": "GET", "path": "repos/{owner}/{repo}/issues/360", "query": ""},
  "response": {"status": 200, "headers": {"link": "<...>; rel=\"next\""}, "body": {}}
}
```

## The fixtures

| Fixture | Operation | Read or sent by | Source |
|---|---|---|---|
| `issue.json` | `GET /repos/{o}/{r}/issues/{n}` | source, bootstrap | observed |
| `issues-list.json` | `GET /repos/{o}/{r}/issues` | bootstrap | derived from `issue.json` |
| `pull.json` | `GET /repos/{o}/{r}/pulls/{n}` | source, bootstrap | observed |
| `pulls-list.json` | `GET /repos/{o}/{r}/pulls` | bootstrap | derived from `pull.json` |
| `commit-pulls.json` | `GET /repos/{o}/{r}/commits/{sha}/pulls` | source | derived from `pull.json` |
| `pull-reviews.json` | `GET /repos/{o}/{r}/pulls/{n}/reviews` | source, bootstrap | documented |
| `check-runs.json` | `GET /repos/{o}/{r}/commits/{sha}/check-runs` | source, bootstrap | observed |
| `combined-status.json` | `GET /repos/{o}/{r}/commits/{sha}/status` | source, bootstrap | observed |
| `issue-comments.json` | `GET /repos/{o}/{r}/issues/{n}/comments`; its items are `GET …/issues/comments/{id}` | source | observed |
| `workflow-run.json` | `GET /repos/{o}/{r}/actions/runs/{id}` | source | documented |
| `owner-repositories.json` | `GET /orgs/{o}/repos`, `GET /users/{o}/repos` | source (`owner/*`) | derived from `pull.json` |
| `repository.json` | `GET /repos/{o}/{r}` | the reaction | derived from `pull.json` |
| `hook-deliveries.json` | `GET /repos/{o}/{r}/hooks/{id}/deliveries` (and the App's and an organization's) | source recovery | observed |
| `hook-deliveries-page-param.json` | the same with `page`: refused, `422` | source recovery | observed |
| `hook-delivery.json` | `GET …/deliveries/{id}` | source recovery | documented |
| `installation.json` | `GET /repos/{o}/{r}/installation`, `/orgs/{o}/installation`, `/users/{o}/installation` | `drasi.identity-provider/github-app` | documented |
| `access-token.json` | `POST /app/installations/{id}/access_tokens` | `drasi.identity-provider/github-app` | documented |
| `agent-task-post.json` | `POST /agents/repos/{o}/{r}/tasks` | the reaction | documented |
| `agent-task-get.json` | `GET /agents/repos/{o}/{r}/tasks/{id}` | the reaction | observed |
| `workflow-dispatch.json` | `POST /repos/{o}/{r}/actions/workflows/{file}/dispatches`: `204` | the reaction | documented |
| `workflow-dispatch-run-details.json` | the same with `return_run_details: true`: `200` | the reaction | documented |
| `pull-review-comments.json` | `GET /repos/{o}/{r}/pulls/{n}/comments`; its items are `GET …/pulls/comments/{id}` | source, bootstrap | documented |
| `milestones.json` | `GET /repos/{o}/{r}/milestones?state=open`; its items are `GET …/milestones/{n}` and an issue's `milestone` | source, bootstrap | documented |
| `release.json` | `GET /repos/{o}/{r}/releases/{id}` and `…/releases/latest` | source, bootstrap | documented |
| `release-latest-none.json` | `…/releases/latest` without a release: `404` | bootstrap | documented |
| `issue-parent-none.json` | `GET /repos/{o}/{r}/issues/{n}/parent` without a parent: `404` (with one, the parent, checked against `issue.json`) | source | documented |
| `graphql-closing-issues.json` | GraphQL `ClosingIssues`: the issues a pull request closes | source | documented |
| `graphql-closing-issues-missing.json` | the same for a pull request that doesn't exist: `null` and a `NOT_FOUND` error | source | documented |
| `graphql-open-pull-request-links.json` | GraphQL `OpenPullRequestLinks`: a page of open pull requests' closing issues and review threads | bootstrap | documented |
| `graphql-open-issue-parents.json` | GraphQL `OpenIssueParents`: a page of open issues' parents | bootstrap | documented |
| `graphql-release-commit.json` | GraphQL `ReleaseCommit`: the commit a release's tag points to | source, bootstrap | documented |

"The reaction" is Agent Activator's GitHub reaction. "Bootstrap" includes the
source's whole reads, which read what the bootstrap provider reads.

The REST shapes of `pull-review-comments.json`, `milestones.json`,
`release.json` and the two `404`s were checked against the schemas of
`@octokit/openapi-types` 26.0.0, which is generated from GitHub's OpenAPI
description. A GraphQL answer's shape is the query's selection set; its
fixtures add GitHub's conventions: `fullDatabaseId` is a `BigInt` sent as a
string, and a missing object is `null` with a `NOT_FOUND` error in a `200`.

## What the tests check

For each operation, the tests set up the fake, send the request and check the
answer against the fixture:

- **Status.** The same as the fixture's.
- **Fields.** Every field of the answer is a field of the fixture's body,
  with a type the fixture gives it. `null` fits any type, either way. An
  array item fits if it fits one of the fixture's items.
- **Reads.** The fields a client reads are in the fixture's body and in the
  answer. The few a client reads only when present (such as an issue's
  `milestone`) must be in the fixture.
- **Paging.** A delivery log's `Link` header names the same relations as the
  recording, with a `cursor`, and `page` is refused with `422`.
- **GraphQL.** The same checks, on the whole answer (`data`, and `errors`
  when there are some). The recorder's query documents must be the reader's
  (`reader::queries`), so a recording is of what the source runs.

The fake returns a subset of GitHub's fields, so these checks don't require
every field of the fixture.

## Provenance and redaction

The observed fixtures come from drasi-workgraph-dev's simulator
(`tools/github-simulator/contracts/recorded/` at `faa4a2739`). Its maintainer
recorded them read-only from api.github.com on 2026-11-17, against
`drasi-project/drasi-workgraph-dev`, with `X-GitHub-Api-Version: 2022-11-28`;
`agent-task-get.json` was observed on 2026-11-19. Personal text, URLs, logins,
signatures and payloads are replaced with placeholders. Keys, value types and
nulls are kept.

## Recording again

`record.mjs` records the GET operations above into `observed/`, redacted,
with the API version Drasi's client pins (`2026-03-10`), and the GraphQL
queries through `gh api graphql`:

```sh
node contracts/record.mjs --repo OWNER/REPO --issue N --pull N --sha SHA --run ID --hook ID --tag TAG
```

`--pull` should name a pull request with review comments that closes an
issue, and `--tag` a published release's tag. `release.json` is recorded
from `releases/latest`, which answers the same shape.

It needs an authenticated `gh` and contacts GitHub, so run it only when that
is authorized. It reads only. A fixture whose value isn't given is skipped,
and so is a refused read. Review every file it writes before committing.

To try it without GitHub, point it at the simulator with
`--api http://127.0.0.1:PORT/ --token sim-token --output /tmp/recorded`.

## Follow-ups

- **Re-record at API version `2026-03-10`.** The observed fixtures are at
  `2022-11-28`. This needs the user's authorization to contact GitHub.
- **Record what `gh` can't.** That's the App's operations, which need a JWT,
  and the writes: agent tasks and dispatches. Confirm `return_run_details`
  in particular.
- **Compare whole shapes.** WorkGraph's simulator returned every field
  GitHub does and compared shapes exactly. This fake returns the fields Drasi
  reads, so the checks require only that what it returns is GitHub's.
- **Record the GraphQL queries and the new REST reads.** Their fixtures
  are documented shapes. In particular, confirm that `reviewThreads
  { totalCount }` needs no `first`, and that `fullDatabaseId` is a string.
- **Validate against GitHub's OpenAPI description.** WorkGraph's
  `validate.mjs` checked requests and answers against
  `github/rest-api-description`. Fetching that description contacts GitHub too.
