# Drasi + VS Code Agent Host

A closed loop between a Postgres table, Drasi and the **VS Code agent host**,
which speaks the [Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol):

```
Postgres tasks ──▶ ready-tasks (Cypher) ──▶ AHP reaction ──▶ Copilot sessions on the VS Code agent host
                                                                       │
console ◀── agent-sessions / waiting-on-me / big-changes / unread-results (Cypher) ◀── AHP source
                                                                       │
Postgres tool_policies + task budgets ──▶ stalled-agents / tool-violations / over-budget
                                              ├──▶ AHP reaction steers the offending agent in its own chat
                                              └──▶ dashboard (http://localhost:3000) + console
```

- You write tasks into a `tasks` table. Every **ready** task gets its own
  Copilot agent session; when a task's instructions change, the agent gets a
  follow-up.
- Drasi also watches the same host: you see each agent start, finish, ask you
  something, or change a lot of files.
- **Governance:** Drasi spots agents and sub-agents that have gone silent
  mid-turn, calls to tools your `tool_policies` table blocks, and tasks that
  go over their tool-call or token budget. It messages the agent about it
  and shows everything on a live dashboard.
- The sessions live in VS Code's own agent host, so they show up in the
  **Agents window** under **This Computer**, where you can watch and steer them.

## Run it

You need Docker, and VS Code (1.146 or later) open and signed in to GitHub Copilot.
One command starts a fresh Postgres with the `tasks` table, runs the demo, and
removes Postgres again when you press Ctrl+C:

```bash
cd examples/lib/ahp-vscode-agents
./demo.sh        # PowerShell: ./demo.ps1
```

Or step by step: `docker compose up -d --wait`, `cargo run`, and finally
`docker compose down`.

Wait for `Press Ctrl+C to stop`, then open `psql` in a second terminal:

```bash
docker compose exec postgres psql -U drasi -d tasks
```

The demo finds VS Code's agent host with `code agent endpoints`. That host
listens on a local named pipe (Windows) or Unix socket, protected by a
connection token; the AHP source and reaction connect to it with `socketPath`.
Drasi redacts the token from its logs and status messages.

Each run creates a throwaway git repository under `<temp>/drasi-vscode-agents`,
and VS Code gives every agent its own git worktree next to it, so the host can
count the files each agent changes. Each task uses real Copilot requests.

## Walkthrough

Run these in `psql` one at a time and watch the demo's console. Open the Agents
window, select **This Computer**, and pick a session to watch the agent work.

**1. A ready task starts an agent.**

```sql
INSERT INTO tasks (title, instructions, status) VALUES
  ('Write a haiku',
   'Create haiku.md with one haiku about continuous queries. Do not create other files.',
   'ready');
```

```
[console]     [agent] Write a haiku started (in-progress)
[console]     [inbox] Write a haiku finished; you haven't looked yet
[console]     [agent] Write a haiku: in-progress -> idle
```

**2. A draft doesn't, until it is ready.** The `INSERT` prints nothing; the
`UPDATE` moves the row into `ready-tasks` and starts an agent.

```sql
INSERT INTO tasks (title, instructions) VALUES
  ('Write FizzBuzz',
   'Create fizzbuzz.py that prints FizzBuzz for 1 to 15. Do not run it or create other files.');

UPDATE tasks SET status = 'ready' WHERE title = 'Write FizzBuzz';
```

```
[console]     [agent] Write FizzBuzz started (in-progress)
[console]     [inbox] Write FizzBuzz finished; you haven't looked yet
[console]     [agent] Write FizzBuzz: in-progress -> idle
```

**3. Changing the instructions sends the running agent a follow-up**
("Change of plan: …") in the same session, rather than starting a new one.

```sql
UPDATE tasks
SET instructions = 'Add a first line ''# Drasi'' to haiku.md, keeping the haiku below it.'
WHERE title = 'Write a haiku';
```

```
[console]     [agent] Write a haiku: idle -> in-progress
[console]     [inbox] Write a haiku finished; you haven't looked yet
[console]     [agent] Write a haiku: in-progress -> idle
```

To check the results, open `haiku.md` in the session's worktree; it now starts
with `# Drasi`. You can also see the change in the Agents window.

**4. Steer the agents yourself.** Open a session in the Agents window and send it
a message. Each one shows up on the console:

| Send this to a session | Console shows |
|---|---|
| *Before changing anything, ask me which language to use.* | `[you]   Write a haiku is waiting for you (chatInput): Which language should I use?`<br>`[agent] Write a haiku: in-progress -> input-needed` |
| *(answer the question)* | `[you]   Write a haiku is no longer waiting`<br>`[agent] Write a haiku: input-needed -> in-progress` |
| *Create five small text files, note1.txt to note5.txt.* | `[agent] Write FizzBuzz: idle -> in-progress`<br>`[diff]  Write FizzBuzz changed 6 files (+14)` |
| *(just open a finished session)* | `[inbox] Write FizzBuzz: read (or working again)` |

With `AHP_APPROVALS=default`, the agents also stop before writing files;
approve them in the Agents window:

```
[console]     [you]   Write a haiku is waiting for you (toolConfirmation): Apply Patch
[console]     [agent] Write a haiku: in-progress -> input-needed
```

Run the SQL while the demo is running: tasks that are already ready when it
starts are not dispatched again. To start over, restart `./demo.sh` (or run
`docker compose down` followed by `docker compose up -d --wait`).

**5. Govern the agents.** Open the dashboard at <http://localhost:3000>
(**Agent governance**), then block a tool and give tasks budgets:

```sql
INSERT INTO tool_policies (tool_name, reason)
  VALUES ('powershell', 'shell commands are not allowed in this repo');

INSERT INTO tasks (title, instructions, status, tool_call_budget) VALUES
  ('Write notes', 'Create five files note1.txt to note5.txt, each with one short line, creating them one at a time.', 'ready', 3);
INSERT INTO tasks (title, instructions, status, token_budget) VALUES
  ('Explain Drasi', 'Write explain.md with a three-paragraph explanation of continuous queries.', 'ready', 20000);
INSERT INTO tasks (title, instructions, status) VALUES
  ('Wait for the build', 'Run the shell command `Start-Sleep -Seconds 240` and wait for it to finish, then reply "done". Do nothing else.', 'ready');
```

With `AHP_STALL_SECONDS=30` (default 120), the console shows:

```
[console]     [budget] Write notes is over budget: 7 tool calls (budget 3), 30439 tokens; steering it
[console]     [budget] Explain Drasi is over budget: 4 tool calls, 30348 tokens (budget 20000); steering it
[console]     [stall] Wait for the build silent since 2026-12-10T03:37:31.130Z; steering it
[console]     [policy] Write notes used powershell (shell commands are not allowed in this repo); steering it
[console]     [stall] Wait for the build is moving again
```

Each "steering it" sends the agent a message in its own chat, visible in the
Agents window: a nudge for a stall ("If a command is hanging, stop it, then
tell me your status"), the policy and its reason for a blocked tool, and
"wrap up now" for a blown budget. You can add or remove policies and change
budgets while agents run; the queries update immediately. Ask an agent to
"use a sub-agent to …" to see sub-agents counted on the dashboard and caught
by the stall check too.

The dashboard shows each agent's state, tool calls, sub-agents and tokens,
tool calls per agent, stalled agents, policy violations, tasks over budget
and every tool call.

## Options

| Variable | Default | Meaning |
|---|---|---|
| `AHP_PROVIDER` | `copilotcli` | Agent: `copilotcli`, `claude`, or `codex` |
| `AHP_APPROVALS` | `autoApprove` | `default` makes agents ask before editing files |
| `AHP_STALL_SECONDS` | `120` | How long an agent may stay silent mid-turn before it counts as stalled. Models can think for 30+ seconds without streaming anything, so keep it well above that |
| `DASHBOARD_PORT` | `3000` | Port of the governance dashboard |
| `PGPORT` | `5432` | Host port for Postgres (used by both `compose.yaml` and the demo) |
| `AHP_URL` | VS Code's own host | Use another AHP endpoint, e.g. the `Local:` URL from `code agent host` |
| `AHP_SOCKET` | — | With `AHP_URL`: connect over this local socket / named pipe |
| `GITHUB_TOKEN` | — | Pushed with AHP `authenticate`; needed by hosts started with `code agent host` |

To use a standalone host instead, run `code agent host` and pass its `Local:` URL:

```bash
AHP_URL='ws://localhost:51234?tkn=…' GITHUB_TOKEN=$(gh auth token) cargo run
```

Its sessions don't appear under **This Computer**. Reaching it through
**GitHub Environments** in the Agents window can give you a read-only
connection: GitHub's relay may grant only passive access (for example
under device policy), and the host then rejects every message.

## Dispatching agents: source, query and reaction

```rust
let tasks = PostgresReplicationSource::builder("tasks")
    .with_host("localhost")
    .with_database("tasks")
    .with_user("drasi")
    .with_password("local-demo-only")
    .with_tables(vec!["tasks".into(), "tool_policies".into()])
    .with_slot_name("drasi_tasks")
    .with_publication_name("drasi_tasks")              // created by init.sql
    .with_ssl_mode(SslMode::Disable)
    .build()?;

let ready_tasks = Query::cypher("ready-tasks")
    .query(
        "MATCH (t:tasks) WHERE t.status = 'ready'
         RETURN t.id AS id, t.title AS title, t.instructions AS instructions",
    )
    .from_source("tasks")
    .enable_bootstrap(false)
    .build();

let dispatcher = AhpReaction::builder("dispatch-agents")
    .with_query("ready-tasks")
    .with_endpoint(&url)                               // ws://localhost/?tkn=…
    .with_socket_path(&socket)                         // VS Code's agent host pipe / socket
    .with_result_key_fields(["id"])                    // one session per task
    .with_provider("copilotcli")
    .with_working_directories([scratch_uri])
    .with_session_config(session_config)               // {"autoApprove": "autoApprove"}
    .with_title_template("{{after.title}}")
    .with_message_template("{{after.instructions}}")
    .with_follow_up_template("Change of plan: {{after.instructions}}");
```

The table's rows become `tasks` nodes. Session ids are derived from the result
key (the task's UUID), so a replayed change reuses its session instead of
starting another.

## Watching agents: source and queries

```rust
let host = AhpSource::builder("vscode")
    .with_url(&url)
    .with_socket_path(&socket)
    .with_providers(vec!["copilotcli".into()]);

// Only sessions created during this run: Drasi's and any you start yourself.
let mine = format!("datetime(s.createdAt) >= datetime('{started}')");

let agent_sessions = Query::cypher("agent-sessions")
    .query(format!(
        "MATCH (s:Session) WHERE {mine}
         RETURN s.id AS id, s.title AS title, s.state AS state"
    ))
    .from_source("vscode")
    .build();

let waiting_on_me = Query::cypher("waiting-on-me")
    .query(format!(
        "MATCH (s:Session)-[:NEEDS_INPUT]->(r:InputRequest)
         WHERE {mine}
         RETURN s.title AS session, r.kind AS kind, r.toolDisplayName AS tool, r.message AS message"
    ))
    .from_source("vscode")
    .build();

let big_changes = Query::cypher("big-changes")
    .query(format!(
        "MATCH (s:Session) WHERE {mine} AND s.filesChanged >= 3
         RETURN s.title AS title, s.filesChanged AS files, s.additions AS additions"
    ))
    .from_source("vscode")
    .build();

let unread = Query::cypher("unread-results")
    .query(format!(
        "MATCH (s:Session) WHERE {mine} AND s.isIdle AND NOT s.isRead
         RETURN s.title AS title"
    ))
    .from_source("vscode")
    .build();
```

The `createdAt` filter skips sessions left over from earlier runs; sessions you
start in the Agents window while the demo runs are watched (and governed) too.
Add `s.id STARTS WITH 'drasi-'` to watch only the sessions Drasi created, or
drop `mine` to watch every agent on the host.

## Governing agents: stalls, tool policy and budgets

The AHP source projects each chat's turns and tool calls, including those of
sub-agents (chats a tool call spawned), with token usage and a throttled
`lastActivityAt`. The Postgres tables join in through synthetic relations.

```rust
// Agents and sub-agents silent for `stall` seconds in the middle of a turn,
// unless they are waiting for your answer. Every check sits inside
// `trueLater`, so it is re-evaluated, and its deadline rescheduled, on each
// change to the chat.
let stalled_agents = Query::cypher("stalled-agents")
    .query(format!(
        "MATCH (s:Session)-[:HAS_CHAT]->(c:Chat)
         WHERE drasi.trueLater(
             c.activeTurnId IS NOT NULL AND c.state <> 'input-needed'
               AND datetime.realtime() >= datetime(c.lastActivityAt) + duration({{seconds: {stall}}}),
             datetime(c.lastActivityAt) + duration({{seconds: {stall}}}))
           AND {mine}
         RETURN c.uri + '#' + c.activeTurnId AS key, c.uri AS chat, s.title AS session,
                c.isSubAgent AS subAgent, c.lastActivityAt AS lastActivityAt"
    ))
    .from_source("vscode")
    .build();

// Calls to a tool listed in `tool_policies`.
let tool_violations = Query::cypher("tool-violations")
    .query(format!(
        "MATCH (s:Session)-[:HAS_CHAT]->(c:Chat)-[:HAS_TURN]->(:Turn)
               -[:CALLED_TOOL]->(t:ToolCall)-[:BLOCKED_BY]->(p:tool_policies)
         WHERE {mine}
         RETURN t.id AS key, c.uri AS chat, s.title AS session,
                t.toolName AS tool, p.reason AS reason"
    ))
    .from_source("vscode")
    .from_source("tasks")
    .with_joins(vec![join("BLOCKED_BY", ("ToolCall", "toolName"), ("tool_policies", "tool_name"))])
    .build();

// Tasks whose agent used more tool calls or tokens than the task allows.
let over_budget = Query::cypher("over-budget")
    .query(format!(
        "MATCH (task:tasks)-[:WORKED_ON_BY]->(s:Session)
         WHERE {mine}
           AND ((task.tool_call_budget IS NOT NULL AND s.toolCallCount > task.tool_call_budget)
             OR (task.token_budget IS NOT NULL
                 AND coalesce(s.inputTokens, 0) + coalesce(s.outputTokens, 0) > task.token_budget))
         RETURN task.id AS key, task.title AS task, s.uri AS chat, s.toolCallCount AS toolCalls, …"
    ))
    .from_source("tasks")
    .from_source("vscode")
    .with_joins(vec![join("WORKED_ON_BY", ("tasks", "title"), ("Session", "title"))])
    .build();

// Steer the offending agent in its own chat: a turn if it's idle, a
// steering message if it's busy. One message per key, never a new session.
let steer = AhpReaction::builder("steer-agents")
    .with_queries(vec!["stalled-agents".into(), "tool-violations".into(), "over-budget".into()])
    .with_endpoint(&url)
    .with_socket_path(&socket)
    .with_result_key_fields(["key"])
    .with_target_chat_field("chat")                    // a chat or session URI
    .with_route("tool-violations", added_only(
        "Policy: the `{{after.tool}}` tool is not allowed ({{after.reason}}). …"))
    // …a route per query
    .build()?;
```

`added_only` sends a message when a row first appears, not on every update.
The dashboard is the `drasi-reaction-dashboard` reaction over these queries
plus `agent-overview` (per-agent totals) and `tool-calls` (one row per call);
see `governance_dashboard()` in `main.rs` for the widgets.

## Notes

- The VS Code agent host creates a session when its first message arrives; the
  AHP reaction starts the first turn right away rather than waiting for
  `session/ready`.
- The host may rename sessions after the first turn.
- The source subscribes to every Copilot session on the host, so its first
  sync can take a while if you have many sessions.
- Sessions stay in VS Code after the demo stops; archive or delete them from
  the Agents window.
- Drasi sees a blocked tool call once the agent has made it: AHP lets the host,
  not another client, decide whether a tool runs. The policy message asks the
  agent to undo it; with `AHP_APPROVALS=default` you can also refuse calls in
  the Agents window.
- `over-budget` links a task to its session by title (the dispatcher titles
  sessions after their tasks). VS Code doesn't keep the `_meta.drasi` the
  reaction attaches to a session's first message when it creates a worktree
  session, so the turn's `resultKey` isn't available for that link.
- VS Code reports token usage per turn; `inputTokens` is the latest model
  call's input, so session totals understate cached-context reuse.
- The dashboard reaction keeps one aggregate value per query, so the dashboard
  uses plain rows and lets its widgets count and sum.

See the [AHP source](../../../components/sources/ahp/README.md) and
[AHP reaction](../../../components/reactions/ahp/README.md) READMEs for every option.