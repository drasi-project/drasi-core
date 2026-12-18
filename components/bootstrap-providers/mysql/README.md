# MySQL bootstrap

This bootstrap-only library reuses the existing MySQL snapshot protocol in
`drasi-mysql-common`. It opens no connection at construction and creates no
source, private query, graph or forwarding service.

Standalone SQL loading supports MySQL 5.7.9 or newer; coordinated loading retains
its MySQL 8.0.20/FULL-metadata/commit-clock requirements. MariaDB is not claimed.
The owned connection layer supports `mysql_native_password` and
`caching_sha2_password`.

| Factory | Query/source contract |
|---|---|
| `drasi.bootstrap-provider/mysql-coordinated` | Each subscriber of a transaction source: its snapshot, or its catch-up |
| `drasi.bootstrap-provider/mysql-snapshot` | Query-scoped repeatable-read snapshot without a replication or handover claim |

Every factory declares its bootstrap output, which the graph checks when the
provider's edge binds; see the
[bootstrap provider standard](../STANDARD.md).

The coordinated factory takes **no configuration**. It pairs with the
MySQL source through its declared coordination protocol: `drasi.source/mysql-transactions`
configured with `startFrom: snapshot` declares (and requires) that protocol;
with `startFrom: position` it declares it without requiring it.
Connect the provider node to that source's `bootstrap` input. The source's
coordinator opens its query's provider from the source's own identity, stream, server id,
tables, keys and retention, and connects with the source's current activation
credentials; the graph refuses the provider on any other source, and refuses
an unpaired provider on a coordinated source, when the edge binds. Each query
loads only the selected tables whose label (the table name) it declares.

The source serves any number of queries, and each opens its own provider:

- **Snapshot.** A query without a saved position takes its own coordinated
  snapshot, also while the source streams for other queries. A memory query
  (volatile progress) takes one at every start; a durable query keeps its
  handover as durably as its progress. A query's reset clears its completed
  handover (only an unfinished one outlives it), so it takes a new
  snapshot. A query of a
  source started from a position takes no snapshot: its session completes at
  once, and it starts with the live stream.
- **Catch-up.** A returning durable query sends its saved position. The
  provider opens a second, finite binlog reader there (it registers no
  replica, so the source's own reader is untouched), reads up to the binlog
  head it read when it started, and replays every committed transaction after
  the saved position, exactly as the source emitted it. Its handover is the
  last transaction it replayed. Labels do not apply: a query receives whole
  transactions, as from the source. When the server no longer retains the
  saved position, or the query saved none yet, the provider answers
  `ResetRequired`, and only that query resets (`autoReset`) or fails
  (`strict`). This works the same for sources started from a snapshot or a
  position.

The source never re-reads its stream for a returning query, so a durable
query must bootstrap through this provider on the source's `bootstrap` input.
The graph refuses one that cannot reach it when its edge binds
(`CatchUpUnavailable`). A stopped query does not hold the server's binlogs;
the server's binlog expiry decides how long it can stay away and still catch
up.

The `snapshot` factory takes the options a snapshot shares with the MySQL
source (connection, credentials, TLS, `tables`, `tableKeys` and the protocol
limits) plus `labels`, and refuses the source's replication, start,
transaction and reconnect settings; every field and default is in
[CONFIGURATION.md](CONFIGURATION.md). The served source (whose element
identities it uses) and its stream come from the graph relation, not from
configuration. It takes no `sourceProgress`, requires an explicit `tables`
allowlist, and performs no global read lock, binlog
query or replication registration. It reuses the same owned connection, bounded
binary cursor, key/value decoding and server-observed cleanup as coordinated
loading. It returns no source watermark or durable handover record. This
preserves standalone initial loading without treating a cursor sampled after
starting a read transaction as a gap-free CDC boundary. Use the coordinated
factory when initialization must hand over to replayable live changes.

Standalone settings support manual `tableKeys` and views under SELECT-only
credentials; a table or view without a primary key needs a `tableKeys` entry
(identity is never inferred from a column name). An optional factory-level `labels` array
restricts scanning to requested names in the configured allowlist; names outside
that allowlist are logged and excluded, and unrequested tables are not inspected.
An absent or empty `labels` array selects the whole allowlist. A query's
declared labels narrow the selection further; the configuration stays the
upper bound. Completed volatile
queries refresh their snapshot on restart; persistent query initialization does
not silently discard committed state. Nontransactional tables can be scanned,
but repeatable-read does not make their data transactionally consistent.
SQL cursor text is converted by MySQL to the negotiated UTF-8 encoding, so
standalone loading does not incorrectly impose a raw-binlog UTF-8-only column
restriction on tables such as MySQL 5.7's default latin1 tables.

The coordinated implementation samples the server clock before establishing
the snapshot, uses `FLUSH TABLES WITH READ LOCK` to establish a consistent InnoDB view and
binlog boundary, and releases the global lock before scanning. It pins selected
table definitions and streams through bounded binary server cursors. Initial
and live rows share typed `mysql:v1:` identities and value conversions.
`tableKeys` supplies explicit graph key columns when the database
primary key is not the intended identity. Their actual values must be non-null;
nullable column declarations alone do not prevent loading.

Persistent initialization retains its versioned ownership metadata in the
query's borrowed, bounded bootstrap state. Completion metadata and the cursor
are committed by the query together.

A snapshot boundary includes a constant-size proof of its binlog file's identity
(a hash of the file's format description event), so neither the provider nor
the source re-reads the file prefix, however large the file.
The source verifies retained history before admitting live changes. Keep the
anchor file and subsequent history; missing or reused history is an error.

Cancellation drops the stream and signals its owned reader. Stop retains and
joins cleanup, including server-observed retirement of this operation's actual
sessions. Stop abandons a read at once, even one waiting on an unresponsive
server; every read is also bounded by `ioTimeoutMs`. A stop waits up to twice
`ioTimeoutMs` (plus a short backoff) for the sessions to be retired, and
otherwise fails while the cleanup stays owned. Each later stop abandons the
cleanup attempt in flight and starts a fresh one, so once the server answers
again a stop retires the sessions and succeeds. Failed attempts are logged, not
reported by that stop. It never kills an unrelated lock holder. The lock timeout is not a
hard bound on an unrelated application's pause: MySQL can retain a waiting
`FLUSH TABLES` until a pre-existing read finishes.

Owned SQL sessions require recorded connection attributes in
`performance_schema.session_account_connect_attrs`. The account-scoped table
works with SELECT-only snapshot accounts; access to all users' attributes is not
required. Every KILL is preceded on the same control connection by a check of
the connection's random handshake marker. A reconnect must recheck it: a
persistent server UUID and reused numeric connection ID are not ownership proof.
Missing, denied or mismatched proof fails closed and retains cleanup obligations.

MyISAM/nontransactional initial data is not silently treated as a consistent
InnoDB snapshot. Row streaming of logged nontransactional changes is separate.
Bootstrap is initialization control, not handled-input progress.

```sh
cargo build -p drasi-bootstrap-provider-mysql --features dynamic-plugin
```

Static and separately built dynamic hosting use the same plugin SDK contract
inside the hosting DrasiLib instance.
