# GitHub source design

## Purpose and scope

`drasi.source/github` turns GitHub repositories into the
[GitHub domain model](DOMAIN-MODEL.md), live: their objects, the users,
commits, labels and milestones they share, and the relations between them.
It covers nine events with event nodes (`pull_request`, `issues`,
`issue_comment`, `pull_request_review`, `pull_request_review_comment`,
`workflow_run`, `release`, `sub_issues`, `push`), plus `check_run`,
`check_suite` and `status` as signals to refresh a pull request's checks, and
`repository` and `milestone` as signals to read those again. It reads,
through the REST API and, for the links REST lacks, GraphQL; it never writes
to GitHub. Reactions that act on GitHub use `drasi-github-common`'s client
and authentication.

## Architecture

```mermaid
flowchart LR
  GH[GitHub webhooks] -->|signed POST| L[Listener]
  L -->|admit: event node, delivery ID, reads owed| J[(redb file: state + journal)]
  J -->|reads owed| D[Dispatcher]
  D -->|REST and GraphQL reads| API[GitHub REST and GraphQL APIs]
  D -->|diffs| J
  LOGS[Delivery logs] -->|failed deliveries| J
  J -->|replay from each subscriber's position| OUT[out port]
  J -->|snapshot at head / catch-up| BP[Paired bootstrap provider]
```

One redb file holds both what the source knows of GitHub and its journal:

- **State.** Every element it has written, grouped by the object or delivery
  that owns it (a pull request owns its node, its reviews and its head's
  checks, and its relations to what it names), with indexes by number, head
  commit, comment parent and expiry. A shared node (a user, organization,
  commit, label or milestone) is held by every object that names it, through
  one record per holder, and goes with the last; its content changes only for
  a read that started no earlier than the one that last changed it, so an
  older read of one object never moves back what a newer read of another
  wrote. A link (the issues a pull request closes, an issue's parent) is a
  fragment of its own, read on its own and removed with its issue or pull
  request. A comment's `COMMENTS_ON` is the store's to make: the comment names
  its issue or pull request by number, and the store links it once it holds
  that.
- **Journal.** Each write that changes the graph appends one complete source
  transaction at the next sequence, in the same redb transaction as the
  state, so the two never disagree. A position is `(epoch, sequence)`; the
  epoch identifies the journal file. Admissions, the reads they call for and
  retirement write at once; each write that moves the journal's bounds
  (appending, retiring, releasing) holds them from reading to publishing the
  new ones, so every record gets its own sequence and the head the output
  follows never moves back.
- **Deliveries.** The delivery IDs handled, the reads still owed, and each
  delivery log's cursor.

Writes are diffs: an object read again replaces what it owned, and only the
elements that differ are journaled, so reading unchanged state costs nothing
downstream.

## Admission

The listener verifies `X-Hub-Signature-256` with HMAC-SHA256 in constant time
against `webhookSecret` (and `webhookSecretSecondary`). It limits the body to
`maxPayloadBytes`, and checks `X-GitHub-Event` and `X-GitHub-Delivery`. A
delivery about a repository the source does not serve is acknowledged and
ignored. Otherwise, one durable redb transaction records the delivery ID, its
event node and the reads it calls for, and only then does the listener answer
202. A delivery ID already handled answers 200 and changes nothing. A failed
write answers 500, so GitHub records the failure and the delivery log can
recover it. `ping` answers 200.

## Reads and ordering

A delivery is a signal to read the object it names from the REST API: an issue
or pull request by number, a comment, review comment, workflow run or release
by ID, a milestone by number, a repository by name. A review event reads its
pull request. A check or status event reads the open pull requests whose head
is that commit, found through the head index; if the store has none for the
commit, the source asks GitHub. A `pull_request` delivery also reads the
issues the pull request closes (GraphQL `closingIssuesReferences`), and after
`opened` or `edited` reads them once more about 30 s later, because GitHub can
attach a link a moment late; that later read is queued with the time it is
due, survives a restart, and merges with no read due now. A `sub_issues`
delivery reads the sub-issue's parent, in the sub-issue's repository if the
source serves it. The first delivery about a repository since the source
started reads the repository, with its owner. The dispatcher runs the reads:

- Reads of one object never overlap. Each read starts after the delivery that
  asked for it was admitted, so the state applied last is at least as new as
  every delivery about the object. A late or repeated delivery reads current
  state again, which changes nothing or moves forward.
- Reads of different objects run concurrently, up to `readConcurrency`. Reads
  queued for the same object merge.
- A transient failure (connection loss, timeout, 5xx, 429, rate-limited 403)
  is retried with backoff from 1 s to 5 min, or after GitHub's `Retry-After`.
  A refusal drops the read, with a warning. 404 and 410 mean the object is
  gone, and its node is deleted.
- Reads owed survive a restart: they are in the store until done.

A whole-repository read (at start, when `readOnStart`; when a delivery log has
a gap; for a snapshot) reads each served repository and its owner, and lists
its open issues, pull requests and milestones, its latest release, the issues
its open pull requests close and how many review threads they have, and its
open issues' parents (two paged GraphQL queries). With `readComments`, it also
lists the comments of each open issue and pull request the issue listing
counts any for, and the review comments of each open pull request with review
threads. Each listed object is applied only if no read of it that started
later was applied first, so a delivery during the listing is never undone. An
object held open but no longer listed is read on its own, because it closed,
moved or was deleted, and so is a comment held but no longer listed. A
repository deleted, or renamed or transferred out of the configured set, goes
with everything the source holds of it.

## Recovery from delivery logs

For each configured delivery log (the App's, a repository webhook's, or an
organization webhook's), every `deliveryCheckIntervalMs` the source reads the
log, newest first and page by page, back to the last entry it examined.
Failed deliveries it has not handled are fetched and admitted, oldest first,
and then the cursor moves. The first check only records where the log stands;
what came before is covered by reading the repositories. When the log no
longer reaches the cursor within `maxPages`, the source reads every served
repository again.

## Output, positions and subscribers

The output replays the journal in order as transaction envelopes carrying
their journal position, not a producer identity of their own, so the source
takes no output incarnation. Their transport sequence continues above both
the subscribers' confirmed transport sequence and the port's sequence floor
in this process, so a recreated source never numbers at or below what the
port already carried. The source's port view tells it the oldest position
its active subscribers have saved:

- **Start** resumes after that position, or after the retired records.
- **Retirement** deletes records every holding subscriber has handled, but
  never one not yet sent or one a catch-up still reads.
- **Re-read.** When a returning subscriber's re-read is requested, the output
  moves back to the confirmed position.
- **Stopped history.** While no subscriber holds the history, the journal
  keeps at most `stoppedHistoryLimitBytes` and releases the oldest records
  beyond it. A subscriber that returns behind them takes a new snapshot or
  fails.
- **Full journal.** While subscribers hold the history and the journal
  reaches `maxJournalBytes`, a delivery's write fails, GitHub records the
  failure, and the delivery log recovers it once there is room.

The paired provider reads the same store. A new subscriber's snapshot is the
state at the journal head, read in one consistent view, after the running
source reads every repository again (within `snapshotReadTimeoutMs`); the head
is its handover. Each element in it carries the time of its last change, which
the store keeps with the element and which the live stream gave that change.
A returning subscriber's catch-up reads the journal after its
position, under a hold that keeps those records until it is done. If they are
gone, or the journal was replaced, that subscriber alone resets or fails.

Each snapshot or catch-up is read by one owned reader (`SnapshotWorker`) at a
time, which streams to the subscriber through a bounded channel (256 elements
or records), so a slow subscriber holds the reader back rather than the
snapshot being collected in memory. A snapshot selects nodes by the node
labels the subscriber reads and relations by its relation labels, nodes
first. Its stream completes only after its reader has finished; a dropped
stream stops its own run, and a stale stream never reads, stops or joins a
later one. The provider's Stop stops the reader and joins it, so nothing runs
after it. A read has 30 minutes, the subscriber's pace included, so a
subscriber that stalls does not pin the journal's read transaction.

A confirmed position from another journal (the file was replaced) is not used
to resume or retire: each subscriber that holds one finds that its position is
of another journal at its own catch-up or re-read check, and resets or fails
alone. Every position the source resumes from is of its own journal.

The source publishes its data schema (`source_schema_reader`): every node
label, and every relation with the labels of the nodes it joins, from
`drasi-github-common`'s `schema`, which the source's end-to-end tests check
against what it emits. Properties are in [DOMAIN-MODEL.md](DOMAIN-MODEL.md).

## Owned and borrowed state

The source owns its redb file (`path`), which binds it to the source's ID; a
file another source created is refused. It borrows GitHub, its credentials
(the bound identity provider, or `token`), and its subscribers' progress, which
the Host keeps durably.

The journal also holds what is not a replay position: the handled delivery
IDs, each delivery log's cursor, the reads owed and each element's expiry.
The source standard keeps such state in the Host's `component_state`; this
source departs from it, because each of these changes in the same write as
the journal records it explains. A delivery's ID, its event node and its owed
reads commit together, so a crash never leaves a delivery handled without
its reads, or a read applied without its record. A source without Host
admission has no write that commits component state with its output.

## Lifecycle

| Hook | Behaviour |
|---|---|
| Initialize | Checks that the journal's directory exists. Opens nothing. |
| Start | Waits for the port view, opens the store, binds the listener (`host:port`, optionally TLS), and starts the workers: the listener, the read dispatcher, the repository reader, the delivery-log reader, retention and the progress follower. Each is registered in the component's telemetry scope (`spawn_component_worker`), so its logs are the source's and the SDK reports a panic when it happens. From the first worker on, the activation owns what it started: a Start that fails or is cancelled leaves it to the Stop the graph calls next, which joins it, and the store work it began ends before the next Start goes on. |
| Pause | The listener answers 503 with `Retry-After`. Pause returns once the deliveries being admitted are committed, the dispatcher's reads in flight have finished, and every worker is at a boundary with the journal writes it started committed; nothing reads GitHub, writes the journal or is sent until Resume. The progress follower keeps running: it only retires and releases history as the subscribers' progress moves, like a database source's standby feedback. An expired or cancelled Pause leaves the source running. |
| Resume | Reopens admission, the workers and the output. |
| Stop | `Drain` lets the deliveries being admitted finish (the listener drains its connections); `Abort` stops at once. Background reads and checks stop at once either way: each owed read stays in the journal until it is applied, and the next activation runs it. The workers get a `StopSignal`, and are joined with the SDK's helpers within the deadline; one still running then keeps the source's ownership, and the retryable Stop is retried. A stopped worker stops waiting for its store work, which runs on: Stop returns only once that work has ended, so no write lands after it. A worker's earlier failure was reported through the output, and Stop does not report it again. |
| Dispose | `Erase` deletes the journal file this source created, once the process's store of it has closed (waiting for its last holders, up to the deadline). A missing file, or another source's, is left alone. |

A source created by its coordinator (when a paired provider is configured)
shares the store with it; one source at a time owns the coordinator. The
process keeps one store per file: a store keeps its place until its database
has closed, and opening the file again waits for that.

## Management

The source has no in-place updates. Each field's change class is published:
the journal file, repositories and API URL are `state` (changing them
rebuilds the subscribers' state); everything else is `runtime` (the source
restarts). The stream is derived from the graph and enters no fingerprint.
Secrets change no fingerprint either: the Host resolves them anew when it
restarts the source.

## Security

- Every delivery must carry a valid HMAC of its exact body; verification is
  constant-time. Two secrets may be accepted at once, for rotation.
- The listener binds loopback by default; expose it through a reverse proxy
  or with TLS (`tlsCertificatePem`, `tlsPrivateKeyPem`).
- Bodies are limited by `maxPayloadBytes`, headers by `headerReadTimeoutMs`,
  connections by `maxConnections`, and each request by `requestTimeoutMs`.
- The REST client stays on the configured API origin, pins the API version,
  and bounds response bodies. Tokens are never logged.
- With a GitHub App, the source asks for tokens per repository or owner; the
  App's key stays with the identity provider.

## Failures

| Failure | Effect |
|---|---|
| GitHub unreachable or rate-limited | Reads retry with jittered backoff, longer when GitHub asks (`Retry-After`, a rate limit's reset; at most an hour); deliveries keep being admitted. |
| A read refused (403, 401 after a fresh token) | The read is dropped with a warning; a later delivery or a whole read tries again. |
| The journal full while subscribers hold it | Deliveries answer 500; the delivery log recovers them. |
| The store fails to write | The delivery answers 500. |
| A worker fails (the listener, the dispatcher, the progress follower) | The output fails once with the cause, and readiness is withdrawn; the Host restarts the source. A read that panicked fails it as retryable, as the SDK reports the panic. |
| A delivery log unreadable | Logged; checked again at the next interval. |

## Observability

The source logs through the `log` facade: admissions refused at debug level,
recovered deliveries, read failures and refusals, gaps in delivery logs, and
history released while unheld. `GET /health` answers `healthy` or `paused`,
and 503 while stopping.

## Time

Each change's `effective_from` is when the source wrote it to the journal, in
milliseconds, not GitHub's `updated_at`: the model's derived state (a pull
request's overall check status, the issues it closes) and the shared nodes
change without their object's `updated_at`, and deliveries arrive late or
out of order. A write that leaves an element as it was changes nothing, and
a snapshot gives each element the time of its last change, as the live
stream gave it, so a time condition (`drasi.trueFor`) keeps its clock
through a rebuild ([DOMAIN-MODEL.md](DOMAIN-MODEL.md)).

## Tests

The conformance kit runs on both Tokio flavours, constructing the source as
the Host does, with the Host services it declares bound to the kit's doubles
(`TestHost`):

- Without a paired provider, the factory builds the source, and the kit runs
  `lifecycle`, `cancelled_start`, `erase`, `dispose_matrix`,
  `dispose_after_failed_initialize`, `configuration_round_trip` and
  `change_matrix`. `apply` does not apply: the source has no live updates.
- Through its coordinator, with the progress and credentials bindings
  `create_source` receives, it runs `lifecycle` and `cancelled_start`.

The actual paired-factory integration belongs to the separate
`drasi-bootstrap-provider-github` crate's tests, not a reconstruction of its
factory here. Its `PairedBootstrapConformance` scenarios cover `declaration`,
`coordinator_rules`, `session` over a previously filled journal (all labels
and issues only), and `handover`, on both Tokio flavours.

The kit's loaded-library target binds no Host service, so it cannot construct
the source, which needs its progress binding. Declarations are tested
through `KindDeclarations`. The crate's own tests cover the rules the kit
does not check: workers gated while paused, `declare` and `create` without
I/O, a draining Stop that finishes the delivery in flight, a Stop past its
deadline that is retryable and keeps its workers, a worker failure reported
once, numbering above the port's floor, stable element keys, the history
bound while unheld, catch-up or reset, `replay_retention`, credentials and
secrets kept out of the journal, an Erase that removes only the journal, and
for the paired provider a refused handover of another binding and a snapshot
that fails once its read passes the deadline. Trace context does not apply:
GitHub sends none, and the output is replayed from the journal. There is no
GitHub container: the source's behaviour is tested against
`drasi-github-common`'s fake GitHub with signed deliveries (recorded
payloads in `tests/fixtures`), redeliveries, out-of-order deliveries,
delivery-log recovery, restarts and the pairing, and
the standalone `drasi-github-simulator` in
[drasi-project/test-infra](https://github.com/drasi-project/test-infra), at
`simulators/github/`, checks the fake against GitHub's recorded answers.
Agent Activator's suites run the source against the simulator as a separate
process. Source tests require neither that executable nor a test-infra
checkout.

## Unresolved review findings

The decomposition preserves the implementation, including these blockers:

- Abort can detach refresh tasks that write after a successful Stop. The
  no-write-after-Stop guarantee described above is not met on that path.
- Coordinator cleanup swallows snapshot-reader Stop failures and loses the
  ability to retry cleanup.

The journal/deduplication-state ownership explained above and cancelling
in-flight reads during Drain are **unapproved standards departures**. Their
rationales are not policy approval, and the normative source standard is
unchanged. The shared foundation's commit-status pagination and same-name
check/status findings can also affect the graph's derived CI status.

## Known limitations

- Commit comments are not modeled.
- Check runs are kept only for the head commits of open pull requests the
  source holds.
- A delivery that failed before the source's first delivery-log check is not
  recovered from the log; the start read (`readOnStart`) covers what it
  changed.
- Workflow runs are kept from deliveries; the start read does not list them.

## Differences from the legacy source

There is no legacy GitHub source. The design builds on WorkGraph's GitHub host
(its fake GitHub, evidence and bootstrap), on the current SDK's continuous
models, durable sources and persistent indexes.
