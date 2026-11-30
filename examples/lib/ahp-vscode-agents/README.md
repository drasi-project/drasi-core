# Drasi + VS Code Agent Host

A closed loop between Drasi and the **VS Code agent host**, which speaks the
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol):

```
tasks ──▶ ready-tasks (Cypher) ──▶ AHP reaction ──▶ Copilot sessions on the VS Code agent host
                                                              │
console ◀── agent-sessions / waiting-on-me / big-changes / unread-results (Cypher) ◀── AHP source
```

- Your app puts tasks on a board. Every **ready** task gets its own Copilot agent
  session; when a task's instructions change, the agent gets a follow-up.
- Drasi also watches the same host: you see each agent start, finish, and
  **stop to wait for your approval**.
- The sessions live in VS Code's own agent host, so they show up in the
  **Agents window** under **This Computer**, where you can watch and steer them.

## Run it

With VS Code (1.146 or later) open and signed in to GitHub Copilot:

```bash
cd examples/lib/ahp-vscode-agents
cargo run
```

The demo finds VS Code's agent host with `code agent endpoints`. That host
listens on a local named pipe (Windows) or Unix socket, protected by a
connection token; the AHP source and reaction connect to it with `socketPath`.
Drasi redacts the token from its logs and status messages.

Open the Agents window, select **This Computer**, and pick `T1: Write a haiku`
or `T2: Write FizzBuzz` to watch the agent work or send it a message yourself.

The agents work in a throwaway git repository (`<temp>/drasi-vscode-agents/<board>`),
so the host can count the files they change. Each run uses real Copilot requests.

| Variable | Default | Meaning |
|---|---|---|
| `AHP_PROVIDER` | `copilotcli` | Agent: `copilotcli`, `claude`, or `codex` |
| `AHP_APPROVALS` | `autoApprove` | `default` makes agents ask before editing files |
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

Sample output:

```
> T1 ready: write a haiku
[console]     [agent] T1: Write a haiku started (in-progress)

> T2 ready: write FizzBuzz
[console]     [agent] T2: Write FizzBuzz started (in-progress)

> T1 changed: add a title

[console]     [inbox] T2: Write FizzBuzz finished; you haven't looked yet
[console]     [agent] T2: Write FizzBuzz: in-progress -> idle
[console]     [inbox] T1: Write a haiku finished; you haven't looked yet
[console]     [agent] T1: Write a haiku: in-progress -> idle
```

## Try it: steer the agents

Once both tasks are idle, open them in the Agents window and send messages.
Each one shows up on the console:

| Send this to a session | Console shows |
|---|---|
| *Before changing anything, ask me which language to use.* | `[you]   T1: Write a haiku is waiting for you (chatInput): Which language should I use?`<br>`[agent] T1: Write a haiku: in-progress -> input-needed` |
| *(answer the question)* | `[you]   T1: Write a haiku is no longer waiting`<br>`[agent] T1: Write a haiku: input-needed -> in-progress` |
| *Create five small text files, note1.txt to note5.txt.* | `[agent] T2: Write FizzBuzz: idle -> in-progress`<br>`[diff]  T2: Write FizzBuzz changed 6 files (+14)` |
| *(just open a finished session)* | `[inbox] T2: Write FizzBuzz: read (or working again)` |

With `AHP_APPROVALS=default`, the agents also stop before writing files;
approve them in the Agents window:

```
[console]     [you]   T1: Write a haiku is waiting for you (toolConfirmation): Apply Patch
[console]     [agent] T1: Write a haiku: in-progress -> input-needed
```

## The workflow

The app only writes tasks; Drasi dispatches and watches the agents.

```rust
let t1 = task(&board, "T1", "Write a haiku", "Create a file named haiku.md ...");
tasks.send_node_insert("T1", vec!["Task"], t1.build()).await?;   // new agent session

let t1 = task(&board, "T1", "Write a haiku", "Add a first line '# Drasi' ...");
tasks.send_node_update("T1", vec!["Task"], t1.build()).await?;   // follow-up message
```

## Dispatching agents: query and reaction

```rust
let ready_tasks = Query::cypher("ready-tasks")
    .query(
        "MATCH (t:Task) WHERE t.status = 'ready'
         RETURN t.board AS board, t.id AS id, t.title AS title, t.instructions AS instructions",
    )
    .from_source("tasks")
    .build();

let dispatcher = AhpReaction::builder("dispatch-agents")
    .with_query("ready-tasks")
    .with_endpoint(&url)                               // ws://localhost/?tkn=…
    .with_socket_path(&socket)                         // VS Code's agent host pipe / socket
    .with_result_key_fields(["board", "id"])          // one session per task
    .with_provider("copilotcli")
    .with_working_directories([scratch_uri])
    .with_session_config(session_config)               // {"autoApprove": "autoApprove"}
    .with_title_template("{{after.id}}: {{after.title}}")
    .with_message_template("{{after.instructions}}")
    .with_follow_up_template("Change of plan: {{after.instructions}}");
```

Session ids are derived from the result key, so a replayed change reuses its
session instead of starting another. The `board` field gives every run fresh
sessions.

## Watching agents: source and queries

```rust
let host = AhpSource::builder("vscode")
    .with_url(&url)
    .with_socket_path(&socket)
    .with_providers(vec!["copilotcli".into()]);

let agent_sessions = Query::cypher("agent-sessions")
    .query(
        "MATCH (s:Session) WHERE s.id STARTS WITH 'drasi-'
         RETURN s.id AS id, s.title AS title, s.state AS state",
    )
    .from_source("vscode")
    .build();

let waiting_on_me = Query::cypher("waiting-on-me")
    .query(
        "MATCH (s:Session)-[:NEEDS_INPUT]->(r:InputRequest)
         WHERE s.id STARTS WITH 'drasi-'
         RETURN s.title AS session, r.kind AS kind, r.toolDisplayName AS tool, r.message AS message",
    )
    .from_source("vscode")
    .build();

let big_changes = Query::cypher("big-changes")
    .query(
        "MATCH (s:Session) WHERE s.id STARTS WITH 'drasi-' AND s.filesChanged >= 3
         RETURN s.title AS title, s.filesChanged AS files, s.additions AS additions",
    )
    .from_source("vscode")
    .build();

let unread = Query::cypher("unread-results")
    .query(
        "MATCH (s:Session) WHERE s.id STARTS WITH 'drasi-' AND s.isIdle AND NOT s.isRead
         RETURN s.title AS title",
    )
    .from_source("vscode")
    .build();
```

Sessions the reaction creates have ids starting with `drasi-`, so these queries
ignore your other sessions on the same host. Drop that filter to watch every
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
