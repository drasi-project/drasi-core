# Drasi + VS Code Agent Host

A closed loop between a Postgres table, Drasi and the **VS Code agent host**,
which speaks the [Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol):

```
Postgres tasks ──▶ ready-tasks (Cypher) ──▶ AHP reaction ──▶ Copilot sessions on the VS Code agent host
                                                                       │
console ◀── agent-sessions / waiting-on-me / big-changes / unread-results (Cypher) ◀── AHP source
```

- You write tasks into a `tasks` table. Every **ready** task gets its own
  Copilot agent session; when a task's instructions change, the agent gets a
  follow-up.
- Drasi also watches the same host: you see each agent start, finish, ask you
  something, or change a lot of files.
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

## Options

| Variable | Default | Meaning |
|---|---|---|
| `AHP_PROVIDER` | `copilotcli` | Agent: `copilotcli`, `claude`, or `codex` |
| `AHP_APPROVALS` | `autoApprove` | `default` makes agents ask before editing files |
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
    .with_tables(vec!["tasks".into()])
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

// Only sessions this reaction created during this run.
let mine = format!("s.id STARTS WITH 'drasi-' AND datetime(s.createdAt) >= datetime('{started}')");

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

Sessions the reaction creates have ids starting with `drasi-`; the `createdAt`
filter skips the ones left over from earlier runs. Drop `mine` to watch every
agent on the host.

## Notes

- The VS Code agent host creates a session when its first message arrives; the
  AHP reaction starts the first turn right away rather than waiting for
  `session/ready`.
- The host may rename sessions after the first turn.
- The source subscribes to every Copilot session on the host, so its first
  sync can take a while if you have many sessions.
- Sessions stay in VS Code after the demo stops; archive or delete them from
  the Agents window.

See the [AHP source](../../../components/sources/ahp/README.md) and
[AHP reaction](../../../components/reactions/ahp/README.md) READMEs for every option.