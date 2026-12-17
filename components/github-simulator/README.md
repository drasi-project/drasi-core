# drasi-github-simulator

A local GitHub for tests and demos of Drasi applications. It serves the part
of GitHub's REST API that Drasi's GitHub components use, sends signed webhook
deliveries to your application when you ask, and lets a test change what
"GitHub" holds, inject faults and inspect everything, without a real GitHub,
credentials or network access.

- [What it does](#what-it-does)
- [Install](#install)
- [Walkthrough](#walkthrough)
- [Configuration](#configuration)
- [The control API](#the-control-api)
- [The REST API](#the-rest-api)
- [Webhook deliveries](#webhook-deliveries)
- [Using it from tests](#using-it-from-tests)
- [Connecting a Drasi host](#connecting-a-drasi-host)
- [Schemas](#schemas)
- [Contracts with GitHub](#contracts-with-github)
- [Limits](#limits)

## What it does

The simulator is one process with one loopback port and two APIs:

- **The REST API** is the GitHub your application talks to: issues, pull
  requests, reviews and review comments, checks, workflow runs, milestones,
  releases, sub-issues, webhook delivery logs, GitHub App installations and
  tokens, workflow dispatches and Copilot agent tasks, plus the GraphQL
  queries the GitHub source runs.
- **The control API** (`/control/...`) is for the test or demo that drives
  it. It makes changes as a user would on github.com, queues the webhook
  deliveries GitHub would send for them, sends those deliveries when asked,
  injects faults, holds answers and reports the state.

```mermaid
flowchart LR
    test["Test or demo"] -- "control API: changes, deliver, faults, holds, state" --> sim
    subgraph sim["drasi-github-simulator (127.0.0.1:port)"]
        gh["Simulated GitHub: repositories, issues, pull requests, runs, tasks, delivery logs"]
        queue["Webhook queue"]
        gh -- "each change queues deliveries" --> queue
    end
    queue -- "signed webhook POSTs, when asked" --> host["Your application, such as a Drasi host with the GitHub source"]
    host -- "REST API: reads, App tokens, dispatches, agent tasks" --> gh
```

Nothing happens on its own: there are no background workers, timers or
automatic deliveries, so a test decides exactly what happens and when. That
is what makes the hard cases reproducible: a lost delivery, a redelivery, a
delivery out of order, a write whose answer is lost, or a request that hangs.

It simulates:

- **Objects.** Repositories with their default branch and owner (an
  organization or a user), issues, pull requests (labels, drafts, merges,
  pushes to the head), comments, reviews and review comments, check runs,
  commit statuses, workflows and workflow runs, pushes, labels, milestones,
  releases, sub-issues, the issues a pull request closes (Development-panel
  links and closing keywords such as `Fixes #2`), and agent tasks.
- **Webhooks.** For every change, the delivery GitHub would send to each
  configured webhook (the App's, a repository's or an organization's), signed
  with its secret, with the headers GitHub sends. Every attempt is recorded in
  that webhook's delivery log, which the REST API serves the way GitHub does.
- **Authentication.** Personal tokens, a GitHub App's JWTs and the
  installation tokens it creates, each limited the way GitHub limits them.
- **Faults.** Error answers, dropped connections, malformed bodies and delays,
  before a request takes effect or after it (the change is made, then the
  answer is lost), lists that lag behind writes, and answers held until
  released.

It does not simulate GitHub's web interface, GraphQL beyond the four queries
the GitHub source runs, git itself, merges and
branch protection, Actions running anything, rate limits (a fault can stand in
for one), or any REST operation outside the [REST API](#the-rest-api) list
(those answer `404`). Everything is kept in memory and lost when it stops.

## Install

You need Rust 1.95.0. The workspace's `rust-toolchain.toml` pins it, so with
[rustup](https://rustup.rs) the right toolchain is installed on first use.
The simulator is part of the drasi-core workspace:

```sh
git clone https://github.com/drasi-project/drasi-core.git
cd drasi-core
cargo build --locked -p drasi-github-simulator            # target/debug/drasi-github-simulator
cargo build --locked --release -p drasi-github-simulator  # target/release/drasi-github-simulator
```

Or install it on your `PATH` (in `~/.cargo/bin`):

```sh
cargo install --locked --path components/github-simulator
```

To use it from another repository's tests, such as Agent Activator's, build
it once in a drasi-core checkout and tell the tests where it is:

```sh
cargo build --locked -p drasi-github-simulator --manifest-path ../drasi-core/Cargo.toml
export DRASI_GITHUB_SIMULATOR=$PWD/../drasi-core/target/debug/drasi-github-simulator
```

[Using it from tests](#using-it-from-tests) shows how a test starts it. A Rust
project can instead depend on the crate (`drasi-github-simulator`, path
`components/github-simulator`) and run it in-process.

Run it with a configuration file, or none:

```text
drasi-github-simulator [CONFIG.json]
drasi-github-simulator --check-config CONFIG.json
drasi-github-simulator --help | --version
```

The first line it prints is JSON with the two base URLs, which share one port:

```json
{"apiUrl":"http://127.0.0.1:51477/","controlUrl":"http://127.0.0.1:51477/control/"}
```

It runs until Ctrl-C or SIGTERM. Without a configuration it starts empty on a
free port, with the user `octocat`, the API token `sim-token` and the control
token `sim-control-token`. It listens only on loopback and sends webhooks only
to loopback addresses. Give it only test credentials.

## Walkthrough

This session uses [`examples/config.json`](examples/config.json): one
repository, `acme/widgets`, with a workflow, two users, and a repository
webhook to `http://127.0.0.1:8080/webhook`. The outputs are from a real run;
IDs, GUIDs, SHAs and times differ in yours.

**1. Start a receiver and the simulator.** Your application would receive the
webhooks. [`examples/receiver.py`](examples/receiver.py) stands in for it: it
prints each delivery, checks its signature and answers `204`.

```sh
python3 components/github-simulator/examples/receiver.py            # terminal 1
cargo run --locked -q -p drasi-github-simulator -- \
  components/github-simulator/examples/config.json                    # terminal 2
```

```json
{"apiUrl":"http://127.0.0.1:51477/","controlUrl":"http://127.0.0.1:51477/control/"}
```

In a third terminal:

```sh
API=http://127.0.0.1:51477; C=$API/control
A="Authorization: Bearer sim-control-token"   # the control API
T="Authorization: Bearer sim-token"           # the REST API, as octocat
```

**2. Open a pull request.** The answer is the pull request as the REST API
shows it, and the deliveries the change queued:

```sh
curl -s -H "$A" -X POST $C/repos/acme/widgets/pulls -d '{"title": "Refactor the widget", "head": "refactor"}'
```

```json
{
  "deliveries": [1],
  "object": {
    "assignees": [],
    "base": {"ref": "main", "sha": "0000000000000000000000000000000000000000"},
    "body": null,
    "closed_at": null,
    "comments": 0,
    "created_at": "2026-12-15T15:13:00Z",
    "draft": false,
    "head": {"ref": "refactor", "sha": "6013edebc3d5488bae2021f7d08ced9575806df5"},
    "html_url": "https://github.test/acme/widgets/pull/1",
    "id": 1003,
    "labels": [],
    "merged": false,
    "merged_at": null,
    "milestone": null,
    "node_id": "PR_1003",
    "number": 1,
    "requested_reviewers": [],
    "review_comments": 0,
    "state": "open",
    "title": "Refactor the widget",
    "updated_at": "2026-12-15T15:13:00Z",
    "user": {"html_url": "https://github.test/octocat", "id": 1, "login": "octocat", "node_id": "U_1", "type": "User"}
  }
}
```

**3. Label it.** Issues and pull requests share numbers, as on GitHub; the
issues API labels both:

```sh
curl -s -H "$A" -X POST $C/repos/acme/widgets/issues/1/labels -d '{"labels": ["review:design"]}' \
  | jq '{deliveries, labels: [.object.labels[].name]}'
```

```json
{"deliveries": [2], "labels": ["review:design"]}
```

**4. Look at the queue.** Nothing has been sent:

```sh
curl -s -H "$A" $C/webhooks | jq -c '.deliveries[] | {id, event, action, state, guid}'
```

```json
{"id":1,"event":"pull_request","action":"opened","state":"pending","guid":"b4950f28-b58a-4096-a0d1-086e38cb7c9f"}
{"id":2,"event":"pull_request","action":"labeled","state":"pending","guid":"86e71fd0-ca55-4c32-a22e-24a96109d488"}
```

**5. Deliver.** Every pending delivery is sent, in order. The answer is
`200` when each receiver answered 2xx, else `502`, with each delivery's
attempts. The receiver prints:

```sh
curl -s -H "$A" -X POST $C/webhooks/deliver > /dev/null
```

```text
pull_request.opened b4950f28-b58a-4096-a0d1-086e38cb7c9f signature ok
pull_request.labeled 86e71fd0-ca55-4c32-a22e-24a96109d488 signature ok
```

**6. Inspect.** The REST API shows the pull request, and the state shows each
delivery in the webhook's delivery log:

```sh
curl -s -H "$T" $API/repos/acme/widgets/pulls/1 | jq -c '{number, state, labels: [.labels[].name]}'
curl -s -H "$A" $C/state | jq -c '.github.deliveryLogs["repo:acme/widgets:1"][] | {id, event, action, status_code}'
```

```json
{"number":1,"state":"open","labels":["review:design"]}
{"id":1001005,"event":"pull_request","action":"opened","status_code":204}
{"id":1001006,"event":"pull_request","action":"labeled","status_code":204}
```

**7. A write whose answer is lost.** This fault makes the next dispatch of
`pr-review.yml` take effect, then answer `502`, as when GitHub accepts a
request and the connection fails before the answer arrives:

```sh
curl -s -H "$A" -X POST $C/faults \
  -d '{"method": "POST", "path": "actions/workflows/pr-review.yml/dispatches", "phase": "after", "kind": "status", "status": 502}'
curl -s -w ' HTTP %{http_code}\n' -H "$T" -X POST $API/repos/acme/widgets/actions/workflows/pr-review.yml/dispatches \
  -d '{"ref": "main", "inputs": {"pr_url": "https://github.test/acme/widgets/pull/1"}}'
curl -s -H "$A" $C/state | jq -c '.github.repositories["acme/widgets"].dispatches'
```

```text
{"kind":"status","method":"POST","path":"actions/workflows/pr-review.yml/dispatches","phase":"after","status":502,"times":1}
{"message":"Bad Gateway"} HTTP 502
[{"inputs":{"pr_url":"https://github.test/acme/widgets/pull/1"},"ref":"main","workflow":"pr-review.yml"}]
```

The client saw a failure, but the workflow was dispatched, and its run queued
a `workflow_run.requested` delivery (id 3). A client that retries now
dispatches twice; that's what this fault tests.

**8. A request that hangs.** A hold keeps the next agent-task request's answer
back, after the task is created, until it's released:

```sh
curl -s -H "$A" -X POST $C/holds -d '{"method": "POST", "path": "agents/repos/acme/widgets/tasks"}'
curl -s -H "$T" -X POST $API/agents/repos/acme/widgets/tasks -d '{"prompt": "Fix the flaky test"}' &   # waits
curl -s -H "$A" $C/state | jq -c '[.github.tasks[].task | {id, name, state}]'
curl -s -H "$A" -X DELETE $C/holds/1                                                                    # now it answers
```

```text
{"id":1,"method":"POST","path":"agents/repos/acme/widgets/tasks"}
[{"id":"agent-task-1008","name":"Fix the flaky test","state":"queued"}]
{"released":1}
{"archived_at":null,"artifacts":[],"created_at":"2026-12-15T15:13:00Z","creator":{"id":1},…,"state":"queued",…}
```

**9. A redelivery.** Replaying a delivery queues it again with the same GUID,
as GitHub's "Redeliver" does; `{"newGuid": true}` gives it a new one:

```sh
curl -s -H "$A" -X POST $C/webhooks/2/replay | jq -c '{id, guid, replayOf, redelivery, state}'
curl -s -H "$A" -X POST $C/webhooks/4/deliver | jq -c '{id, state, attempts}'
```

```json
{"id":4,"guid":"86e71fd0-ca55-4c32-a22e-24a96109d488","replayOf":2,"redelivery":true,"state":"pending"}
{"id":4,"state":"delivered","attempts":[{"at":"2026-12-15T15:13:01.943Z","body":"","logEntry":1001009,"status":204}]}
```

**10. A failed delivery.** `fail-next` makes the next send fail before it
reaches the receiver. GitHub logs it, and an application that reads the
delivery log (as the GitHub source does) can recover it:

```sh
curl -s -H "$A" -X POST $C/webhooks/fail-next -d '{"count": 1}'
curl -s -H "$A" -X POST $C/webhooks/deliver | jq -c '.deliveries[] | {id, event, state, attempts}'
curl -s -H "$T" "$API/repos/acme/widgets/hooks/1/deliveries?per_page=1" | jq -c '.[] | {id, event, action, status_code}'
```

```json
{"failNext":1}
{"id":3,"event":"workflow_run","state":"failed","attempts":[{"at":"2026-12-15T15:13:01.975Z","error":"failed before reaching the receiver","logEntry":1001010}]}
{"id":1001010,"event":"workflow_run","action":"requested","status_code":0}
```

**11. The rest of the graph.** Milestones, review comments, releases,
sub-issues and the issues a pull request closes are changes too. Open an
issue, put it in a milestone, comment on a line of the pull request, and link
the issue to it in its Development panel:

```sh
curl -s -H "$A" -X POST $C/repos/acme/widgets/issues -d '{"title": "Widgets wobble"}' | jq -c '{deliveries, number: .object.number, id: .object.id}'
curl -s -H "$A" -X POST $C/repos/acme/widgets/milestones -d '{"title": "v1.0", "dueOn": "2027-01-15T00:00:00Z"}' | jq -c '{deliveries, number: .object.number}'
curl -s -H "$A" -X PUT $C/repos/acme/widgets/issues/2/milestone -d '{"milestone": 1}' | jq -c '{deliveries, milestone: .object.milestone.title}'
curl -s -H "$A" -X POST $C/repos/acme/widgets/pulls/1/review-comments \
  -d '{"body": "Name this better.", "path": "src/widget.rs", "line": 12, "sender": "hubot"}' | jq -c '{deliveries, id: .object.id, review: .object.pull_request_review_id}'
curl -s -H "$A" -X POST $C/repos/acme/widgets/pulls/1/links -d '{"issue": 2}' | jq -c .
curl -s -H "$A" $C/webhooks | jq -c '.deliveries[] | select(.state == "pending") | {id, event, action}'
```

```json
{"deliveries":[5],"number":2,"id":1011}
{"deliveries":[6],"number":1}
{"deliveries":[7],"milestone":"v1.0"}
{"deliveries":[8,9],"id":1014,"review":1013}
{"deliveries":[],"object":{"closes":[1011],"issue":2,"pullRequest":1,"repository":"acme/widgets"}}
{"id":5,"event":"issues","action":"opened"}
{"id":6,"event":"milestone","action":"created"}
{"id":7,"event":"issues","action":"milestoned"}
{"id":8,"event":"pull_request_review","action":"submitted"}
{"id":9,"event":"pull_request_review_comment","action":"created"}
```

A review comment comes in a review of its own, so it queues two deliveries.
The link queues none: GitHub sends no webhook for a Development-panel link,
so an application learns of it when it next reads the pull request. The
GitHub source reads it through GraphQL, which the simulator answers too:

```sh
curl -s -H "$T" -X POST $API/graphql -d '{"operationName": "ClosingIssues",
  "query": "query ClosingIssues($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { fullDatabaseId closingIssuesReferences(first: 100) { nodes { fullDatabaseId } } } } }",
  "variables": {"owner": "acme", "name": "widgets", "number": 1}}'
```

```json
{"data":{"repository":{"pullRequest":{"closingIssuesReferences":{"nodes":[{"fullDatabaseId":"1011"}]},"fullDatabaseId":"1003"}}}}
```

## Configuration

A JSON file; [`schemas/config.schema.json`](schemas/config.schema.json) is its
JSON Schema. Every field is optional, and unknown fields are refused.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `listen` | string | `127.0.0.1:0` | The address of both APIs: a loopback address and port. Port 0 picks a free one. |
| `controlToken` | string | `sim-control-token` | The control API's bearer token. The REST API refuses it. |
| `users` | array of `{id, login}` | `[{"id": 1, "login": "octocat"}]` | The users changes are made as. The first is the default `sender`. IDs and logins are distinct. |
| `tokens` | object: token → login | `{"sim-token": "octocat"}` | REST tokens, each acting as a configured user. Each reads every repository. |
| `repositories` | array of [repositories](#repositories) | `[]` | The repositories. More can be added through the control API. |
| `app` | [App](#a-github-app) | none | A GitHub App, its key and its installations. |
| `webhooks` | array of [webhooks](#several-webhooks) | `[]` | Where deliveries go. |
| `taskName` | string | none | The name new agent tasks get, as GitHub summarizes one. Without it, a task is named after the first line of its prompt. |

### Repositories

| Field | Type | Default | Meaning |
|---|---|---|---|
| `fullName` | string, required | | `owner/name`, as GitHub allows them. Listed once. |
| `defaultBranch` | string | `main` | The default branch. |
| `workflows` | array of `{file, inputs}` | `[]` | Workflows that accept `workflow_dispatch`: the file name (`ci.yml`) and the inputs it declares. A dispatch with an undeclared input is refused with `422`. |

### A complete example

[`examples/config.json`](examples/config.json):

```json
{
  "listen": "127.0.0.1:0",
  "controlToken": "sim-control-token",
  "users": [
    { "id": 1, "login": "octocat" },
    { "id": 2, "login": "hubot" }
  ],
  "tokens": { "sim-token": "octocat" },
  "repositories": [
    {
      "fullName": "acme/widgets",
      "defaultBranch": "main",
      "workflows": [{ "file": "pr-review.yml", "inputs": ["pr_url"] }]
    }
  ],
  "webhooks": [
    {
      "url": "http://127.0.0.1:8080/webhook",
      "secret": "It's a Secret to Everybody",
      "hook": { "repository": "acme/widgets", "hookId": 1 }
    }
  ]
}
```

### A GitHub App

With an App, the REST API takes JWTs signed with the App's key (for the
App's own operations) and the installation tokens they create (for the
repositories an installation covers, or those a token's request named).
Generate a test key; never use a real App's:

```sh
openssl genrsa -out app-key.pem 2048
```

```json
{
  "repositories": [{ "fullName": "acme/widgets" }, { "fullName": "acme/gadgets" }],
  "app": {
    "id": 4242,
    "privateKeyPath": "app-key.pem",
    "installations": [{ "owner": "acme", "repositories": ["acme/widgets"] }]
  },
  "webhooks": [
    { "url": "http://127.0.0.1:9100/webhook", "secret": "app-secret", "hook": { "app": true } }
  ]
}
```

| Field | Type | Default | Meaning |
|---|---|---|---|
| `app.id` | integer | `4242` | The App's ID: the `iss` of its JWTs. |
| `app.privateKeyPath` | string | | A file holding the App's RSA key (PEM, PKCS#1 or PKCS#8), relative to the working directory. |
| `app.privateKeyPem` | string | | The key itself, instead of a file. Exactly one of the two. |
| `app.installations` | array | `[]` | `{"owner": "acme"}` covers all of the owner's repositories; add `"repositories": ["acme/widgets"]` to cover only those. |

A delivery to the App's webhook carries `"installation": {"id": ...}` for the
repository's installation; other webhooks' deliveries don't.

### Several webhooks

Each destination is one GitHub webhook. Its `hook` decides which events it
receives and which delivery log records them:

```json
{
  "repositories": [{ "fullName": "acme/widgets" }, { "fullName": "acme/gadgets" }],
  "webhooks": [
    { "url": "http://127.0.0.1:9100/webhook", "secret": "s1", "hook": { "repository": "acme/widgets", "hookId": 7 } },
    { "url": "http://127.0.0.1:9101/webhook", "secret": "s2", "hook": { "organization": "acme", "hookId": 8 } },
    { "url": "http://127.0.0.1:9102/webhook", "secret": "s3", "hook": { "app": true } }
  ]
}
```

| `hook` | Receives the events of | Its delivery log | `X-GitHub-Hook-Installation-Target-Type` |
|---|---|---|---|
| `{"repository": "acme/widgets", "hookId": 7}` | that repository | `GET /repos/acme/widgets/hooks/7/deliveries` | `repository` |
| `{"organization": "acme", "hookId": 8}` | every `acme/*` repository | `GET /orgs/acme/hooks/8/deliveries` | `organization` |
| `{"app": true}` | every repository | `GET /app/hook/deliveries` (with the App's JWT) | `integration` |

A change to `acme/widgets` queues three deliveries here, one for each.
`url` is `http` or `https` on a literal loopback address (`127.x.x.x` or
`[::1]`), and `secret` signs each delivery.

### Checking a configuration

```sh
drasi-github-simulator --check-config examples/config.json
```

```text
the configuration is valid
```

An invalid file is refused with the reason, and exit status 1:

```text
$ cat bad.json
{"listen": "127.0.0.1:0", "repositorys": []}
$ drasi-github-simulator --check-config bad.json
Error: the configuration is malformed

Caused by:
    unknown field `repositorys`, expected one of `listen`, `controlToken`, `users`, `tokens`, `repositories`, `app`, `webhooks`, `taskName` at line 1 column 39
```

Other refusals read, for example:

```text
Error: widgets is not owner/name
Error: http://example.com/hook: a webhook destination is http or https on a literal loopback address, without credentials
Error: token for nobody: no such user
```

## The control API

Every control request carries `Authorization: Bearer <controlToken>`. Bodies
and answers are JSON. [`schemas/control.openapi.json`](schemas/control.openapi.json)
describes every route, body and answer as OpenAPI 3.1.

**Errors** are `{"message": ...}` with one of these statuses:

| Status | When | Example message |
|---|---|---|
| `400` | The body isn't JSON. | `the body is not JSON: expected ident at line 1 column 2` |
| `401` | Not the control token. | `Bad credentials: the control API takes the control token` |
| `404` | No such route or object. | `no such issue`, `no control route GET /control/nothing` |
| `409` | The delivery isn't in a state the action takes. | `the delivery is delivered; release a held one, replay a sent or dropped one` |
| `422` | A field is missing or invalid. | `title must be a nonempty string` |
| `503` | The simulator is stopping. | `the simulator is stopping` |

### State

`GET /control/state` answers everything the simulator holds. Abbreviated, with
the walkthrough's state after step 6:

```json
{
  "github": {
    "appId": 4242,
    "repositories": {
      "acme/widgets": {
        "id": 1001, "defaultBranch": "main",
        "owner": {"id": 1002, "login": "acme", "type": "Organization", "...": "..."},
        "issues": [], "pulls": [{"number": 1, "...": "..."}], "comments": [], "reviews": {},
        "checkRuns": {}, "statuses": {}, "runs": [], "deleted": [],
        "labels": [{"id": 1004, "name": "review:design", "...": "..."}],
        "milestones": [], "reviewComments": [], "releases": [], "parents": [], "links": [],
        "workflows": {"pr-review.yml": ["pr_url"]}, "dispatches": []
      }
    },
    "tasks": [],
    "installations": [],
    "deliveryLogs": {"repo:acme/widgets:1": [{"id": 1001005, "event": "pull_request", "status_code": 204, "...": "..."}]},
    "faults": [],
    "hidden": [],
    "requests": [{"method": "GET", "path": "repos/acme/widgets/pulls/1", "apiVersion": null, "status": 200}]
  },
  "webhooks": {
    "destinations": [{"url": "http://127.0.0.1:8080/webhook", "hook": {"repository": "acme/widgets", "hookId": 1}, "deliveryLog": "repo:acme/widgets:1"}],
    "failNext": 0,
    "deliveries": [{"id": 1, "...": "..."}, {"id": 2, "...": "..."}]
  },
  "holds": [],
  "users": [{"id": 1, "login": "octocat"}, {"id": 2, "login": "hubot"}],
  "tokens": ["octocat"]
}
```

| Part | Holds |
|---|---|
| `github.repositories` | Each repository's objects as the REST API shows them: its `owner`, `issues`, `pulls`, `comments`, `runs`, `reviews` (by pull request number), `checkRuns` and `statuses` (by commit SHA), `labels`, `milestones`, `reviewComments` and `releases`; the numbers of `deleted` issues; the sub-issues' `parents` (`{subIssue, parentRepository, parentIssue}`); the Development-panel `links` (`{pullRequest, issues: [{repository, number}]}`); its `workflows` with their inputs; and the `dispatches` it received (`{workflow, ref, inputs}`). |
| `github.tasks` | Each agent task: the `request` body and the `task` as GitHub shows it. |
| `github.installations` | The App's installations: `{id, owner, repositories}`. |
| `github.deliveryLogs` | By log (`app`, `repo:owner/name:hookId`, `org:owner:hookId`): its entries, oldest first. |
| `github.faults`, `github.hidden` | The faults still in force, and the IDs hidden from list reads. |
| `github.requests` | Every REST request in order: method, path, `X-GitHub-Api-Version`, and the status answered (`0` for a dropped connection). |
| `webhooks` | The destinations with their delivery logs, `failNext`, and the queue. |
| `holds`, `users`, `tokens` | The holds in force, the users, and the logins the API tokens act as. |

### Repositories and workflows

| Request | Body field | Type | Required | Default | Meaning |
|---|---|---|---|---|---|
| `POST /control/repositories` | `fullName` | string | yes | | `owner/name`. An existing repository is kept. |
| | `defaultBranch` | string | no | `main` | Its default branch. |
| `PUT /control/repos/{owner}/{repo}/default-branch` | `branch` | string | yes | | The new default branch. |
| `POST /control/repos/{owner}/{repo}/workflows` | `file` | string | yes | | The workflow's file name. |
| | `inputs` | array of strings | no | `[]` | The inputs it declares. |
| `PUT /control/owners/{owner}` | `type` | string | yes | | `Organization` or `User`: the `owner.type` of the owner's repositories. An owner is an organization until set. |

`POST /control/repositories` answers `201` with the repository as the REST
API shows it (`{"id", "full_name", "name", "owner", "private",
"default_branch"}`); the default-branch request answers `200` with the same.
Adding a workflow answers `201` with `{"file", "inputs"}`. Setting an
owner's type answers `{"owner", "type"}` and queues no delivery; the GitHub
source makes an organization an `Organization` node and a user a `User` node.

### Changes

Each change makes one change to a repository, as a user would on github.com,
and queues the deliveries GitHub would send: one for each webhook that covers
the repository, in order. It answers `{"object": ..., "deliveries": [...]}`:
the object as the REST API now shows it, and the IDs of the queued
deliveries. Creating answers `201`, the others `200`; an unknown repository or
object is `404`.

Paths are under `/control/repos/{owner}/{repo}/`. Every body may name its
`sender`: the login of a configured user, by default the first; it is the
event's `sender` and the author of what it creates.

| Request | Queues |
|---|---|
| `POST issues` | `issues.opened` |
| `PATCH issues/{number}` | `issues.edited` (title or body changed), `issues.closed`, `issues.reopened` |
| `DELETE issues/{number}` | `issues.deleted` |
| `POST issues/{number}/labels` | `issues.labeled`, or `pull_request.labeled` for a pull request, once per label |
| `DELETE issues/{number}/labels/{label}` | `issues.unlabeled` or `pull_request.unlabeled` |
| `POST issues/{number}/comments` | `issue_comment.created` (on an issue or a pull request) |
| `PATCH comments/{id}` | `issue_comment.edited` |
| `DELETE comments/{id}` | `issue_comment.deleted` |
| `POST pulls` | `pull_request.opened` |
| `PATCH pulls/{number}` | `pull_request.edited`, `.synchronize`, `.converted_to_draft`, `.ready_for_review`, `.closed`, `.reopened`, in that order, for what changed |
| `POST pulls/{number}/reviews` | `pull_request_review.submitted` |
| `POST check-runs` | `check_run.created`, or `check_run.completed` when completed |
| `POST statuses/{sha}` | `status` |
| `POST runs` | `workflow_run.requested`, `.in_progress` or `.completed`, by its status |
| `PATCH runs/{id}` | the same |
| `POST push` | `push` |
| `POST milestones` | `milestone.created` |
| `PATCH milestones/{number}` | `milestone.edited` (title, description or due date changed), `milestone.closed`, `milestone.opened` |
| `DELETE milestones/{number}` | `milestone.deleted`; its issues and pull requests leave it, with no deliveries of their own |
| `PUT issues/{number}/milestone` | `issues.milestoned` or `.demilestoned`, or `pull_request.` for a pull request |
| `POST pulls/{number}/review-comments` | `pull_request_review.submitted` (state `commented`), then `pull_request_review_comment.created` |
| `POST review-comments/{id}/replies` | the same, for a reply |
| `PATCH review-comments/{id}` | `pull_request_review_comment.edited` |
| `DELETE review-comments/{id}` | `pull_request_review_comment.deleted` |
| `POST releases` | `release.created`, then `release.published` unless it's a draft |
| `PATCH releases/{id}` | `release.edited` (name or prerelease changed), `release.published` (a draft published) |
| `DELETE releases/{id}` | `release.deleted` |
| `POST issues/{number}/sub-issues` | `sub_issues.sub_issue_added`, and `sub_issues.parent_issue_added` about the sub-issue's repository when it's another |
| `DELETE issues/{number}/sub-issues/{sub}` | `sub_issues.sub_issue_removed` (and `parent_issue_removed`) |
| `POST pulls/{number}/links` | nothing: GitHub sends no webhook for a Development-panel link |
| `DELETE pulls/{number}/links/{issue}` | nothing |

These produce all nine events the GitHub source makes event nodes of
(`pull_request`, `issues`, `issue_comment`, `pull_request_review`,
`pull_request_review_comment`, `workflow_run`, `release`, `sub_issues`,
`push`), and the `milestone`, `check_run` and `status` events it reads state
from.

#### Issues

| Request | Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|---|
| `POST issues` | `title` | string | yes | | |
| | `body` | string | no | | |
| | `labels` | array | no | `[]` | Label names, or `{"name": ...}` objects. |
| `PATCH issues/{number}` | `title`, `body` | string | no | | |
| | `state` | string | no | | `open` or `closed`. |
| | `stateReason` | string | no | `completed` | When closing: `completed` or `not_planned`. |
| `POST issues/{number}/labels` | `labels` | array | one of the two | | Names or `{"name": ...}`. |
| | `label` | string | one of the two | | One name. |
| `POST issues/{number}/comments`, `PATCH comments/{id}` | `body` | string | yes | | The comment's text. |

#### Pull requests and reviews

| Request | Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|---|
| `POST pulls` | `title` | string | yes | | |
| | `head` | string | no | `topic` | The head branch. |
| | `headSha` | string | no | a new SHA | The head commit. |
| | `base` | string | no | the default branch | The base branch. |
| | `body` | string | no | | |
| | `draft` | boolean | no | `false` | |
| | `labels` | array | no | `[]` | As for issues. |
| `PATCH pulls/{number}` | `title`, `body` | string | no | | `edited`. |
| | `headSha` | string | no | | A push to the head: `synchronize`. |
| | `draft` | boolean | no | | `converted_to_draft` or `ready_for_review`. |
| | `state` | string | no | | `open` or `closed`; a merged one stays closed. |
| | `merged` | `true` | no | | Merges: closed, `merged`, `merged_at`, `merge_commit_sha`. |
| `POST pulls/{number}/reviews` | `state` | string | yes | | `APPROVED`, `CHANGES_REQUESTED` or `COMMENTED`, in either case. The delivery spells it in lowercase, as GitHub's do. |
| | `body` | string | no | | |

#### Checks, statuses and workflow runs

| Request | Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|---|
| `POST check-runs` | `headSha` | string | yes | | The commit. The delivery names the open pull requests with that head. |
| | `name` | string | yes | | |
| | `status` | string | no | `completed` | `queued`, `in_progress`, `requested`, `waiting`, `pending` or `completed`. |
| | `conclusion` | string | when completed | | `success`, `failure`, `neutral`, `cancelled`, `skipped`, `timed_out` or `action_required`. |
| `POST statuses/{sha}` | `state` | string | yes | | `error`, `failure`, `pending` or `success`. |
| | `context` | string | no | `default` | A later status of the same context replaces it. |
| | `description`, `targetUrl` | string | no | | |
| `POST runs` | `workflow` | string | yes | | The workflow's name, such as `ci.yml`. |
| | `id` | integer | no | a new ID | |
| | `headSha` | string | no | a new SHA | |
| | `status`, `conclusion` | string | no | `completed` | As for check runs: a completed run needs a `conclusion`. |
| `PATCH runs/{id}` | `status`, `conclusion` | string | no | `completed` | As for check runs: a completed run needs a `conclusion`. |

#### Milestones, review comments and releases

| Request | Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|---|
| `POST milestones` | `title` | string | yes | | |
| | `description` | string | no | | |
| | `dueOn` | string or `null` | no | | When it's due, RFC 3339. |
| `PATCH milestones/{number}` | `title` | string | no | | |
| | `description`, `dueOn` | string or `null` | no | | `null` clears it. |
| | `state` | string | no | | `open` or `closed`. |
| `PUT issues/{number}/milestone` | `milestone` | integer or `null` | yes | | The milestone's number; `null` takes the issue or pull request out of its milestone. |
| `POST pulls/{number}/review-comments` | `body` | string | yes | | |
| | `path` | string | no | `README.md` | The file it comments on. |
| | `line` | integer | no | `1` | The line it comments on. |
| `POST review-comments/{id}/replies`, `PATCH review-comments/{id}` | `body` | string | yes | | |
| `POST releases` | `tag` | string | yes | | The tag, such as `v1.0.0`. |
| | `name` | string | no | the tag | |
| | `sha` | string | no | a new SHA | The commit the tag points to (40 hex digits). |
| | `draft` | boolean | no | `false` | A draft isn't published, and its tag points nowhere yet. |
| | `prerelease` | boolean | no | `false` | |
| `PATCH releases/{id}` | `name` | string | no | | |
| | `draft` | boolean | no | | `false` publishes a draft. |
| | `prerelease` | boolean | no | | |

The answer's `object` is the milestone, the issue or pull request, the
review comment (with its `pull_request_review_id`, and `in_reply_to_id` for
a reply) or the release. Deleting answers the deleted object.

#### Sub-issues and links

| Request | Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|---|
| `POST issues/{number}/sub-issues` | `issue` | integer | yes | | The sub-issue's number; `{number}` is the parent's. |
| | `repository` | string | no | the route's | The sub-issue's repository, `owner/name`. |
| `DELETE issues/{number}/sub-issues/{sub}` | `repository` | string | no | the route's | The sub-issue's repository. |
| `POST pulls/{number}/links` | `issue` | integer | yes | | The issue the pull request will close. |
| | `repository` | string | no | the route's | The issue's repository. |
| `DELETE pulls/{number}/links/{issue}` | `repository` | string | no | the route's | The issue's repository. |

A sub-issue change answers the fields of its `sub_issues` delivery
(`parent_issue`, `sub_issue`, their IDs and repositories) as its `object`. A
link answers `{"pullRequest", "repository", "issue", "closes"}`, where
`closes` holds the IDs of every issue the pull request now closes: the linked
ones, then those its description names after a closing keyword, such as
`Fixes #2` or `closes acme/gadgets#4`. GraphQL's `closingIssuesReferences`
answers the same list.

#### Pushes

| Field | Type | Required | Default | Meaning |
|---|---|---|---|---|
| `ref` | string | no | `refs/heads/` and the default branch | |
| `before`, `after` | string | no | new SHAs | The head before and after: 40 hexadecimal digits (all zeros for a ref created or deleted). |
| `commits` | array | no | one commit, `A change` | Commit messages, or `{"message": ...}`. The last is the head commit. |
| `created`, `deleted`, `forced` | boolean | no | `false` | |

#### A change's answer

```sh
curl -s -H "$A" -X POST $C/repos/acme/widgets/issues \
  -d '{"title": "Widget breaks", "body": "It breaks on Tuesdays.", "labels": ["bug"], "sender": "hubot"}'
```

```json
{
  "deliveries": [11],
  "object": {
    "assignees": [], "body": "It breaks on Tuesdays.", "closed_at": null, "comments": 0,
    "created_at": "2026-12-15T15:13:02Z", "html_url": "https://github.test/acme/widgets/issues/3",
    "id": 1016,
    "labels": [{"color": "ededed", "default": false, "description": null, "id": 1017, "name": "bug",
                "node_id": "LA_1017", "url": "http://api.test/repos/acme/widgets/labels/bug"}],
    "milestone": null, "node_id": "I_1016", "number": 3,
    "state": "open", "state_reason": null, "title": "Widget breaks", "type": null,
    "updated_at": "2026-12-15T15:13:02Z",
    "user": {"html_url": "https://github.test/hubot", "id": 2, "login": "hubot", "node_id": "U_2", "type": "User"}
  }
}
```

### The webhook queue

| Request | Body | Does |
|---|---|---|
| `GET /control/webhooks` | | `{"failNext": n, "deliveries": [...]}`: the queue, oldest first. |
| `POST /control/webhooks/deliver` | | Sends every pending delivery in order. `200` when each was answered 2xx, else `502`; either way `{"deliveries": [...]}` with the ones it sent. |
| `POST /control/webhooks/{id}/deliver` | | Sends one pending delivery: `200` or `502` with the delivery. |
| `POST /control/webhooks/{id}/hold` | | Pending → `held`: `deliver` skips it. |
| `POST /control/webhooks/{id}/release` | | Held → `pending`. |
| `POST /control/webhooks/{id}/drop` | | Pending or held → `dropped`: never sent, never logged. |
| `POST /control/webhooks/{id}/replay` | `{"newGuid": false}` | Queues a copy as a new pending delivery (`201`): with the same GUID, as GitHub's redelivery, or a new one with `"newGuid": true`. |
| `POST /control/webhooks/fail-next` | `{"count": 1}` | The next `count` sends (default 1, at most 1000 per request) fail before reaching their receiver, and are logged with status `0`. |

A delivery is `pending`, `held`, `sending`, `delivered` (answered 2xx),
`failed` (answered otherwise, unreachable, or failed on purpose) or
`dropped`. A delivered or failed one is sent again by replaying it. An item of
the queue:

```json
{
  "id": 2,
  "guid": "86e71fd0-ca55-4c32-a22e-24a96109d488",
  "event": "pull_request",
  "action": "labeled",
  "repository": "acme/widgets",
  "webhook": 0,
  "url": "http://127.0.0.1:8080/webhook",
  "state": "delivered",
  "payload": {"action": "labeled", "label": {"id": 1004, "name": "review:design", "...": "..."}, "number": 1, "pull_request": {"...": "..."}, "repository": {"...": "..."}, "sender": {"...": "..."}},
  "attempts": [{"at": "2026-12-15T15:13:00.391Z", "status": 204, "body": "", "logEntry": 1001006}],
  "redelivery": false,
  "createdAt": "2026-12-15T15:13:00.345Z"
}
```

| Field | Meaning |
|---|---|
| `id` | The delivery's ID in the queue. |
| `guid`, `event` | Its `X-GitHub-Delivery` and `X-GitHub-Event`. |
| `action`, `repository` | The payload's action (or `null`) and repository. |
| `webhook`, `url` | The destination: its index in the configuration's `webhooks`, and URL. |
| `payload` | The body that is sent. |
| `attempts` | Each send: `at`, the receiver's `status` and the start of its answer (`body`), or the `error` when there was no answer, and the `logEntry` it made. |
| `replayOf`, `redelivery` | For a replay: the delivery it copies, and whether it kept the GUID. |

A change made through the REST API queues its delivery too: a workflow
dispatch queues `workflow_run.requested`.

### Faults

A fault replaces the answer to matching REST requests. Before the effect,
nothing changes. After it, the change is made and the answer is lost.

| Request | Body | Answer |
|---|---|---|
| `POST /control/faults` | a fault | `201` with the fault |
| `GET /control/faults` | | the faults still in force |
| `DELETE /control/faults` | | `[]`: all removed |
| `POST /control/reveal` | | `{"revealed": true}`: shows again what `hide` hid |

| Field | Type | Required | Default | Allowed values and meaning |
|---|---|---|---|---|
| `method` | string | yes | | The REST method, such as `POST`. |
| `path` | string | yes | | A fragment of the REST path without the leading `/`; every path containing it matches. |
| `phase` | string | yes | | `before` or `after` the request's effect. |
| `kind` | string | yes | | `status`, `disconnect` (the connection drops), `malformed` (`201` with a body that isn't JSON) or `delay`. |
| `status` | integer | for `status` | | 400–599. |
| `message` | string | no | the status's reason | The answer's `message`. |
| `headers` | array | no | `[]` | Headers to answer with, as `[name, value]` pairs, such as `[["Retry-After", "60"]]`. |
| `delayMs` | integer | for `delay` | | Up to 60000: the usual answer, this much later. |
| `times` | integer | no | `1` | 1–1000 matching requests. |
| `hide` | boolean | no | `false` | After the effect, keep what the request created out of list reads until `reveal`, as GitHub's lists can lag behind a write. |

```json
{"method": "GET", "path": "repos/acme/widgets/issues", "phase": "before", "kind": "status", "status": 503, "headers": [["Retry-After", "1"]], "times": 2}
```

### Holds and agent tasks

| Request | Body | Answer |
|---|---|---|
| `POST /control/holds` | `{"method": "POST", "path": "agents/repos/acme/widgets/tasks"}` | `201` `{"id": 1, "method": "POST", "path": "..."}`: the next matching REST request takes effect, then its answer waits. |
| `DELETE /control/holds/{id}` | | `{"released": 1}`: the answer is sent. |
| `PUT /control/task-name` | `{"name": "Fixing the flaky test"}` | `{"name": ...}`: the name GitHub gives new tasks; `{"name": null}` names them after the prompt. |
| `PATCH /control/tasks/{id}` | `{"state": "completed", "artifacts": [{"type": "pull", "provider": "github", "data": {"id": 42}}]}` | The task as GitHub shows it: moved on, as its session would. |

## The REST API

REST requests carry `Authorization: Bearer <token>`:

- a configured token, which acts as its user and reads every repository;
- `fake-github-token`, the built-in test token of `drasi-github-common`;
- with an App, a JWT signed with its key (`alg` RS256, `iss` the App's ID), for
  the App's operations;
- an installation token the App created, for the repositories its installation
  covers, or only those its request named
  ([an installation token](#an-installation-token)).

| Operation | Notes |
|---|---|
| `GET /repos/{o}/{r}` | The repository, with `default_branch`. |
| `GET /repos/{o}/{r}/issues?state=open\|closed\|all`, `GET …/issues/{n}` | Pull requests appear as issues, with a `pull_request` object, as on GitHub. A deleted issue answers `410`. |
| `GET /repos/{o}/{r}/issues/{n}/comments`, `GET …/issues/comments/{id}` | |
| `GET /repos/{o}/{r}/pulls?state=`, `GET …/pulls/{n}`, `GET …/pulls/{n}/reviews` | Lists leave out `merged`, as GitHub's do. |
| `GET /repos/{o}/{r}/commits/{sha}/check-runs`, `…/status`, `…/pulls` | The combined `state` is `failure`, `pending` or `success`, as GitHub combines contexts. |
| `GET /repos/{o}/{r}/actions/runs/{id}` | |
| `GET /repos/{o}/{r}/pulls/{n}/comments`, `GET …/pulls/comments/{id}` | Review comments, with `pull_request_review_id`, and `in_reply_to_id` on a reply. |
| `GET /repos/{o}/{r}/milestones?state=open\|closed\|all`, `GET …/milestones/{n}` | With their `open_issues` and `closed_issues` counts, which count pull requests too. |
| `GET /repos/{o}/{r}/releases`, `GET …/releases/latest`, `GET …/releases/{id}` | `latest` is the most recently published release that is neither a draft nor a prerelease, `404` without one. |
| `GET /repos/{o}/{r}/issues/{n}/parent`, `GET …/issues/{n}/sub_issues` | The parent issue (`404` without one), and the sub-issues. |
| `POST /graphql` | The GitHub source's four queries, told apart by `operationName`: `ClosingIssues`, `OpenPullRequestLinks`, `OpenIssueParents` and `ReleaseCommit` (`drasi-github-common`'s `reader::queries`). IDs are `fullDatabaseId` strings; a missing object is `null` with a `NOT_FOUND` error; pages are 50 pull requests or 100 issues. Another operation answers an error. |
| `GET /orgs/{o}/repos`, `GET /users/{o}/repos` | |
| `GET /repos/{o}/{r}/hooks/{id}/deliveries`, `GET /orgs/{o}/hooks/{id}/deliveries`, `GET /app/hook/deliveries`; each with `/{delivery}` | Paged by cursor; the App's with its JWT. |
| `GET /app`, `GET /app/installations/{id}`, `GET /repos/{o}/{r}/installation`, `GET /orgs/{o}/installation`, `GET /users/{o}/installation`, `POST /app/installations/{id}/access_tokens` | With the App's JWT. A token request may name `repositories` to restrict the token to them. |
| `POST /repos/{o}/{r}/actions/workflows/{file}/dispatches` | |
| `POST /agents/repos/{o}/{r}/tasks`, `GET /agents/repos/{o}/{r}/tasks[/{id}]` | Copilot agent tasks; a user's token, not an installation's. |

Lists take `per_page` (default 30, at most 100) and `page`, and name the next
page in a `Link` header with `rel="next"`, except the delivery logs, which page
by cursor. Every request is recorded in the state's `github.requests`, with
the `X-GitHub-Api-Version` it sent.

### An agent task

```sh
curl -s -H "$T" -X POST $API/agents/repos/acme/widgets/tasks \
  -d '{"prompt": "Fix the flaky test", "create_pull_request": true}'
```

```json
{
  "id": "agent-task-1008",
  "name": "Fix the flaky test",
  "state": "queued",
  "created_at": "2026-12-15T15:13:00Z",
  "updated_at": "2026-12-15T15:13:00Z",
  "creator": {"id": 1},
  "creator_type": "user",
  "repository": {"id": 1001},
  "session_count": 1,
  "artifacts": [],
  "archived_at": null,
  "html_url": "https://github.test/acme/widgets/tasks/agent-task-1008",
  "url": "http://127.0.0.1:51477/agents/repos/acme/widgets/tasks/agent-task-1008"
}
```

The answer is `201`. A prompt over 30,000 characters is refused with `400`
and GitHub's message, `problem_statement exceeds maximum length of 30000
characters`; no prompt is `422`. `GET …/tasks/{id}` answers the task as
`PATCH /control/tasks/{id}` last left it.

### A workflow dispatch

```sh
curl -s -w ' HTTP %{http_code}\n' -H "$T" -X POST $API/repos/acme/widgets/actions/workflows/pr-review.yml/dispatches \
  -d '{"ref": "main", "inputs": {"pr_url": "https://github.test/acme/widgets/pull/1"}}'
```

```text
 HTTP 204
```

With `"return_run_details": true` it answers `200` with the run it started:

```json
{"workflow_run_id":1015,"run_url":"http://127.0.0.1:51477/repos/acme/widgets/actions/runs/1015","html_url":"https://github.test/acme/widgets/actions/runs/1015"}
```

An input the workflow doesn't declare is refused:
`{"message":"Unexpected inputs provided: [\"nope\"]"}` with `422`. Either way
the dispatch is recorded in the state's `dispatches`, and its run queues a
`workflow_run.requested` delivery.

### An installation token

With [the App configuration](#a-github-app) above, a JWT can be made with
`openssl` alone:

```sh
b64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }
now=$(date +%s)
header=$(printf '{"alg":"RS256","typ":"JWT"}' | b64url)
claims=$(printf '{"iat":%d,"exp":%d,"iss":"4242"}' $((now - 60)) $((now + 540)) | b64url)
JWT="$header.$claims.$(printf '%s.%s' "$header" "$claims" | openssl dgst -sha256 -sign app-key.pem | b64url)"

curl -s -H "Authorization: Bearer $JWT" $API/repos/acme/widgets/installation
curl -s -H "Authorization: Bearer $JWT" -X POST $API/app/installations/1004/access_tokens
```

```json
{"id":1004}
{"expires_at":"2026-12-15T16:15:37Z","permissions":{"contents":"read","issues":"read"},"repository_selection":"selected","token":"ghs_installation_1004_1005"}
```

The token reads `acme/widgets`; for `acme/gadgets`, which the installation
doesn't cover, it gets `401`. A request without a valid JWT gets `401 {"message":
"Bad credentials"}`. `GET /app/installations/1004` answers the installation,
with its `account`.

A token request that names repositories, by name without the owner, gets a
token restricted to them, as GitHub restricts one:

```sh
curl -s -H "Authorization: Bearer $JWT" -X POST $API/app/installations/1004/access_tokens \
  -d '{"repositories": ["widgets"]}'
```

The answer lists them in `repositories`. Such a token reads only those
repositories: a REST read of another answers `404`, as if it didn't exist,
and what links to the others is left out, as GitHub returns only what a
token can read: GraphQL's `closingIssuesReferences` and issue `parent`, and
REST's `…/issues/{n}/parent` (`404`) and `…/issues/{n}/sub_issues`. So a token
of `acme/widgets` alone doesn't see that a pull request there closes an issue
of `acme/gadgets`. A repository the installation doesn't cover is refused
with `422` and GitHub's message. A token whose request named no repositories
reads every repository its installation covers, as before.

### A delivery log

Newest first, with the fields GitHub gives each entry:

```sh
curl -s -i -H "$T" "$API/repos/acme/widgets/hooks/1/deliveries?per_page=2"
```

```text
HTTP/1.1 200 OK
link: <http://127.0.0.1:51477/repos/acme/widgets/hooks/1/deliveries?per_page=2&cursor=v1_1001009>; rel="next"

[{"id":1001010,"guid":"97840454-4e12-4871-8745-18ab8959450e","event":"workflow_run","action":"requested","status_code":0,"status":"failed",
  "delivered_at":"2026-12-15T15:13:01Z","redelivery":false,"duration":0.01,"installation_id":null,"repository_id":null,"throttled_at":null},
 {"id":1001009,"guid":"86e71fd0-ca55-4c32-a22e-24a96109d488","event":"pull_request","action":"labeled","status_code":204,"status":"OK",
  "delivered_at":"2026-12-15T15:13:01Z","redelivery":true,"duration":0.01,"installation_id":null,"repository_id":null,"throttled_at":null}]
```

Follow `rel="next"` for older entries. The cursor names the last entry seen,
so entries logged meanwhile don't shift the pages. `page` is refused, as
GitHub refuses it:

```text
{"documentation_url":"https://docs.github.com/rest/webhooks/repo-deliveries","message":"Pagination by `page` is not supported here; follow the `cursor` in the Link header","status":"422"}
```

An entry's detail, `GET …/deliveries/{id}`, adds the request GitHub sent:

```json
{
  "id": 1001006, "guid": "86e71fd0-ca55-4c32-a22e-24a96109d488",
  "event": "pull_request", "action": "labeled", "status": "OK", "status_code": 204,
  "delivered_at": "2026-12-15T15:13:00Z", "redelivery": false, "duration": 0.01,
  "installation_id": null, "repository_id": null, "throttled_at": null,
  "request": {
    "headers": {"X-GitHub-Delivery": "86e71fd0-ca55-4c32-a22e-24a96109d488", "X-GitHub-Event": "pull_request"},
    "payload": {"action": "labeled", "label": {"id": 1004, "name": "review:design", "...": "..."}, "number": 1, "pull_request": {"...": "..."}, "repository": {"...": "..."}, "sender": {"...": "..."}}
  },
  "response": {"headers": {}, "payload": null}
}
```

`status_code` is the receiver's status, `0` when there was no answer.

## Webhook deliveries

A delivery is an HTTP POST of the event's JSON payload. This is the one step
in [A change's answer](#a-changes-answer) queued, as it arrived:

```text
POST /webhook HTTP/1.1
content-type: application/json
user-agent: GitHub-Hookshot/drasi-github-simulator
x-github-event: issues
x-github-delivery: ac12e895-0c17-4163-b434-b286bd0ade8b
x-hub-signature-256: sha256=f643fcc085954e65710886388df236c395f7225f70c5eb075da647aef5e12c24
x-github-hook-id: 1
x-github-hook-installation-target-type: repository
accept: */*
host: 127.0.0.1:8080
content-length: 1170

{"action":"opened","issue":{"assignees":[],"body":"It breaks on Tuesdays.","closed_at":null,"comments":0,"created_at":"2026-12-15T15:13:02Z","html_url":"https://github.test/acme/widgets/issues/3","id":1016,"labels":[{"color":"ededed","default":false,"description":null,"id":1017,"name":"bug","node_id":"LA_1017","url":"http://api.test/repos/acme/widgets/labels/bug"}],"milestone":null,"node_id":"I_1016","number":3,"state":"open","state_reason":null,"title":"Widget breaks","type":null,"updated_at":"2026-12-15T15:13:02Z","user":{"html_url":"https://github.test/hubot","id":2,"login":"hubot","node_id":"U_2","type":"User"}},"repository":{"archived":false,"created_at":"2026-12-15T15:12:59Z","default_branch":"main","description":null,"fork":false,"full_name":"acme/widgets","html_url":"https://github.test/acme/widgets","id":1001,"name":"widgets","node_id":"R_1001","owner":{"html_url":"https://github.test/acme","id":1002,"login":"acme","node_id":"O_1002","type":"Organization"},"private":false,"topics":[],"updated_at":"2026-12-15T15:12:59Z","visibility":"public"},"sender":{"html_url":"https://github.test/hubot","id":2,"login":"hubot","node_id":"U_2","type":"User"}}
```

| Header | Value |
|---|---|
| `X-GitHub-Event` | The event: `issues`, `pull_request`, `issue_comment`, `pull_request_review`, `pull_request_review_comment`, `check_run`, `status`, `workflow_run`, `push`, `milestone`, `release` or `sub_issues`. |
| `X-GitHub-Delivery` | The delivery's GUID; a redelivery keeps it. |
| `X-Hub-Signature-256` | `sha256=` and the HMAC-SHA256 of the exact body bytes, keyed with the destination's `secret`, in hex. |
| `X-GitHub-Hook-ID` | The webhook's `hookId` (`1` for the App's). |
| `X-GitHub-Hook-Installation-Target-Type` | `repository`, `organization` or `integration` (the App's). |
| `X-GitHub-Hook-Installation-Target-ID` | The installation's ID, on the App's deliveries. |

The payload has the event's fields (`action`, the object, such as `issue`,
`pull_request`, `comment`, `milestone`, `release` or `workflow_run`, and
others the event has, such as `label`, `review` or `changes`), the `repository`, the `sender`, and on the App's deliveries
the `installation`. The signature is checked over the raw body, before any
JSON parsing:

```sh
openssl dgst -sha256 -hmac "It's a Secret to Everybody" < body.json   # matches the header's hex
```

```python
expected = "sha256=" + hmac.new(secret, raw_body, hashlib.sha256).hexdigest()
hmac.compare_digest(expected, headers["X-Hub-Signature-256"])
```

The receiver's answer decides the delivery's state: 2xx is `delivered`,
anything else (or no answer within 10 seconds) `failed`. Either way the
attempt is logged.

## Using it from tests

A test starts the binary, reads its first line and drives it over HTTP. With
Rust:

```rust
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

/// A running simulator, stopped when dropped.
struct GitHub {
    child: Child,
    api: String,
    control: String,
}

impl GitHub {
    fn start(config: &std::path::Path) -> Self {
        let binary = std::env::var("DRASI_GITHUB_SIMULATOR")
            .unwrap_or_else(|_| "../drasi-core/target/debug/drasi-github-simulator".into());
        let mut child = Command::new(binary)
            .arg(config)
            .stdout(Stdio::piped())
            .spawn()
            .expect("the simulator starts");
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .expect("the simulator prints its URLs");
        let urls: serde_json::Value = serde_json::from_str(&first).unwrap();
        Self {
            api: urls["apiUrl"].as_str().unwrap().to_owned(),
            control: urls["controlUrl"].as_str().unwrap().to_owned(),
            child,
        }
    }
}

impl Drop for GitHub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
```

Within drasi-core, or with the crate as a dependency, a Rust test can run it
in-process instead:

```rust
let simulator = drasi_github_simulator::Simulator::start(Config::from_json(&config)?).await?;
let (api, control) = (simulator.api_url(), simulator.control_url());
```

With Node:

```js
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

export function startSimulator(binary, config) {
  const child = spawn(binary, config ? [config] : [], { stdio: ["ignore", "pipe", "inherit"] });
  return new Promise((resolve, reject) => {
    child.once("exit", (code) => reject(new Error(`the simulator exited with ${code}`)));
    createInterface({ input: child.stdout }).once("line", (line) => {
      const { apiUrl, controlUrl } = JSON.parse(line);
      resolve({ apiUrl, controlUrl, stop: () => child.kill("SIGTERM") });
    });
  });
}

const github = await startSimulator(process.env.DRASI_GITHUB_SIMULATOR);
const control = (method, path, body) =>
  fetch(github.controlUrl + path, {
    method,
    headers: { authorization: "Bearer sim-control-token", "content-type": "application/json" },
    body: body && JSON.stringify(body),
  }).then((response) => response.json());
await control("POST", "repositories", { fullName: "acme/widgets" });
const { object, deliveries } = await control("POST", "repos/acme/widgets/issues", { title: "Widget breaks" });
github.stop();
```

A good test makes a change, delivers, and waits for what the application
does: a dispatch or task in `GET /control/state`, a request in
`github.requests`, or its own output. Faults, holds, `fail-next`, `drop` and
`replay` then make each failure case one request away.

## Connecting a Drasi host

Point the host at `apiUrl`, and the simulator's webhooks at the host. For the
GitHub source (`drasi.source/github`), with the walkthrough's configuration:

```yaml
sources:
  github:
    kind: drasi.source/github
    config:
      path: data/github.redb                # the source's journal
      apiUrl: http://127.0.0.1:51477/       # the simulator's apiUrl
      token: sim-token
      webhookSecret: It's a Secret to Everybody
      repositories: [acme/widgets]
      port: 8080                            # the webhook's url points here
      deliveryLogs: [{repository: acme/widgets, hookId: 1}]
      deliveryCheckIntervalMs: 1000
```

With an App configured, bind the `drasi.identity-provider/github-app` identity provider (its
`appId`, `privateKey` and `apiUrl`) instead of `token`. Use `{"app": true}`
for the webhook's `hook` and in `deliveryLogs`; reading the App's delivery log
takes the provider's `appJwt: true`.

Agent Activator's GitHub reaction takes the same `apiUrl`, and a user token
(for agent tasks) or the App (for dispatches).

## Schemas

| File | Describes | Checked by |
|---|---|---|
| [`schemas/config.schema.json`](schemas/config.schema.json) | The configuration file (JSON Schema draft 7). It states the few rules it can't express, which the simulator checks. | `tests/schemas.rs`: it accepts what the simulator accepts, and refuses what the simulator refuses. |
| [`schemas/control.openapi.json`](schemas/control.openapi.json) | Every control route: its parameters, body, answers and errors (OpenAPI 3.1; its schemas are also valid JSON Schema draft 7). | `tests/schemas.rs`: a session uses every route and checks each body and answer against it. |
| [`contracts/`](contracts/README.md) | The REST and GraphQL answers GitHub gives. | `tests/contracts.rs`. |

An editor can check a configuration against the schema: in VS Code, map the
file to it with the `json.schemas` setting. Don't add a `$schema` field to the
file itself; the simulator refuses it, as it refuses any unknown field.

## Contracts with GitHub

[`contracts/`](contracts/README.md) holds GitHub's answers to every REST
operation and GraphQL query above that Drasi's GitHub components use:
redacted recordings of api.github.com, and documented shapes where there is
no recording yet.
`tests/contracts.rs` checks that each of the simulator's answers has GitHub's
status, only fields GitHub has (with GitHub's types), and every field those
components read. The contracts README covers provenance, recording again and
the follow-ups.

## Limits

- The REST API is a subset, with the fields Drasi's components read. Its
  objects have fewer fields than GitHub's.
- GraphQL answers only the GitHub source's queries, by `operationName`; it
  doesn't parse the query.
- Delivery logs keep every attempt; nothing expires.
- Pull requests don't merge code. `merged` closes the pull request and sets
  its merge fields.
- Times are the simulator's clock; there is no way to move it.
- A restart loses everything; a test starts a new simulator.
