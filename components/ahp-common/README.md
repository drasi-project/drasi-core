# drasi-ahp-common

Shared building blocks for the Drasi
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol)
source (`drasi-source-ahp`) and the standalone bootstrap provider
(`drasi-bootstrap-ahp`).

- `model` — graph labels, relation types, element-ID generation, and the
  projected element type. Both plugins MUST build elements only through this
  module so their IDs agree.
- `mirror` — `AhpMirror` (local copy of root, session, chat, and automation
  state, updated with the official `ahp` reducers and root catalogue
  notifications) and `GraphProjection` (per-scope projection — root, one
  session, one chat, automations — that diffs state into ordered
  inserts/updates/deletes). Streamed text is never projected, and
  `Chat.lastActivityAt` is throttled (`ProjectionOptions`, injectable
  `Clock`) so token deltas cause no graph churn.
- `client` — a JSON-RPC 2.0 client over WebSocket that never drops a
  notification: events go through a bounded queue, and on overflow the
  connection is closed so the caller resynchronises. Built on the
  generated `ahp-types` wire types and the workspace `tokio-tungstenite`.
- `sync` — `AhpClientConfig` and `AhpSession`, which performs `initialize`,
  `authenticate`, paginated `listSessions`, and session and chat channel
  subscriptions (following chats as they are added and removed), then keeps
  the mirror current.
- `mock` (feature `mock-host`) — `MockAhpHost`, the in-process AHP host
  served over WebSocket for the tests and demos of the AHP source, bootstrap
  provider, and reaction. It keeps one typed state store mutated only by the
  official reducers: `MockAhpHost::dispatch` and client `dispatchAction`
  both run them, broadcast `action` envelopes (echoes carry the client
  origin; refused actions are rejected to the sender), and emit
  `root/sessionSummaryChanged` notifications. It also serves the command
  surface (`createSession`, `createChat`, `disposeSession`, `runAutomation`)
  with a simulated agent configured through `MockAhpHost::builder()` (turn
  delay, required token, VS Code-like first-turn readiness, responder).
  Chat channels serve full `ChatState` snapshots; `add_chat` / `remove_chat`
  add or remove chats (e.g. tool-origin sub-agents) with `session/chatAdded`
  / `session/chatRemoved`, and `dispatch` on a chat URI drives turns, tool
  calls, usage, and pending messages through the chat reducer.
  `wait_until`, `request_count`, `subscribe_count`, `unsubscribe_count`, and
  `is_subscribed` let tests wait for host-side conditions without fixed
  sleeps; `fail_session_subscribes` / `fail_chat_subscribes` inject
  subscription failures. Not for production use.

The `ahp`/`ahp-types` crates (MIT) are used for wire types and reducers only;
`ahp-ws` is not used because it pins a different `tokio-tungstenite` major
version than this workspace.
