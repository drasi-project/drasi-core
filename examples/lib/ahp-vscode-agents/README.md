# Drasi + VS Code Agent Host

A closed loop between Drasi and the **VS Code agent host**, which speaks the
[Agent Host Protocol (AHP)](https://github.com/microsoft/agent-host-protocol):

```
tasks ──▶ ready-tasks (Cypher) ──▶ AHP reaction ──▶ Copilot sessions on the VS Code agent host
                                                              │
console ◀── agent-sessions / waiting-on-me (Cypher) ◀── AHP source
```

- Your app puts tasks on a board. Every **ready** task gets its own Copilot agent
  session; when a task's instructions change, the agent gets a follow-up.
- Drasi also watches the same host: you see each agent start, finish, and
  **stop to wait for your approval**.

## Run it

1. Start a VS Code agent host (VS Code 1.146 or later):

   ```bash
   code agent host
   ```

   Copy the `Local:` URL it prints, for example `ws://localhost:51234?tkn=…`.
   The `tkn` value is the host's connection token; Drasi redacts it from its
   logs and status messages.

2. Run the demo with that URL and a GitHub token (the host's agents use it to call Copilot):

   ```bash
   cd examples/lib/ahp-vscode-agents
   AHP_URL='ws://localhost:51234?tkn=…' GITHUB_TOKEN=$(gh auth token) cargo run
   ```

   PowerShell:

   ```powershell
   $env:AHP_URL = 'ws://localhost:51234?tkn=…'
   $env:GITHUB_TOKEN = gh auth token
   cargo run
   ```

The agents work in a throwaway folder (`<temp>/drasi-vscode-agents`). Each run
uses real Copilot requests.

| Variable | Default | Meaning |
|---|---|---|
| `AHP_URL` | required | `Local:` URL from `code agent host` |
| `GITHUB_TOKEN` | required | GitHub token pushed to the host with AHP `authenticate` |
| `AHP_PROVIDER` | `copilotcli` | Agent: `copilotcli`, `claude`, or `codex` |
| `AHP_APPROVALS` | `autoApprove` | `default` makes agents ask before editing files |

Sample output:

```
> T1 ready: write a haiku
[console]     [agent] T1: Write a haiku started (in-progress)

> T2 ready: write FizzBuzz
[console]     [agent] T2: Write FizzBuzz started (in-progress)

> T1 changed: add a title

[console]     [agent] T2: Write FizzBuzz: in-progress -> idle
[console]     [agent] T1: Write a haiku: in-progress -> idle
```

With `AHP_APPROVALS=default`, the agents pause before writing files:

```
[console]     [you]   T1: Write a haiku is waiting for you: Apply Patch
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
    .with_endpoint(&url)
    .with_result_key_fields(["board", "id"])          // one session per task
    .with_provider("copilotcli")
    .with_working_directories([scratch_uri])
    .with_session_config(session_config)               // {"autoApprove": "autoApprove"}
    .with_title_template("{{after.id}}: {{after.title}}")
    .with_message_template("{{after.instructions}}")
    .with_follow_up_template("Change of plan: {{after.instructions}}")
    .with_resource_token("https://api.github.com", &github_token)
    .with_resource_token("https://api.github.com/repos", &github_token);
```

Session ids are derived from the result key, so a replayed change reuses its
session instead of starting another. The `board` field gives every run fresh
sessions.

## Watching agents: source and queries

```rust
let host = AhpSource::builder("vscode")
    .with_url(&url)
    .with_providers(vec!["copilotcli".into()])
    .with_resource_token("https://api.github.com", &github_token)
    .with_resource_token("https://api.github.com/repos", &github_token);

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
```

Sessions the reaction creates have ids starting with `drasi-`, so these queries
ignore your other sessions on the same host. Drop that filter to watch every
agent on the host.

## Notes

- The VS Code agent host creates a session when its first message arrives; the
  AHP reaction starts the first turn right away rather than waiting for
  `session/ready`.
- The host may rename sessions after the first turn.
- Sessions stay on the host after the demo stops (`code agent ps` lists them);
  `code agent kill` stops the host.

See the [AHP source](../../../components/sources/ahp/README.md) and
[AHP reaction](../../../components/reactions/ahp/README.md) READMEs for every option.
