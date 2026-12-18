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
use drasi_lib::config::{QueryJoinConfig, QueryJoinKeyConfig};
use drasi_lib::{DrasiLib, Query};
use drasi_reaction_ahp::{AhpReaction, OnDelete};
use drasi_reaction_dashboard::{
    DashboardConfig, DashboardReaction, DashboardWidget, GridOptions, WidgetGrid,
};
use drasi_reaction_log::{LogReaction, QueryConfig, TemplateSpec};
use drasi_source_ahp::AhpSource;
use drasi_source_postgres::{PostgresReplicationSource, SslMode};

/// Protected resources the VS Code agent host's agents ask a GitHub token for.
const GITHUB_RESOURCES: [&str; 2] = ["https://api.github.com", "https://api.github.com/repos"];

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default()
            .default_filter_or("error,drasi_source_ahp=warn,drasi_ahp_common::mirror=warn"),
    )
    .init();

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

    // 2. The `tasks` and `tool_policies` tables in Postgres (see init.sql).
    let tasks = PostgresReplicationSource::builder("tasks")
        .with_host("localhost")
        .with_port(std::env::var("PGPORT").map_or(Ok(5432), |p| p.parse())?)
        .with_database("tasks")
        .with_user("drasi")
        .with_password("local-demo-only")
        .with_tables(vec!["tasks".into(), "tool_policies".into()])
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

    // Only watch sessions created during this run: Drasi's and any you start.
    let started = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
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

    // 5. Governance: stalls, tool policy and budgets.
    // Agents (and sub-agents) silent for `stall` seconds in the middle of a turn.
    // A chat waiting for your answer is not stalled; `waiting-on-me` shows it.
    let stall: u64 = std::env::var("AHP_STALL_SECONDS").map_or(Ok(120), |s| s.parse())?;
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
    // Tool calls of a tool listed in the `tool_policies` table.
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
        .with_joins(vec![join(
            "BLOCKED_BY",
            ("ToolCall", "toolName"),
            ("tool_policies", "tool_name"),
        )])
        .build();
    // Sessions that used more tool calls or tokens than their task allows.
    // The dispatcher titles each session after its task.
    let over_budget = Query::cypher("over-budget")
        .query(format!(
            "MATCH (task:tasks)-[:WORKED_ON_BY]->(s:Session)
             WHERE {mine}
               AND ((task.tool_call_budget IS NOT NULL AND s.toolCallCount > task.tool_call_budget)
                 OR (task.token_budget IS NOT NULL
                     AND coalesce(s.inputTokens, 0) + coalesce(s.outputTokens, 0) > task.token_budget))
             RETURN task.id AS key, task.title AS task, s.uri AS chat,
                    s.toolCallCount AS toolCalls, task.tool_call_budget AS toolCallBudget,
                    coalesce(s.inputTokens, 0) + coalesce(s.outputTokens, 0) AS tokens,
                    task.token_budget AS tokenBudget"
        ))
        .from_source("tasks")
        .from_source("vscode")
        .with_joins(vec![join("WORKED_ON_BY", ("tasks", "title"), ("Session", "title"))])
        .build();
    // Dashboard data: per-agent totals, and every tool call.
    let agent_overview = Query::cypher("agent-overview")
        .query(format!(
            "MATCH (s:Session) WHERE {mine}
             RETURN s.id AS id, s.title AS session, s.state AS state,
                    s.toolCallCount AS toolCalls, s.subAgentCount AS subAgents,
                    s.inputTokens AS inputTokens, s.outputTokens AS outputTokens"
        ))
        .from_source("vscode")
        .build();
    let tool_calls = Query::cypher("tool-calls")
        .query(format!(
            "MATCH (s:Session)-[:HAS_CHAT]->(c:Chat)-[:HAS_TURN]->(:Turn)-[:CALLED_TOOL]->(t:ToolCall)
             WHERE {mine}
             RETURN t.id AS id, s.title AS session, c.isSubAgent AS subAgent,
                    t.toolName AS tool, t.status AS status, t.success AS success"
        ))
        .from_source("vscode")
        .build();
    // 6. Steer offending agents in their own chat (no new sessions).
    let mut steer = AhpReaction::builder("steer-agents")
        .with_queries(vec![
            "stalled-agents".into(),
            "tool-violations".into(),
            "over-budget".into(),
        ])
        .with_endpoint(&url)
        // One message per stalled turn, tool call or task; delivered to the agent's own chat.
        .with_result_key_fields(["key"])
        .with_target_chat_field("chat")
        .with_route(
            "stalled-agents",
            added_only(&format!(
                "You have been silent for over {stall} seconds. If a command is hanging, \
                 stop it, then tell me your status and next step."
            )),
        )
        .with_route(
            "tool-violations",
            added_only(
                "Policy: the `{{after.tool}}` tool is not allowed ({{after.reason}}). \
                 Don't use it again; undo what it did if needed and continue another way.",
            ),
        )
        .with_route(
            "over-budget",
            added_only(
                "Budget check: you have used {{after.toolCalls}} tool calls\
                 {{#if after.toolCallBudget}} of the {{after.toolCallBudget}} allowed{{/if}} \
                 and {{after.tokens}} tokens\
                 {{#if after.tokenBudget}} of the {{after.tokenBudget}} allowed{{/if}}. \
                 Wrap up now: summarise what you did and stop.",
            ),
        );
    if let Some(socket) = &socket {
        steer = steer.with_socket_path(socket);
    }

    // 7. A live dashboard at http://localhost:3000.
    let port: u16 = std::env::var("DASHBOARD_PORT").map_or(Ok(3000), |p| p.parse())?;
    let dashboard = DashboardReaction::builder("dashboard")
        .with_queries(
            [
                "agent-overview",
                "tool-calls",
                "stalled-agents",
                "tool-violations",
                "over-budget",
            ]
            .map(String::from)
            .to_vec(),
        )
        .with_host("127.0.0.1")
        .with_port(port)
        .with_dashboard(governance_dashboard())
        .build()?;

    // 8. Print what the agents are doing.
    let console = LogReaction::builder("console")
        .with_queries(vec![
            "agent-sessions".into(),
            "waiting-on-me".into(),
            "big-changes".into(),
            "unread-results".into(),
            "stalled-agents".into(),
            "tool-violations".into(),
            "over-budget".into(),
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
        .with_route(
            "stalled-agents",
            templates(
                "  [stall] {{after.session}}{{#if after.subAgent}} (sub-agent){{/if}} silent since {{after.lastActivityAt}}; steering it",
                "  [stall] {{after.session}} still silent since {{after.lastActivityAt}}",
                "  [stall] {{before.session}} is moving again",
            ),
        )
        .with_route(
            "tool-violations",
            templates(
                "  [policy] {{after.session}} used {{after.tool}} ({{after.reason}}); steering it",
                "  [policy] {{after.session}} used {{after.tool}}",
                "  [policy] {{before.tool}} call no longer in view",
            ),
        )
        .with_route(
            "over-budget",
            templates(
                "  [budget] {{after.task}} is over budget: {{after.toolCalls}} tool calls{{#if after.toolCallBudget}} (budget {{after.toolCallBudget}}){{/if}}, {{after.tokens}} tokens{{#if after.tokenBudget}} (budget {{after.tokenBudget}}){{/if}}; steering it",
                "  [budget] {{after.task}}: {{after.toolCalls}} tool calls{{#if after.toolCallBudget}} (budget {{after.toolCallBudget}}){{/if}}, {{after.tokens}} tokens{{#if after.tokenBudget}} (budget {{after.tokenBudget}}){{/if}}",
                "  [budget] {{before.task}} is within budget again",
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
        .with_query(stalled_agents)
        .with_query(tool_violations)
        .with_query(over_budget)
        .with_query(agent_overview)
        .with_query(tool_calls)
        .with_reaction(dispatcher.build()?)
        .with_reaction(steer.build()?)
        .with_reaction(dashboard)
        .with_reaction(console)
        .build()
        .await?;
    drasi.start().await?;
    println!(
        "Agents work in git worktrees under {}.worktrees",
        scratch.display()
    );
    println!("Dashboard: http://localhost:{port}");
    println!(
        "Watching the agent host: the first sync can take a minute on hosts with many sessions"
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

/// A message sent only when a row first appears (not on every update).
fn added_only(message: &str) -> QueryConfig {
    QueryConfig {
        added: Some(TemplateSpec::new(message)),
        updated: None,
        deleted: None,
    }
}

/// A synthetic relation `id` between two labels whose properties are equal,
/// e.g. Postgres rows and AHP nodes.
fn join(id: &str, (l1, p1): (&str, &str), (l2, p2): (&str, &str)) -> QueryJoinConfig {
    let key = |label: &str, property: &str| QueryJoinKeyConfig {
        label: label.into(),
        property: property.into(),
    };
    QueryJoinConfig {
        id: id.into(),
        keys: vec![key(l1, p1), key(l2, p2)],
    }
}

fn widget(
    id: &str,
    kind: &str,
    title: &str,
    (x, y, w, h): (u32, u32, u32, u32),
    config: serde_json::Value,
) -> DashboardWidget {
    DashboardWidget {
        id: id.into(),
        widget_type: kind.into(),
        title: title.into(),
        grid: WidgetGrid { x, y, w, h },
        config,
    }
}

/// Agents, tool usage, stalls, policy violations and budgets on one page.
fn governance_dashboard() -> DashboardConfig {
    use serde_json::json;
    DashboardConfig::with_id(
        "agent-governance",
        "Agent governance".to_string(),
        GridOptions::default(),
        vec![
            widget(
                "agents",
                "table",
                "Agents",
                (0, 0, 8, 4),
                json!({
                    "queryId": "agent-overview",
                    "columns": ["session", "state", "toolCalls", "subAgents", "inputTokens", "outputTokens"]
                }),
            ),
            widget(
                "tool-calls",
                "kpi",
                "Tool calls",
                (8, 0, 2, 2),
                json!({
                    "queryId": "agent-overview", "valueField": "toolCalls",
                    "aggregation": "sum", "label": "Tool calls"
                }),
            ),
            widget(
                "sub-agents",
                "kpi",
                "Sub-agents",
                (10, 0, 2, 2),
                json!({
                    "queryId": "agent-overview", "valueField": "subAgents",
                    "aggregation": "sum", "label": "Sub-agents"
                }),
            ),
            widget(
                "stalls",
                "kpi",
                "Stalled",
                (8, 2, 2, 2),
                json!({
                    "queryId": "stalled-agents", "valueField": "chat",
                    "aggregation": "count", "label": "Stalled"
                }),
            ),
            widget(
                "violations",
                "kpi",
                "Violations",
                (10, 2, 2, 2),
                json!({
                    "queryId": "tool-violations", "valueField": "key",
                    "aggregation": "count", "label": "Violations"
                }),
            ),
            widget(
                "per-agent",
                "bar_chart",
                "Tool calls per agent",
                (0, 4, 6, 4),
                json!({
                    "queryId": "agent-overview", "categoryField": "session", "valueFields": ["toolCalls"]
                }),
            ),
            widget(
                "stalled",
                "table",
                "Stalled agents",
                (6, 4, 6, 4),
                json!({
                    "queryId": "stalled-agents",
                    "columns": ["session", "subAgent", "lastActivityAt"]
                }),
            ),
            widget(
                "policy",
                "table",
                "Tool policy violations",
                (0, 8, 6, 4),
                json!({
                    "queryId": "tool-violations", "columns": ["session", "tool", "reason"]
                }),
            ),
            widget(
                "budget",
                "table",
                "Over budget",
                (6, 8, 6, 4),
                json!({
                    "queryId": "over-budget",
                    "columns": ["task", "toolCalls", "toolCallBudget", "tokens", "tokenBudget"]
                }),
            ),
            widget(
                "calls",
                "table",
                "Tool calls",
                (0, 12, 12, 5),
                json!({
                    "queryId": "tool-calls",
                    "columns": ["session", "subAgent", "tool", "status", "success"]
                }),
            ),
        ],
    )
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
