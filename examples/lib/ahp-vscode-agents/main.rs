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
//! tasks → Cypher query → AHP reaction starts agent sessions on the host →
//! AHP source watches those sessions → Cypher queries → console.

use std::time::Duration;

use anyhow::{Context, Result};
use drasi_lib::{DrasiLib, Query};
use drasi_reaction_ahp::{AhpReaction, OnDelete};
use drasi_reaction_log::{LogReaction, QueryConfig, TemplateSpec};
use drasi_source_ahp::AhpSource;
use drasi_source_application::{ApplicationSource, ApplicationSourceConfig, PropertyMapBuilder};

/// Protected resources the VS Code agent host's agents ask a GitHub token for.
const GITHUB_RESOURCES: [&str; 2] = ["https://api.github.com", "https://api.github.com/repos"];

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error")).init();

    // 1. The agent host: the "Local" URL printed by `code agent host`.
    let url = std::env::var("AHP_URL")
        .context("set AHP_URL to the Local URL printed by `code agent host`")?;
    let github_token = std::env::var("GITHUB_TOKEN")
        .context("set GITHUB_TOKEN, for example from `gh auth token`")?;
    let provider = std::env::var("AHP_PROVIDER").unwrap_or_else(|_| "copilotcli".into());
    let approvals = std::env::var("AHP_APPROVALS").unwrap_or_else(|_| "autoApprove".into());

    // Agents work in a throwaway folder.
    let scratch = std::env::temp_dir().join("drasi-vscode-agents");
    std::fs::create_dir_all(&scratch)?;
    let scratch_uri = url::Url::from_directory_path(&scratch)
        .map_err(|_| anyhow::anyhow!("scratch folder is not an absolute path"))?
        .to_string();

    // 2. A task board the app writes to.
    let (task_source, tasks) = ApplicationSource::new(
        "tasks",
        ApplicationSourceConfig {
            properties: Default::default(),
            durability: None,
        },
    )?;
    let ready_tasks = Query::cypher("ready-tasks")
        .query(
            "MATCH (t:Task) WHERE t.status = 'ready'
             RETURN t.board AS board, t.id AS id, t.title AS title, t.instructions AS instructions",
        )
        .from_source("tasks")
        .enable_bootstrap(false)
        .build();

    // 3. AHP reaction: one agent session per ready task. Session ids derive
    //    from the result key, so each run uses a fresh board.
    let mut session_config = serde_json::Map::new();
    session_config.insert("autoApprove".into(), approvals.clone().into());
    let mut dispatcher = AhpReaction::builder("dispatch-agents")
        .with_query("ready-tasks")
        .with_endpoint(&url)
        .with_result_key_fields(["board", "id"])
        .with_provider(&provider)
        .with_working_directories([scratch_uri])
        .with_session_config(session_config)
        .with_title_template("{{after.id}}: {{after.title}}")
        .with_message_template("{{after.instructions}}")
        .with_follow_up_template("Change of plan: {{after.instructions}}")
        .with_on_delete(OnDelete::None);

    // 4. AHP source: the same host's sessions as a graph.
    let mut host = AhpSource::builder("vscode")
        .with_url(&url)
        .with_providers(vec![provider.clone()]);
    for resource in GITHUB_RESOURCES {
        dispatcher = dispatcher.with_resource_token(resource, &github_token);
        host = host.with_resource_token(resource, &github_token);
    }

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

    // 5. Print what the agents are doing.
    let console = LogReaction::builder("console")
        .with_queries(vec!["agent-sessions".into(), "waiting-on-me".into()])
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
                "  [you]   {{after.session}} is waiting for you: {{after.tool}} {{after.message}}",
                "  [you]   {{after.session}} is still waiting: {{after.tool}} {{after.message}}",
                "  [you]   {{before.session}} is no longer waiting",
            ),
        )
        .build()?;

    let drasi = DrasiLib::builder()
        .with_id("ahp-vscode-agents")
        .with_source(task_source)
        .with_source(host.build()?)
        .with_query(ready_tasks)
        .with_query(agent_sessions)
        .with_query(waiting_on_me)
        .with_reaction(dispatcher.build()?)
        .with_reaction(console)
        .build()
        .await?;
    drasi.start().await?;
    let board = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
    );
    println!("Board {board}; agents work in {}", scratch.display());

    // 6. Play out a small task board.
    println!("\n> T1 ready: write a haiku");
    let t1 = task(
        &board,
        "T1",
        "Write a haiku",
        "Create a file named haiku.md in the current folder containing one haiku about \
         continuous queries. Do not create any other files.",
    );
    tasks
        .send_node_insert("T1", vec!["Task"], t1.build())
        .await?;

    tokio::time::sleep(Duration::from_secs(5)).await;
    println!("\n> T2 ready: write FizzBuzz");
    let t2 = task(
        &board,
        "T2",
        "Write FizzBuzz",
        "Create fizzbuzz.py in the current folder that prints FizzBuzz for 1 to 15. \
         Do not run it and do not create any other files.",
    );
    tasks
        .send_node_insert("T2", vec!["Task"], t2.build())
        .await?;

    tokio::time::sleep(Duration::from_secs(5)).await;
    println!("\n> T1 changed: add a title");
    let t1 = task(
        &board,
        "T1",
        "Write a haiku",
        "Add a first line '# Drasi' to haiku.md, keeping the haiku below it.",
    );
    tasks
        .send_node_update("T1", vec!["Task"], t1.build())
        .await?;

    println!("\nPress Ctrl+C to stop");
    tokio::signal::ctrl_c().await?;
    drasi.stop().await?;
    Ok(())
}

/// A `Task` node in the `ready` state on `board`.
fn task(board: &str, id: &str, title: &str, instructions: &str) -> PropertyMapBuilder {
    PropertyMapBuilder::new()
        .with_string("board", board)
        .with_string("id", id)
        .with_string("title", title)
        .with_string("instructions", instructions)
        .with_string("status", "ready")
}

fn templates(added: &str, updated: &str, deleted: &str) -> QueryConfig {
    QueryConfig {
        added: Some(TemplateSpec::new(added)),
        updated: Some(TemplateSpec::new(updated)),
        deleted: Some(TemplateSpec::new(deleted)),
    }
}
