# GitHub source

`drasi-source-github` registers `drasi.source/github` (implementation `1`,
configuration version `1`, plugin ABI 0.1), with one output port, `out`,
whose records carry the component's own ID as their namespace. It keeps a graph of
what happens in GitHub repositories: the repositories and their owners,
issues, pull requests (with their reviews, the checks of their head commit
and derived state such as the overall check status), comments, review
comments, workflow runs, releases and milestones, each one node keyed by its
GitHub ID; the users, commits and labels they name; the relations between
them, such as the issues a pull request closes and a sub-issue's parent; and
an event node for each webhook delivery. Queries and continuous models react
to that graph like any other source's.

- It runs its own HTTP listener for GitHub's webhooks. Each delivery's
  signature is verified, and the delivery is committed to the source's
  journal before GitHub gets its 2xx.
- Deliveries are signals: the source reads the object's current state from
  the REST API (and links such as closing references from GraphQL), so late,
  repeated or out-of-order deliveries never move an object backwards.
- One endpoint serves several repositories, owners and App installations.
- Deliveries GitHub failed to make are recovered from the webhooks' delivery
  logs. When a log no longer reaches back far enough, the source reads every
  served repository again.
- The journal is replayed to any number of subscribers, each from its own
  position. The paired provider `drasi.bootstrap-provider/github-coordinated`
  gives a new subscriber the current state of the served repositories.

| Document | What it covers |
|---|---|
| [DOMAIN-MODEL.md](DOMAIN-MODEL.md) | The contract: labels, element IDs, properties, event nodes and retention |
| [CONFIGURATION.md](CONFIGURATION.md) | Every setting, GitHub setup, examples, operations and troubleshooting |
| [DESIGN.md](DESIGN.md) | How it works: admission, reads, ordering, recovery, lifecycle, security and limits |

Authentication is a GitHub App, through the separately registered
`drasi.identity-provider/github-app` identity provider, or a fixed token
(`token`) for development.

## Review status

The source is under review. Two Stop/cleanup blockers remain unresolved:
Abort can detach refresh tasks that write after successful Stop, and
coordinator cleanup can swallow snapshot-reader Stop failures and lose
retry ownership. Its journal/deduplication-state ownership and cancellation
of in-flight reads during Drain are also **unapproved standards departures**.
The [design](DESIGN.md#unresolved-review-findings) records these explicitly;
passing tests do not establish component acceptance.

## Build and link

As a dynamic plugin, which a host loads through the plugin ABI:

```sh
cargo build --locked -p drasi-source-github --features dynamic-plugin
```

Linked statically, a Rust host registers the same definition without a
library file: `drasi_host_sdk::plugins::PluginLibrary::from_definition(drasi_source_github::plugin()?)`.
Load or link the paired provider (`drasi-bootstrap-provider-github`) and,
for a GitHub App, the identity provider beside it.

## Example

A source serving two repositories, with its webhook on loopback port 8080
and a fixed token. Its subscribers' progress needs a persistent state
store. This example needs neither the separate identity provider nor the
paired bootstrap plugin. `stream` is derived: a graph definition leaves it
out and DrasiLib fills it.

```json
{
  "version": 1,
  "stateStores": {
    "main": {"kind": "drasi.state-store/rocksdb", "config": {"path": "data/state"}}
  },
  "sources": {
    "github": {
      "kind": "drasi.source/github",
      "stateStore": "main",
      "config": {
        "path": "data/github.redb",
        "repositories": ["acme/widgets", "acme/gadgets"],
        "token": "${secret:GITHUB_TOKEN}",
        "webhookSecret": "${secret:GITHUB_WEBHOOK_SECRET}",
        "port": 8080,
        "deliveryLogs": [{"repository": "acme/widgets", "hookId": 1}]
      }
    }
  }
}
```

Register the paired bootstrap plugin and bind a provider to the source's
`bootstrap` input when subscribers need its coordinated starting state.

A query then reads the model, for example the open pull requests whose
checks failed:

```cypher
MATCH (pr:PullRequest {state: 'open', checks: 'failed'}) RETURN pr.number, pr.title
```
