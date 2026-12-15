# MySQL sources

`drasi-source-mysql` streams MySQL row-based binary logs into a
ComputationGraph (plugin ABI 0.1). Four factories, each at implementation and
configuration version `1`:

| Factory | Output |
|---|---|
| `drasi.source/mysql-changes` | Untracked row changes |
| `drasi.source/mysql-untracked-transactions` | Untracked whole transactions |
| `drasi.source/mysql-transactions` | Whole transactions for any number of subscribers |
| `drasi.source/mysql-positional-changes` | Untracked `@N` rows (MySQL 5.7 / limited metadata) |

Each factory declares its progress contract: `transactions` resumes from its
own port view (the oldest position its running subscribers saved) and
requires that view's storage to be durable, which the graph checks when it
binds it; the untracked factories declare volatile progress and resume at
`startFrom` after a restart. Every factory serves any number of
subscribers; there are no separate shared kinds. With `transactions`, queries
subscribe and unsubscribe at any time. With `startFrom: snapshot` each takes
its own coordinated snapshot; with `startFrom: position` a new query starts
with the live stream. In both, a returning query that the source has passed
catches up through a second binlog reader, so the other queries are never
delayed. A stopped query does not hold the server's binlogs: the server's
binlog expiry decides how long it can stay away, also while every query is
stopped. Durable queries bootstrap through the paired provider on the
source's `bootstrap` input; the graph refuses one that cannot reach it when
its edge binds (`CatchUpUnavailable`). See
[DESIGN.md](DESIGN.md#subscribers).

```sh
cargo build -p drasi-source-mysql --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: capture, element identity and types, cursors and
  binding, snapshot handover (FTWRL), positional profile, retention checks, DDL
  policy, pause, reconnection, lifecycle, erase, management and security.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges,
  secrets and update boundaries; server prerequisites; failures and runbook.

Minimal configuration:

```json
{"stream": "orders", "database": "shop", "user": "drasi",
 "password": {"secret": "mysql-password"}, "tables": ["orders"]}
```

`stream` is derived: a graph definition leaves it out and DrasiLib fills
it with the `out` port's stream; a host building the configuration by hand
supplies it, as here.

Initial data comes from the paired providers in
[`drasi-bootstrap-provider-mysql`](../../bootstrap-providers/mysql), which take the
same flat settings. MariaDB is not supported.

## Qualification

`make test-mysql-plugins` builds the three MySQL libraries and runs the Host
suite (`mysql_components`) with Podman, static and dynamic, on both Tokio
flavours. The crate's own live suite (`tests/live_replication/main.rs`, Podman, ignored by
default) drives the shared engine directly through test-only adapters (erase,
pause across server timeouts, reconnect after a killed session, DDL policy,
large transactions, extended types, process exits, coordinated snapshots,
query-owned replay and catch-up readers) and builds its graph cases from this
plugin's factories:

```sh
cargo test --locked -p drasi-source-mysql --test live_replication -- --ignored --test-threads=1
```
