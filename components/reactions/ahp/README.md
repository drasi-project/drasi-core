# Drasi AHP Reaction

`drasi-reaction-ahp` turns Drasi continuous-query changes into agent work on an
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol) host.
It connects to the host over JSON-RPC 2.0 on WebSocket using the
[`ahp`](https://crates.io/crates/ahp) Rust SDK and correlates each query result row
(by `resultKeyFields`) with one AHP session or automation run.

## Modes

### `session` (default)

| Query change | AHP operation |
|---|---|
| `ADD` | `createSession` on a deterministic `ahp-session:/drasi-…` URI, wait for `session/ready`, then start a turn on the session's default chat with `chat/turnStarted` and the rendered `added` message, then optionally set the title (`session/titleChanged`, best effort). Hosts that create a session only when its first message arrives (the VS Code agent host) report a default chat while still `creating`; the turn is then started without waiting for `session/ready`. If `createSession` fails but the session already exists (a retry or replay), it is reused. |
| `UPDATE` | `chat/pendingMessageSet` on the correlated chat with the rendered `updated` message (`followUpKind`: `queued` starts a new turn when the current one finishes; `steering` is injected into the active turn). If the chat no longer exists, a new session is started. An `UPDATE` with no correlated session starts one. |
| `DELETE` | Unless `onDelete` is `none`, the reaction first withdraws every pending message it created for this row (`chat/pendingMessageRemoved`, queued and steering), then cancels the active turn only if the reaction started it (`chat/turnCancelled`), re-reading the chat until no reaction work remains. Pending input and turns from other clients are left alone. If a `deleted` template is configured (and `onDelete` is not `dispose`), it is then sent as a **queued** closing message, which starts a wrap-up turn. Finally `archive` dispatches `session/isArchivedChanged` and `dispose` calls `disposeSession`. The correlation is forgotten. |

#### Steering existing agents (`targetChatField`)

Set `targetChatField` to message a chat that already exists — typically an agent session
Drasi is watching through the AHP source — instead of creating one. Each result row names its
target in that field (dotted paths allowed): an `ahp-chat:…` URI, or an `ahp-session:…` URI to
use that session's default chat. No session is created and `titleTemplate` is ignored. This
lets queries that detect a stalled sub-agent, a tool-policy violation, or a task over budget
tell the offending agent what to do.

| Query change | AHP operation |
|---|---|
| `ADD` | Deliver the rendered `added` message: if the chat has no active turn, start one (`chat/turnStarted`, user origin); otherwise set a pending message of kind `followUpKind`, which defaults to **`steering`** here so the running turn sees it. |
| `UPDATE` | Same delivery with the `updated` template; nothing is sent when no `updated` template is configured. |
| `DELETE` | Deliver the `deleted` template, if configured. `onDelete` defaults to **`none`** here: the reaction never touches a chat it does not own unless asked. `cancel` withdraws only the reaction's own pending messages and cancels a turn only if the reaction started it; `archive`/`dispose` also need the row to name a session URI (a chat-only target is logged and left as is). |

Rows whose field is missing, not an `ahp-chat:`/`ahp-session:` URI, or names a chat or session
that does not exist are logged and skipped; they never fail the batch. `targetChatField` is
rejected in automation mode. `resultKeyFields` still identify rows for work ids and replay
detection, and every message carries `_meta.drasi.workId`, so a retried or replayed diff is
not re-sent (see [Identity, idempotency and durability](#identity-idempotency-and-durability)).

```yaml
kind: ahp
endpoint: ws://127.0.0.1:8081
resultKeyFields: [sessionUri]
targetChatField: sessionUri          # e.g. ahp-session:/copilot-123
routes:
  stalled-agents:
    added:   { template: "You have made no progress for {{after.idleMinutes}} minutes. Are you stuck? Report your status." }
  forbidden-tools:
    added:   { template: "Tool `{{after.tool}}` is not allowed in this repository. Undo what it did and continue without it." }
  over-budget:
    added:   { template: "You have used {{after.tokens}} tokens, over the {{after.budget}} budget. Wrap up now." }
    updated: { template: "Now at {{after.tokens}} tokens. Stop and summarise." }
```

### `automation`

| Query change | AHP operation |
|---|---|
| `ADD` | `runAutomation` for `automation` with a deterministic `requestId` (hosts deduplicate retries). The change envelope is passed in `_meta.drasi`. |
| `UPDATE` | Starts a run when none is correlated; otherwise dropped (runs take no follow-up input). |
| `DELETE` | Unless `onDelete` is `none`, dispatches `automationRun/cancelRequested` on the run. |

Every dispatched action waits for the host's echo; a `rejectionReason` (other than
for best-effort cancellations) fails the diff. `AuthRequired` (`-32007`) responses
re-push the configured token with `authenticate` and retry once.

## Configuration

```yaml
kind: ahp
endpoint: wss://agent-host.example.com/ahp   # ws:// or wss://, required
socketPath: \\.\pipe\vscode-agent-host-…     # optional: connect over a local socket / named pipe
token: ${AHP_TOKEN}                          # optional bearer token
authResource: https://agent-host.example.com # push token via `authenticate`
resourceTokens:                              # more `authenticate` tokens, one per resource
  - { resource: https://api.github.com, token: ${GITHUB_TOKEN} }
clientId: drasi-incident-agents              # default: drasi-reaction-<id>
timeoutMs: 10000                             # request + action-ack timeout
sessionReadyTimeoutMs: 60000
mode: session                                # session | automation
resultKeyFields: [id]                        # required
provider: copilot                            # session mode: agent provider
workingDirectories: [file:///repo]
sessionConfig: { model: gpt-5 }
titleTemplate: "{{after.id}}: {{after.title}}"
defaultTemplate:
  added:   { template: "Investigate {{after.id}}: {{after.title}}" }
  updated: { template: "Severity is now {{after.severity}}" }
  deleted: { template: "{{before.id}} is resolved; wrap up." }
routes:                                      # per query id (or last dotted segment)
  critical-incidents:
    added: { template: "SEV{{after.severity}}: {{json after}}" }
followUpKind: queued                         # queued | steering (default steering with targetChatField)
onDelete: cancel                             # none | cancel | archive | dispose (default none with targetChatField)
targetChatField: agent.chat                  # optional: message the existing chat/session named by this field
automation: ahp-automation:/triage           # required in automation mode
durable: false
priorityQueueCapacity: 10000
recoveryPolicy: strict                       # strict | auto_skip_gap
```

- `endpoint` is trusted operator configuration; loopback/private addresses are allowed.
  Credentials (a query string, `token` or `resourceTokens`) are refused over `ws://` to a
  non-loopback host; use `wss://` or `socketPath`.
  A query string is kept (for example the `?tkn=` connection token printed by
  `code agent host`) and redacted from logs. An endpoint without a path is requested at `/`.
- `socketPath` runs the WebSocket over a local Unix domain socket or Windows named pipe
  instead of TCP; `endpoint` still supplies the path and query (e.g. `ws://localhost/?tkn=…`).
  VS Code's own agent host listens on one: `code agent endpoints` lists it as the `editor`
  entry with its `connectionToken`. Sessions created there appear in VS Code's Agents window
  under **This Computer**.
- `token` is sent as `Authorization: Bearer` on the WebSocket handshake. With `authResource`
  it is also pushed with `authenticate` after `initialize`.
- `resourceTokens` are pushed with `authenticate` after `initialize` and are never sent as a
  header. Use them for agents that advertise `protectedResources` (the VS Code agent host's
  agents need a GitHub token for `https://api.github.com` and `https://api.github.com/repos`).
- Setting `automation` in the plugin DTO implies `mode: automation` unless `mode` is set.

### Templates

Templates use Handlebars with the standard context: `query_id`, `query_name`,
`operation`, `timestamp`, `sequence`, `result_key`, `metadata`, `before`, `after`,
`data`, plus the `{{json value}}` helper. Lookup order is route by query id → route by
the query id's last dotted segment → `defaultTemplate`.

- No template (or empty output) → a built-in Markdown message describing the change.
- Message template render failure → logged, then the built-in message is used.
- `titleTemplate` render failure → logged, and the host's default title is kept.
- A `deleted` template that is missing or fails to render sends no closing message.

Every message also carries the canonical change envelope in `Message._meta.drasi`:
`queryId`, `sequenceId`, `timestamp`, `operation`, `resultKey`, `workId`, `before`/`after`, and
`metadata` (omitted when empty).

## Identity, idempotency and durability

- Work ids are `drasi-<sha256(len-prefixed reactionId, queryId, resultKey)[..24 hex]>-<sequence>-<diffIndex>`.
  They name the session (`ahp-session:/<id>`), the first turn, follow-up pending-message ids,
  and the automation `requestId`.
- AHP work is dispatched before its correlation is persisted, so a retry, an unacknowledged
  dispatch, or a restart can repeat an operation whose first attempt the host already accepted.
  The reaction resolves that ambiguity from host state, not from local bookkeeping alone:
  - `ADD`: `SessionAlreadyExists` (`-32003`) reuses the session, and a turn whose id (or
    `_meta.drasi.workId`) is already on the chat is not restarted.
  - Follow-up and closing messages: before dispatching, the chat snapshot is checked. If the
    work id is still pending, or a retained turn (active or in `turns`) carries it in
    `message._meta.drasi.workId` because the host already consumed the queued message, nothing
      is re-sent. Messages to `targetChatField` chats are checked the same way, and a turn the
      reaction started there uses the work id as its turn id.
  - Automation runs: `runAutomation`'s `requestId` is idempotent by protocol.
  - Within one processing attempt sequence, a work id whose dispatch was acknowledged is not
    re-dispatched when only the correlation write failed.
- **Limitations (at-least-once, not exactly-once):** consumed *steering* input leaves no trace in
  AHP chat state, so if a steering follow-up's acknowledgement is lost, or the process restarts
  after the host accepted it, the follow-up can be delivered again. Detection of consumed queued
  messages relies on the host retaining that turn (and its `_meta`) in the chat snapshot; a host
  that pages it out of `turns` cannot be checked.
- Correlations (`activation:<len-prefixed queryId, resultKey>` → session/chat or run) are
  persisted to the state store when one is configured, with a bounded read cache in front of it.
  Without a state store they live only in memory, are never evicted (one entry per live row),
  and misses are not cached; they are lost on restart. Query checkpoints use
  `ReactionBase::run_standard_loop`.
- `durable: true` makes `is_durable()` return `true` so the host requires a persistent state
  store and persistent queries. It defaults to `false`.
- `default_recovery_policy()` returns the per-instance `recoveryPolicy` (default `Strict`).
  Each diff is attempted up to 3 times with a short backoff. Retries rely on the host-state
  checks above, so the at-least-once limitations listed there apply. If it still fails, `Strict` stops the reaction with `ComponentStatus::Error`;
  `AutoSkipGap` logs and skips. Any failed operation drops the WebSocket connection; the next
  operation reconnects.

## Mock host

Tests and demos run against `MockAhpHost` from
[`drasi-ahp-common`](../../ahp-common/README.md) (feature `mock-host`), the single in-process
AHP host shared with the AHP source and bootstrap provider. This crate's `mock-host` feature
enables it and re-exports the module as `drasi_reaction_ahp::mock_host` (`MockAgentHost` is an
alias of `MockAhpHost`). Its simulated agent completes each turn after a delay and then consumes
queued follow-ups (steering is consumed when the active turn finishes); `add_user_message`
simulates input from another client. It is not a production host.

## Example

See [`examples/lib/ahp-incident-agents`](../../../examples/lib/ahp-incident-agents/README.md)
(mock host) and [`examples/lib/ahp-vscode-agents`](../../../examples/lib/ahp-vscode-agents/README.md)
(VS Code agent host).

## Tests

```bash
cargo test -p drasi-reaction-ahp
```

Tests run against the mock host and cover ADD/UPDATE/DELETE in both modes, archive/dispose,
replay idempotency (including retries and restarts after the host consumed a follow-up), DELETE
cleanup of reaction-owned queued/steering work, messaging existing chats with `targetChatField`
(idle vs. active turns, session URIs, replays, skipped rows, non-destructive DELETE),
correlation caching with and without a state store, authentication, and the plugin descriptor.
