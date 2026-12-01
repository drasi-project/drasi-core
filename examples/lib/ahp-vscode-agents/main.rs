// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Drasi + a VS Code agent host, closed loop:
//! Postgres `tasks` table → Cypher query → AHP reaction starts agent sessions
//! on the host → AHP source watches those sessions → Cypher queries → console.

use anyhow::{Context, Result};
use drasi_lib::{DrasiLib, Query};
use drasi_reaction_ahp::{AhpReaction, OnDelete};
use drasi_reaction_log::{LogReaction, QueryConfig, TemplateSpec};
use drasi_source_ahp::AhpSource;
use drasi_source_postgres::{PostgresReplicationSource, SslMode};

/// Protected resources the VS Code agent host's agents ask a GitHub token for.
const GITHUB_RESOURCES: [&str; 2] = ["https://api.github.com", "https://api.github.com/repos"];

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error")).init();

    // 1. The agent host: VS Code's own (found with `code agent endpoints`),
    //    or any AHP endpoint from AHP_URL (e.g. printed by `code agent host`).
    let (url, socket) = match std::env::var("AHP_URL") {
        Ok(url) => (url, std::env::var("AHP_SOCKET").ok()),
        Err(_) => vscode_agent_host()?,
    };
    let github_token = std::env::var("GITHUB_TOKEN").ok();
    let provider = std::env::var("AHP_PROVIDER").unwrap_or_else(|_| "copilotcli".into());
    let approvals = std::env::var("AHP_APPROVALS").unwrap_or_else(|_| "autoApprove".into());

    // Each run gets a throwaway git repository for its agents, so the host
    // can report how many files they change.
    let run = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
    );
    let scratch = std::env::temp_dir().join("drasi-vscode-agents").join(&run);
    std::fs::create_dir_all(&scratch)?;
    init_git_repo(&scratch);
    let scratch_uri = url::Url::from_directory_path(&scratch)
        .map_err(|_| anyhow::anyhow!("scratch folder is not an absolute path"))?
        .to_string();

    // 2. The `tasks` table in Postgres (see compose.yaml and init.sql).
    let tasks = PostgresReplicationSource::builder("tasks")
        .with_host("localhost")
        .with_port(std::env::var("PGPORT").map_or(Ok(5432), |p| p.parse())?)
        .with_database("tasks")
        .with_user("drasi")
        .with_password("local-demo-only")
        .with_tables(vec!["tasks".into()])
        .with_slot_name("drasi_tasks")
        .with_publication_name("drasi_tasks")
        .with_ssl_mode(SslMode::Disable)
        .build()?;
    // Tasks already ready when the demo starts are not dispatched again.
    let ready_tasks = Query::cypher("ready-tasks")
        .query(
            "MATCH (t:tasks) WHERE t.status = 'ready'
             RETURN t.id AS id, t.title AS title, t.instructions AS instructions",
        )
        .from_source("tasks")
        .enable_bootstrap(false)
        .build();

    // 3. AHP reaction: one agent session per ready task.
    let mut session_config = serde_json::Map::new();
    session_config.insert("autoApprove".into(), approvals.clone().into());
    let mut dispatcher = AhpReaction::builder("dispatch-agents")
        .with_query("ready-tasks")
        .with_endpoint(&url)
        .with_result_key_fields(["id"])
        .with_provider(&provider)
        .with_working_directories([scratch_uri])
        .with_session_config(session_config)
        .with_title_template("{{after.title}}")
        .with_message_template("{{after.instructions}}")
        .with_follow_up_template("Change of plan: {{after.instructions}}")
        .with_on_delete(OnDelete::None);

    // 4. AHP source: the same host's sessions as a graph.
    let mut host = AhpSource::builder("vscode")
        .with_url(&url)
        .with_providers(vec![provider.clone()]);
    if let Some(socket) = &socket {
        dispatcher = dispatcher.with_socket_path(socket);
        host = host.with_socket_path(socket);
    }
    // Hosts started with `code agent host` need a GitHub token for their agents.
    if let Some(token) = &github_token {
        for resource in GITHUB_RESOURCES {
            dispatcher = dispatcher.with_resource_token(resource, token);
            host = host.with_resource_token(resource, token);
        }
    }

    // Only watch sessions this reaction created during this run.
    let started = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mine =
        format!("s.id STARTS WITH 'drasi-' AND datetime(s.createdAt) >= datetime('{started}')");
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
             RETURN s.title AS session, r.kind AS kind, r.toolDisplayName AS tool, r.message AS message"))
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

    // 5. Print what the agents are doing.
    let console = LogReaction::builder("console")
        .with_queries(vec![
            "agent-sessions".into(),
            "waiting-on-me".into(),
            "big-changes".into(),
            "unread-results".into(),
        ])
        .with_route(
            "agent-sessions",
            templates(
                "  [agent] {{after.title}} started ({{after.state}})",
                "  [agent] {{after.title}}: {{before.state}} -> {{after.state}}",
                "  [agent] {{before.title}} is gone",
            ),
        )
        .with_route(
            "waiting-on-me",
            templates(
                "  [you]   {{after.session}} is waiting for you ({{after.kind}}): {{after.message}} {{after.tool}}",
                "  [you]   {{after.session}} is still waiting: {{after.message}} {{after.tool}}",
                "  [you]   {{before.session}} is no longer waiting",
            ),
        )
        .with_route(
            "big-changes",
            templates(
                "  [diff]  {{after.title}} changed {{after.files}} files (+{{after.additions}})",
                "  [diff]  {{after.title}} now at {{after.files}} files (+{{after.additions}})",
                "  [diff]  {{before.title}} is back under 3 changed files",
            ),
        )
        .with_route(
            "unread-results",
            templates(
                "  [inbox] {{after.title}} finished; you haven't looked yet",
                "  [inbox] {{after.title}} finished; you haven't looked yet",
                "  [inbox] {{before.title}}: read (or working again)",
            ),
        )
        .build()?;

    let drasi = DrasiLib::builder()
        .with_id("ahp-vscode-agents")
        .with_source(tasks)
        .with_source(host.build()?)
        .with_query(ready_tasks)
        .with_query(agent_sessions)
        .with_query(waiting_on_me)
        .with_query(big_changes)
        .with_query(unread)
        .with_reaction(dispatcher.build()?)
        .with_reaction(console)
        .build()
        .await?;
    drasi.start().await?;
    println!(
        "Agents work in git worktrees under {}.worktrees",
        scratch.display()
    );
    println!("\nOpen psql in another terminal and follow the README:");
    println!("  docker compose exec postgres psql -U drasi -d tasks");
    println!("\nPress Ctrl+C to stop");
    tokio::signal::ctrl_c().await?;
    drasi.stop().await?;
    Ok(())
}

/// Make `dir` a git repository with an empty first commit, so the host can
/// report the files agents change. Best effort: without git the demo still
/// runs, but `big-changes` stays empty.
fn init_git_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let ok = git(&["init", "-q"])
        && git(&[
            "-c",
            "user.name=Drasi demo",
            "-c",
            "user.email=demo@drasi.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Start",
        ]);
    if !ok {
        println!("git is not available; file-change counts will stay at zero");
    }
}

fn templates(added: &str, updated: &str, deleted: &str) -> QueryConfig {
    QueryConfig {
        added: Some(TemplateSpec::new(added)),
        updated: Some(TemplateSpec::new(updated)),
        deleted: Some(TemplateSpec::new(deleted)),
    }
}

/// Find the agent host of a running VS Code window: `code agent endpoints`
/// lists it as an `editor` entry with a local socket (a named pipe on
/// Windows) and a connection token. Returns `(url, socket path)`.
fn vscode_agent_host() -> Result<(String, Option<String>)> {
    let output = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "code", "agent", "endpoints"])
            .output()
    } else {
        std::process::Command::new("code")
            .args(["agent", "endpoints"])
            .output()
    }
    .context("could not run `code agent endpoints`; is the VS Code CLI on PATH?")?;
    let endpoints: serde_json::Value = serde_json::from_slice(&output.stdout)
        .context("unexpected output from `code agent endpoints`")?;
    let editor = endpoints["endpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["type"] == "editor" && e["endpoint"]["type"] == "socket")
        .context("no running VS Code agent host found; open VS Code or set AHP_URL")?;
    let token = editor["connectionToken"].as_str().unwrap_or_default();
    let socket = editor["endpoint"]["path"].as_str().map(str::to_string);
    let mut url = url::Url::parse("ws://localhost/")?;
    url.query_pairs_mut().append_pair("tkn", token);
    Ok((url.to_string(), socket))
}
