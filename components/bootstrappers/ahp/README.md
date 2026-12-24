# AHP Bootstrap Provider

`drasi-bootstrap-ahp` loads a one-shot snapshot of an
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol)
host as graph inserts, using the same mapping as
[`drasi-source-ahp`](../../sources/ahp) (`drasi-ahp-common`). See the source
README for the graph model.

> **Not needed with `drasi-source-ahp`.** The AHP source bootstraps queries
> from its own synchronised state and ignores a configured bootstrap
> provider, because a snapshot read over a separate connection cannot be
> aligned with its stream. Use this provider for snapshot-only scenarios or
> with sources that do not stream AHP state themselves.

For each bootstrap request it opens a new WebSocket connection, calls
`initialize`, pages through `listSessions`, subscribes to each selected
session, every chat of those sessions (including sub-agent chats), and
`ahp-automations://` when supported to read their snapshots,
emits every element as an `Insert` (nodes before relations, filtered by the
requested labels), and closes the connection. No `source_position` is
reported (the AHP source is volatile). `Chat.lastActivityAt` is seeded from
the host's timestamps (no actions are observed in a one-shot snapshot).

## Configuration

| Field | Default | Description |
|-------|---------|-------------|
| `url` | — (required) | WebSocket URL of the host. Credentials (a query, `bearerToken` or `resourceTokens`) are refused over `ws://` to a non-loopback host; use `wss://` or `socketPath` |
| `socketPath` | none | Local socket (Unix domain socket or Windows named pipe) to connect over instead of TCP; `url` still supplies the path and query |
| `bearerToken` | none | `Authorization: Bearer` token for the upgrade request |
| `clientId` | `drasi-<source id>-bootstrap` | `initialize` client ID |
| `resourceTokens` | `[]` | `{ "resource", "token" }` pairs pushed with `authenticate` |
| `providers` | `[]` (all) | Only include sessions of these agent providers |
| `includeArchived` | `true` | Include archived sessions |
| `subscribeSessions` | `true` | Read session channels for chats and input requests |
| `subscribeChats` | `true` | Read every chat channel for turns, tool calls, token usage, sub-agents, and pending messages (only with `subscribeSessions`) |
| `maxTurnsPerChat` | `50` | Emit only the newest N completed turns of each chat (plus the active turn) |
| `includeAutomations` | `true` | Include the automation catalogue |
| `pageSize` | `100` | `listSessions` page size |
| `connectTimeoutMs` | `10000` | Connect timeout |
| `requestTimeoutMs` | `30000` | Request timeout |

When loaded as a plugin, any of `url`, `socketPath`, `bearerToken`,
`resourceTokens`, `providers`, `includeArchived`, `subscribeSessions`,
`subscribeChats`, `maxTurnsPerChat`, `includeAutomations`, `pageSize`,
`connectTimeoutMs`, and `requestTimeoutMs` omitted from the
bootstrap config are inherited from the owning source's config when it has
those keys.

```rust,ignore
let provider = AhpBootstrapProvider::builder()
    .with_url("ws://localhost:4321")
    .with_providers(vec!["copilot".to_string()])
    .build()?;
```

## Testing

`tests/bootstrap_tests.rs` runs the provider against the in-process mock AHP
host (pagination, label and archive filters, bearer token):

```bash
cargo test -p drasi-bootstrap-ahp
```
