# GitHub bootstrap provider

`drasi-bootstrap-provider-github` registers `drasi.bootstrap-provider/github-coordinated`, the
provider paired with the [GitHub source](../../sources/github). It gives each
query that reads the source its starting state, so a query that starts or
rebuilds sees the repositories as they are, not only what changes after it
starts.

- **New subscriber.** Its snapshot is everything the source holds of the
  served repositories (each repository and its owner; open issues and pull
  requests with their labels, milestones, reviews, checks, authors,
  assignees, the issues each pull request closes and each issue's parent;
  their comments and review comments, unless the source's `readComments` is
  off; the latest release; workflow runs; recent event nodes), read at the
  source's journal head in one consistent view. The source's
  [domain model](../../sources/github/DOMAIN-MODEL.md) lists what a whole
  read covers and costs. While the source runs, it
  first reads every served repository from GitHub's REST API again (within the
  source's `snapshotReadTimeoutMs`). What that read changes is journaled, so
  every other subscriber sees it too. The journal head is the subscriber's
  handover: its live stream starts after it, so a delivery during the
  snapshot is neither lost nor applied out of order. While the source is
  stopped, the snapshot is what its journal holds. The source reads the
  repositories when it starts (`readOnStart`), and those changes follow live.
- **Returning subscriber.** It catches up from the source's journal after its
  saved position, without affecting the live stream or other subscribers. If
  those records are no longer retained, or the journal was replaced, only
  that subscriber resets or fails, as its recovery policy says.

The provider is opened by the source's coordinator. It takes no configuration
and does no I/O of its own: the source owns the journal, the GitHub client and
the credentials. Configuration is in [CONFIGURATION.md](CONFIGURATION.md); the
provider follows the [bootstrap provider standard](../STANDARD.md).

## Source coordination

Journal ownership and reader cleanup follow the merged source's
[state ownership](../../sources/github/DESIGN.md#owned-and-borrowed-state) and
[lifecycle](../../sources/github/DESIGN.md#lifecycle) contracts. Coordinator
Stop retains unfinished cleanup for retry and joins readers before releasing
their holds. Passing the conformance suite does not establish full component
acceptance.

## Tests

`tests/conformance.rs` uses the real `coordinated_factory()` with the real
source through public SDK APIs. On both Tokio runtime flavours it runs
`PairedBootstrapConformance` declaration, coordinator rules, a stopped
nonempty journal's all-label and Issue-only sessions, and handover. The
source is a dev-dependency only; it has no dependency back on this crate.
Seeding and reopening use the SDK kit's instance and graph scope, preserving
the journal's ownership binding across the session.
Production uses only the SDK and shared GitHub helpers, with no duplicated
coordinator implementation or standalone simulator dependency.

## Consistency

A snapshot is exact: it is the journal's state at one head, read in one
transaction, and the subscriber's live stream starts after that head, so a
delivery admitted during the snapshot reaches the subscriber once, after it.
How current it is depends on the source: a running source reads GitHub
again first, within `snapshotReadTimeoutMs`. If that read fails or times out,
the snapshot holds what the source last read, with a warning, and the
source's later reads follow live.

## Labels

A snapshot reads only what the subscriber asks for: the nodes whose node
labels, and the relations whose relation labels, its query reads; a query
that declares no labels (because middleware may rename them) gets every
element. Nodes come before relations, so a relation never precedes its
nodes. A catch-up replays the source's journal records as the source emitted
them, whole.

## Owned work and stop

Each snapshot or catch-up is read by one owned reader at a time, which
streams to the subscriber through a bounded channel, so a slow subscriber
slows the reader rather than the snapshot being held in memory. The stream
completes only after its reader finished; a dropped stream stops its own
read, and a stale one never touches a later read. Stop stops the reader and
joins it, and lets go of the journal records a catch-up held. A read has 30
minutes, the subscriber's pace included.

## Failures

- A failed journal read fails the session: the stream yields the error and
  the snapshot never completes. The subscriber retries it as its recovery
  policy says.
- A returning subscriber whose records the journal no longer holds, or whose
  position is of another journal, is answered `ResetRequired`, and only it
  resets or fails.
- A saved handover that disagrees with the subscriber's progress, or with the
  source's journal binding, is refused rather than silently replaced.

## What it needs

The paired `drasi.source/github` (the graph refuses the provider on any other
source), with a persistent state store for its subscribers' progress. GitHub
itself is the source's: its token or identity provider, and its webhooks.

## Limitations

- Each new subscriber's snapshot first reads every served repository from
  GitHub again, which costs REST and GraphQL requests
  ([cost](../../sources/github/DOMAIN-MODEL.md#reads-and-their-cost)); a source serving many
  repositories pays it per new subscriber.
- A snapshot holds the source's state as the journal keeps it: objects the
  source retired (closed past `closedRetentionMs`, events past
  `eventRetentionMs`) are not in it.
