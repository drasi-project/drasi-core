# AHP Source Plugin

`drasi-source-ahp` connects Drasi to an
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol)
host and turns its full state — agents, sessions, chats and sub-agents,
turns, tool calls, token usage, queued/steering messages, background work,
pending input requests, terminals, customizations (including MCP servers),
attached clients, and automations — into a live graph. Continuous queries can
then react to agent activity — for example "a session is waiting for my
input", "an agent has been silent for two minutes mid-turn", "a sub-agent ran
more than 50 tools", or "an MCP server failed".

It bootstraps queries from its own synchronised state, so no separate
bootstrap provider is needed. The standalone
[`drasi-bootstrap-ahp`](../../bootstrappers/ahp) provider shares the same
graph mapping through `drasi-ahp-common`.

## How it works

- Opens a WebSocket to the host and speaks AHP JSON-RPC 2.0 (`initialize`,
  `listSessions`, `subscribe`, `unsubscribe`, `authenticate`, `ping`).
- Subscribes to `ahp-root://` (agents, terminals, and the session
  catalogue), to each selected `ahp-session:/<id>` channel (chats, input
  requests, customizations, active clients), to every chat channel of those
  sessions (`ahp-chat:…`: turns, tool calls, usage, pending messages,
  background work — including sub-agent chats), and to `ahp-automations://`
  when the host advertises automations. Chat subscriptions follow
  `session/chatAdded` / `session/chatRemoved`, and are dropped with their
  session or when the session leaves the filter.
- Applies every `action` envelope to a local state mirror with the official
  `ahp` crate reducers, applies `root/sessionAdded|sessionRemoved|sessionSummaryChanged`
  notifications to the session catalogue, and re-projects only the affected
  part of the graph. The difference between the previous and new projection
  is emitted as `Insert`/`Update`/`Delete` changes, so no AHP action type is
  mapped by hand.
- Streamed content (markdown, reasoning, tool input/output, drafts) is
  mirrored but never projected, so token-by-token `chat/delta` actions cause
  no graph change. Only scalar state (status, counts, ids, timestamps) is
  exposed.

## Graph model

```text
(:Session)-[:USES_AGENT]->(:Agent)
(:Session)-[:HAS_CHAT]->(:Chat)
(:Session)-[:NEEDS_INPUT]->(:InputRequest)-[:IN_CHAT]->(:Chat)
(:Session)-[:HAS_CUSTOMIZATION]->(:Customization)
(:Session)-[:HAS_CLIENT]->(:ActiveClient)
(:Session)-[:HAS_TERMINAL]->(:Terminal)
(:Chat)-[:HAS_TURN]->(:Turn)-[:CALLED_TOOL]->(:ToolCall)
(:Chat)-[:HAS_PENDING]->(:PendingMessage)
(:Chat)-[:HAS_BACKGROUND_WORK]->(:BackgroundWork)
(:Chat)-[:SUBAGENT_OF]->(:Chat)        // sub-agent -> parent chat
(:Chat)-[:SPAWNED_BY]->(:ToolCall)     // sub-agent -> parent's tool call
(:Chat)-[:FORKED_FROM]->(:Chat)
(:Chat)-[:SIDE_CHAT_OF]->(:Chat)
(:Automation)-[:HAS_RUN]->(:AutomationRun)-[:CREATED_SESSION]->(:Session)
```

| Label | Element ID | Properties |
|-------|------------|------------|
| `Agent` | `ahp-agent:<provider>` | `provider`, `displayName`, `description`, `modelCount`, `requiresAuth` |
| `Session` | session URI (`ahp-session:/<id>`) | `uri`, `id`, `provider`, `title`, `status`, `state`, `isIdle`, `isInProgress`, `needsInput`, `hasError`, `isRead`, `isArchived`, `activity`, `lifecycle`, `creationError`, `createdAt`, `modifiedAt`, `additions`, `deletions`, `filesChanged`, `projectName`, `projectUri`, `chatCount`, `subAgentCount`, `activeClientCount`¹, `pendingInputCount`¹, `toolCallCount`², `inputTokens`²³, `outputTokens`²³, `cacheReadTokens`²³ |
| `Chat` | chat URI (`ahp-chat:/<id>`, `ahp-chat://default/…`, `ahp-chat://subagent/…`) | `uri`, `id`, `sessionUri`, `title`, `status`, `state` and status flags, `activity`¹, `modifiedAt`¹, `provider`, `isDefault`, `additions`, `deletions`, `filesChanged`, `originKind` (`user`, `fork`, `sideChat`, `tool`), `isSubAgent` (`originKind = 'tool'`), `parentChatUri`, `spawnedByToolCallId`, `originTurnId`, `interactivity` (`full`, `read-only`, `hidden`), `turnCount`², `toolCallCount`², `inputTokens`²³, `outputTokens`²³, `cacheReadTokens`²³, `model`² (latest), `activeTurnId`², `queuedMessageCount`², `hasSteeringMessage`², `backgroundWorkCount`², `runningToolCallCount`² (active-turn tool calls in `running`; `0` when idle), `lastActivityAt`² |
| `Turn` | `<chat URI>#turn:<turn id>` | `id`, `chatUri`, `sessionUri`, `state` (`active`, `complete`, `cancelled`, `error`), `startedAt`, `duration` (ms, `null` while active), `model`, `inputTokens`³, `outputTokens`³, `cacheReadTokens`³, `toolCallCount`, `errorType`, `errorMessage`, `messageOriginKind` (`user`, `agent`, `tool`, `automation`, …), `workId`⁴, `resultKey`⁴, `drasiOperation`⁴, `drasiQueryId`⁴ |
| `ToolCall` | `<chat URI>#tool:<toolCallId>` | `id` (toolCallId), `turnId`, `chatUri`, `sessionUri`, `toolName` (e.g. `view`, `powershell`, `apply_patch`), `displayName`, `toolKind` (`_meta.toolKind`, e.g. `read`), `status` (`streaming`, `pending-confirmation`, `running`, `auth-required`, `pending-result-confirmation`, `completed`, `cancelled`), `success`, `confirmed` (`not-needed`, `user-action`, `setting`), `intention`, `contributorKind` (`client`, `mcp`), `contributorClientId`, `mcpCustomizationId`, `mcpServer` (customization name), `riskKind`, `cancellationReason`, `runningSince`⁵, `inputHash`⁶, `repeatCount`⁶, `repeatIndex`⁶ |
| `PendingMessage` | `<chat URI>#pending:<id>` | `id`, `kind` (`steering`, `queued`), `chatUri`, `sessionUri`, `position` (queue index, `null` for steering), `messageOriginKind`, `workId`⁴, `resultKey`⁴, `drasiOperation`⁴, `drasiQueryId`⁴ |
| `BackgroundWork` | `<chat URI>#work:<id>` | `id`, `kind` (`shell`, `subagent`), `chatUri`, `sessionUri`, `label`, `startedAt`, `command`, `terminalUri`, `subAgentChatUri` |
| `Terminal` | terminal URI | `uri`, `id`, `title`, `lifecycle` (`running`, `exited`), `exitCode`, `claimKind` (`client`, `session`), `claimClientId`, `sessionUri`, `chatUri`, `turnId`, `toolCallId` |
| `Customization` | `<session URI>#customization:<id>` (nested: `<parent id>/<id>`) | `id`, `sessionUri`, `type` (`plugin`, `directory`, `mcpServer`, `agent`, `skill`, …), `name`, `uri`, `clientId`, `version`, `loadStatus`, `loadMessage`, `mcpStatus` (`starting`, `ready`, `authRequired`, `error`, `stopped`), `mcpError`, `parentId`, `childCount` |
| `ActiveClient` | `<session URI>#client:<clientId>` | `clientId`, `displayName`, `sessionUri`, `toolCount`, `customizationCount` |
| `InputRequest` | `<session URI>#input:<request id>` | `id`, `kind` (`chatInput`, `toolConfirmation`, `toolClientExecution`, `toolAuthentication`), `sessionUri`, `chatUri`, `turnId`, `message`, `questionCount`, `toolName`, `toolDisplayName` |
| `Automation` | automation URI | `uri`, `id`, `title`, `enabled`, `triggerCount`, `nextRunAt`, `runCount`, `createdAt`, `modifiedAt` |
| `AutomationRun` | run URI (`ahp-automation-run:/<id>`) | `uri`, `id`, `automationUri`, `status` (`pending`, `running`, `completed`, `failed`, `cancelled`), `originKind`, `error`, `primarySessionUri`, `sessionCount` |

Relation IDs are `<from>|<TYPE>|<to>`. Relations have no properties.

¹ Only populated while the session channel is subscribed
(`subscribeSessions: true`); otherwise `null`. Customizations, active
clients, and input requests also require it.

² Only populated while the chat channel is subscribed (`subscribeChats:
true`); otherwise `null`. Session totals sum every subscribed chat of the
session, sub-agent chats included. Chat and session aggregates cover every
turn the host retains, while `Turn`/`ToolCall` nodes are capped by
`maxTurnsPerChat`.

³ `null` until some turn reports `usage` (VS Code's `copilotcli` provider
currently reports none).

⁴ From Drasi's own `Message._meta.drasi` envelope, written by the
[AHP reaction](../../reactions/ahp) (`workId`, `resultKey`, `operation`,
`queryId`), so queries can correlate agent turns with the Drasi result that
triggered them; `null` for other messages.

⁵ ISO-8601 UTC time the source first observed the tool call in `running`
(receive time of the action or snapshot that showed it running); `null`
unless `status = 'running'`. It is kept across later actions and reconnect
re-snapshots; if the source restarts, it is re-seeded to the first
observation after the restart.

⁶ `inputHash` is a stable lowercase-hex 128-bit hash of the tool input
(inline text, or a content reference's canonical JSON), `null` when no input
is known (e.g. `streaming`); the input itself is never projected.
`repeatCount` is the number of tool calls in the same turn with the same
`toolName` and `inputHash`, this one included (`1` = no repeat; `null` when
`inputHash` is `null`), and `repeatIndex` is this call's 1-based position
among them, so `repeatIndex = 3` matches exactly the third identical call.

`lastActivityAt` (ISO-8601 UTC) is when the source last received any action
on the chat channel, seeded from the chat's `modifiedAt` / active-turn start.
It only advances once `activityResolutionMs` has passed since its previous
value, so a streaming agent updates it at most once per resolution window
instead of once per token. Because hosts do not necessarily bump
`modifiedAt` while streaming, it is the property to use for stall detection.
After a reconnect it is re-seeded from host timestamps.

`status` is the raw AHP `SessionStatus` bitset (Idle=1, Error=2,
InProgress=8, InputNeeded=24, IsRead=32, IsArchived=64). `state` is a
convenience string: `error`, `input-needed`, `in-progress`, `idle`, or
`unknown`. Timestamps are ISO-8601 strings as sent by the host; use
`datetime(s.modifiedAt)` in queries.

Example queries:

```cypher
// Tool usage per tool across all agents (sub-agents included)
MATCH (tc:ToolCall) RETURN tc.toolName AS tool, count(tc) AS calls

// Tool calls waiting for approval
MATCH (s:Session)-[:HAS_CHAT]->(c:Chat)-[:HAS_TURN]->(:Turn)-[:CALLED_TOOL]->(tc:ToolCall)
WHERE tc.status = 'pending-confirmation'
RETURN s.title AS session, tc.displayName AS tool, tc.riskKind AS risk

// Running sub-agents and the tool call that spawned them
MATCH (sub:Chat)-[:SPAWNED_BY]->(tc:ToolCall), (sub)-[:SUBAGENT_OF]->(parent:Chat)
WHERE sub.activeTurnId IS NOT NULL
RETURN parent.title AS parent, sub.title AS subAgent, tc.toolName AS tool

// Agents silent for 2 minutes in the middle of a turn
MATCH (c:Chat) WHERE c.activeTurnId IS NOT NULL
  AND drasi.trueLater(
    datetime.realtime() >= datetime(c.lastActivityAt) + duration({minutes: 2}),
    datetime(c.lastActivityAt) + duration({minutes: 2}))
RETURN c.uri AS chat, c.lastActivityAt AS lastActivityAt

// Tool calls running for more than 5 minutes
MATCH (tc:ToolCall) WHERE tc.status = 'running'
  AND drasi.trueLater(
    datetime.realtime() >= datetime(tc.runningSince) + duration({minutes: 5}),
    datetime(tc.runningSince) + duration({minutes: 5}))
RETURN tc.chatUri AS chat, tc.toolName AS tool, tc.runningSince AS since

// Agents spinning: the third identical tool call in one turn (one row each)
MATCH (t:Turn)-[:CALLED_TOOL]->(tc:ToolCall) WHERE tc.repeatIndex = 3
RETURN t.chatUri AS chat, t.id AS turn, tc.toolName AS tool,
  tc.inputHash AS input, tc.repeatCount AS repeats

// Expensive sessions
MATCH (s:Session) WHERE s.inputTokens > 1000000
RETURN s.title AS session, s.inputTokens AS input, s.toolCallCount AS tools
```

Note that `drasi.trueLater` keeps a previously emitted row until its new
deadline is evaluated: when the agent becomes active again the row is
re-emitted with the new `lastActivityAt` once it stalls again, and removed
when the turn ends (`activeTurnId` becomes `null`).

## Configuration

| Field | Default | Description |
|-------|---------|-------------|
| `url` | — (required) | WebSocket URL of the host (`ws://` or `wss://`). A query string such as the `?tkn=` connection token printed by `code agent host` is kept and redacted from logs and status; an endpoint without a path is requested at `/`. Credentials (a query, `bearerToken` or `resourceTokens`) are refused over `ws://` to a non-loopback host; use `wss://` or `socketPath` |
| `socketPath` | none | Run the WebSocket over this local socket instead of TCP: a Unix domain socket or a Windows named pipe (`\\.\pipe\…`). VS Code's own agent host listens on one; `code agent endpoints` lists it as the `editor` entry with its `connectionToken`. `url` still supplies the path and query, e.g. `ws://localhost/?tkn=<token>` |
| `bearerToken` | none | Sent as `Authorization: Bearer <token>` on the upgrade request. A 401/403 is fatal. |
| `clientId` | `drasi-<source id>` | `initialize` client ID |
| `resourceTokens` | `[]` | `{ "resource", "token" }` pairs pushed with the AHP `authenticate` command for agents that declare `protectedResources` |
| `providers` | `[]` (all) | Only include sessions of these agent providers |
| `includeArchived` | `true` | Include archived sessions; when `false`, archiving a session deletes it from the graph |
| `subscribeSessions` | `true` | Subscribe to each selected session channel for full chat and input-request detail. When `false`, only catalogue summaries are used (no `InputRequest`, `Customization`, `ActiveClient`, or chat-channel nodes) |
| `subscribeChats` | `true` | Also subscribe to every chat channel of each subscribed session (including sub-agent chats) for `Turn`, `ToolCall`, `PendingMessage`, and `BackgroundWork` nodes and the chat/session totals. Only effective with `subscribeSessions` |
| `maxTurnsPerChat` | `50` | Project only the newest N completed turns of each chat (plus the active turn) as `Turn`/`ToolCall` nodes. Aggregates still cover every retained turn |
| `activityResolutionMs` | `10000` | Minimum interval between `Chat.lastActivityAt` advances |
| `includeAutomations` | `true` | Mirror `ahp-automations://` when the host supports it |
| `pageSize` | `100` | `listSessions` page size |
| `connectTimeoutMs` | `10000` | WebSocket connect timeout |
| `requestTimeoutMs` | `30000` | JSON-RPC request timeout |
| `keepaliveIntervalMs` | `30000` | Interval between `ping`s; `0` disables. A failed ping triggers a reconnect |
| `reconnectInitialDelayMs` | `1000` | Initial reconnect backoff |
| `reconnectMaxDelayMs` | `30000` | Maximum reconnect backoff |
| `startupSyncTimeoutMs` | `15000` | How long `start()` waits for the initial snapshot (see below) |
| `eventBufferCapacity` | `10000` | Maximum AHP events buffered before they are applied; on overflow the source reconnects and resynchronises |

`url`, `bearerToken`, and `resourceTokens[].token` accept `ConfigValue`
references (environment variables, secrets).

Plugin configuration (the object passed to the `ahp` source descriptor):

```json
{
  "url": "ws://localhost:4321",
  "bearerToken": { "kind": "Secret", "name": "ahp-token" },
  "providers": ["copilot"],
  "includeArchived": false
}
```

Rust:

```rust,ignore
let source = AhpSource::builder("agents")
    .with_url("ws://localhost:4321")
    .with_include_archived(false)
    .build()?;
```

## Bootstrap

Bootstrap is built in: the source serves each query's bootstrap from the
graph it has already emitted (its synchronised projection). The snapshot and
the registration of the query's stream happen under the same lock the
streaming task holds while it applies and dispatches changes, so every change
reaches a query exactly once — in its bootstrap or on its stream — whenever
it subscribes. No AHP position needs to be shared between connections.

- A query that subscribes before the first sync gets an empty bootstrap and
  then the existing graph as stream inserts.
- A query that subscribes later gets the existing graph in its bootstrap.
- A query with bootstrap disabled sees only changes made after it subscribes
  (standard Drasi semantics).

A bootstrap provider configured on the source is **ignored** (with a
warning): an external provider such as `drasi-bootstrap-ahp` reads a
separate snapshot over its own connection that cannot be aligned with the
stream, which would duplicate or drop elements.

`start()` waits up to `startupSyncTimeoutMs` for the initial sync so queries
started right after it get the existing graph in their bootstrap and fatal
connection errors are returned from `start()`. The wait does not affect
correctness: if the host is not reachable in time (or the timeout is `0`),
the source keeps retrying in the background and queries receive the initial
graph as inserts once it synchronises.

A session or chat the host refuses to open (it answers `subscribe` with an
error, for example VS Code's "Provider copilotcli is not ready to open …")
is projected from its summary and retried with backoff (5 s, doubling up
to 5 minutes), while the rest of the host keeps syncing. A channel that no
longer exists is skipped. Transport failures during a subscription (the
connection closing or a request timing out) force a reconnect and
resynchronisation.

## Replay, durability, and delivery

This is a **volatile** source (`supports_replay() == false`): it emits no
`source_position` and cannot resume persistent queries from a checkpoint;
they re-bootstrap after a restart.

On connection loss (socket error, close, or failed keepalive `ping`) the
source reconnects with exponential backoff, reloads full snapshots (AHP does
not replay `root/session*` notifications), and emits the diff between the
last emitted graph and the new snapshot. Changes made while disconnected are
therefore delivered as their net effect; intermediate states may be skipped.
Because element IDs are stable, emitted changes are idempotent upserts and
deletes.

Unlike the upstream `ahp::Client` (which drops messages for lagging
subscribers), the plugin's JSON-RPC client never drops a notification. Events
are buffered in a bounded queue (`eventBufferCapacity`); if the source falls
that far behind (for example because queries apply backpressure), the
connection is closed after the queued events are applied, and the source
reconnects and resynchronises from fresh snapshots. Memory use is therefore
bounded and the mirror never silently diverges.

## Status and shutdown

- `start()` returns an error and the status becomes `Error` for fatal
  failures: rejected credentials (HTTP 401/403, `authenticate` errors) or an
  `initialize` error such as an unsupported protocol version.
- Network failures are retried indefinitely while the status stays `Running`.
- `stop()` signals the streaming task, closes the WebSocket, and clears
  channel dispatchers. It also works while `start()` is still waiting for the
  initial snapshot (or after such a `start()` was cancelled); the interrupted
  `start()` then returns without reporting `Running`.

## Testing

Unit tests cover config, mapping, and diffing. `tests/integration_tests.rs`
runs the source and real continuous queries (including aggregates, to catch
duplicated or missing bootstrap data) against the
in-process mock AHP host from `drasi-ahp-common` (feature `mock-host`), which
serves the real AHP wire format over WebSocket and uses the official
reducers. No external services are needed:

```bash
cargo test -p drasi-source-ahp
```

See [`examples/lib/ahp-getting-started`](../../../examples/lib/ahp-getting-started)
for a runnable demo, and [`examples/lib/ahp-vscode-agents`](../../../examples/lib/ahp-vscode-agents)
for one against VS Code's agent host.
