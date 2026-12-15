# SQL Server CDC source

`drasi-source-mssql` streams SQL Server change data capture into a
ComputationGraph (plugin ABI 0.1). It exports one factory,
`drasi.source/mssql-changes`, at implementation and configuration version `1`: one
envelope per row change, replayed from the oldest committed cursor of its
running subscribers, through its port view (`source_progress`). Any number of
subscribers may subscribe, stop and return at any time; a returning
subscriber catches up from the CDC change tables on its own session, without
delaying the others. With `barrierTable` a new subscriber takes a gap-free
snapshot; without it, it starts with the live stream. A stopped subscriber
holds no history; the CDC cleanup retention decides how long it can stay
away, also while every subscriber is stopped. Persistent subscribers
bootstrap through the paired provider on the source's `bootstrap` input; the
graph refuses one that cannot reach it when its edge binds
(`CatchUpUnavailable`).

```sh
cargo build -p drasi-source-mssql --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: the CDC polling model, cursor and binding,
  grouping, commit times, value mapping, snapshot handover and owned markers,
  pause, stop, reconnect, erase, replay retention, management and security.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges,
  the secret and update boundaries; server prerequisites and permissions;
  encryption and authentication; erase, failures and operations.

Minimal configuration (flat; `password` is the only secret):

```json
{"stream": "orders/out", "host": "sql.internal", "database": "shop",
 "user": "drasi_cdc", "password": {"secret": "mssql-password"},
 "tables": ["dbo.Orders"]}
```

`stream` is derived: a graph definition leaves it out and DrasiLib fills
it with the `out` port's stream; a host building the configuration by hand
supplies it, as here.

Initial data comes from the paired providers in
[`drasi-bootstrap-provider-mssql`](../../bootstrap-providers/mssql), which take
the same settings.

## Qualification

**Live SQL Server qualification is explicitly deferred by the user (CW-78).**
The source is verified by unit tests against an in-memory implementation of
its database seam (paging, cursors, grouping, retention, binding, pause,
stop, reconnect, erase and update planning) and by database-free Host checks
of the static and dynamic libraries. The live suite in
`components/host-sdk/tests/mssql_components/` compiles and is kept
current for a future authorized run; see
`components/host-sdk/tests/fixtures/mssql/README.md`.

```sh
cargo test -p drasi-source-mssql
cargo test -p drasi-mssql-common --features sql
```
