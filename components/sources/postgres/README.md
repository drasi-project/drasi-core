# PostgreSQL source

`drasi-source-postgres` streams a PostgreSQL logical-replication
publication into a ComputationGraph (plugin ABI 0.1.0). It provides two
factories, each at implementation and configuration version `1`:

| Factory | Output |
|---|---|
| `drasi.source/postgres-transactions` | Whole committed transactions, for any number of atomic persistent subscribers |
| `drasi.source/postgres-changes` | One envelope per row change, for any number of memory or persistent subscribers |

Subscribers subscribe, stop, return and unsubscribe while the source streams;
none of these restarts the walsender or affects the other subscribers. With
`coordinatedSnapshot`, a later subscriber's snapshot uses a temporary slot. In
every mode, a returning persistent subscriber catches up from a temporary copy
of the source's slot. A stopped subscriber holds no WAL while others run;
while every subscriber is stopped, the slot keeps at most
`stoppedHistoryLimitBytes` of WAL. Persistent subscribers bootstrap through
the paired provider on the source's `bootstrap` input; the graph refuses one
that cannot reach it when its edge binds (`CatchUpUnavailable`). There are no
separate shared source kinds: both factories serve any number of
subscribers.

```sh
cargo build -p drasi-source-postgres --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: modes, cursors and feedback, the source
  binding, slot ownership, reconnection, lifecycle, management and security.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults,
  ranges, secrets and update boundaries; server prerequisites; erase and
  failure runbook.

Minimal configuration (a managed slot, created by the source on first start):

```json
{"stream": "orders", "database": "shop", "user": "drasi",
 "password": {"secret": "postgres-password"}, "publication": "drasi_orders"}
```

`stream` is derived: a graph definition leaves it out and DrasiLib fills
it with the `out` port's stream; a host building the configuration by hand
supplies it, as here.

Initial data comes from the paired providers in
[`drasi-bootstrap-provider-postgres`](../../bootstrap-providers/postgres), which
take the same settings.

## Qualification

```sh
make build-test-plugins
cargo test -p drasi-source-postgres --test live_transactions -- --ignored --test-threads=1
```

The live suite needs a Docker-compatible runtime (Podman works). It runs the
source, bootstrap and stored-procedure components through both the static
definitions and the built libraries; set `DRASI_PLUGIN_DIR` for a
non-default library directory. A missing library fails the suite rather than
skipping it.
