# `drasi.bootstrap-provider/github-coordinated` configuration

`drasi-bootstrap-provider-github` supplies the starting state of a
[`drasi.source/github`](../../sources/github/CONFIGURATION.md)'s subscribers.
What it does is in the [README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Configuration | Serves |
|---|---|---|---|---|
| `drasi.bootstrap-provider/github-coordinated` | `1` | `1` | none (`{}`) | A `drasi.source/github`: each subscriber's snapshot at the journal head, or its catch-up from the journal |

Any configuration is refused: the source's coordinator opens the provider with
the source's own journal, repositories, client and stream. Name the provider on
its source, with no `config`:

```yaml
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: /run/secrets/drasi.json}}
identityProviders:
  github:
    kind: drasi.identity-provider/github-app
    config:
      appId: "123456"
      privateKey: ${secret:vault/github-app-key}
      repositories: [acme/widgets]
sources:
  github:
    kind: drasi.source/github
    stateStore: main
    bootstrap: {provider: github-bootstrap}
    identity: github
    config:
      path: data/github.redb
      repositories: [acme/widgets]
      webhookSecret: ${secret:vault/github-webhook-secret}
bootstrapProviders:
  github-bootstrap: {kind: drasi.bootstrap-provider/github-coordinated}
```

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace | Element identity |
|---|---|---|---|---|---|
| `drasi.bootstrap-provider/github-coordinated` | durable | `drasi.protocol.github.coordinated-snapshot` (version 1) | the subscriber's | served source | none declared: the source's coordinator builds the provider from the source's own request, so its element IDs are the source's (the source declares `drasi.protocol.github.elements`) |

The graph refuses the provider on any other source when its edge binds. The
source does not require it: a query without the provider starts from the live
stream. A snapshot holds only the nodes whose node labels, and the relations whose
relation labels, the requesting query declares; a query that declares none
gets every element. Its handover (the journal's identity and the head it was read at)
is kept in the query's bootstrap state and committed with its watermark. A
completed handover is reused on restart, not replaced.
