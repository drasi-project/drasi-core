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

use std::sync::Mutex;

use super::*;
use crate::model::status;
use ahp_types::state::SnapshotState;
use chrono::TimeZone;
use serde_json::json;

const SESSION: &str = "ahp-session:/s1";
const CHAT: &str = "ahp-chat:/c1";

fn session_state(title: &str, status: u32) -> SessionState {
    serde_json::from_value(json!({
        "provider": "copilot",
        "title": title,
        "status": status,
        "lifecycle": "ready",
        "activeClients": [],
        "chats": [{
            "resource": CHAT,
            "title": "Main",
            "status": status,
            "modifiedAt": "2026-01-01T00:00:00Z"
        }]
    }))
    .expect("valid session state")
}

fn summary(uri: &str, status: u32) -> SessionSummary {
    serde_json::from_value(json!({
        "provider": "copilot",
        "title": "Fix bug",
        "status": status,
        "resource": uri,
        "createdAt": "2026-01-01T00:00:00Z",
        "modifiedAt": "2026-01-01T00:00:00Z",
        "changes": {"additions": 3, "deletions": 1, "files": 2}
    }))
    .expect("valid summary")
}

fn snapshot(resource: &str, state: SnapshotState, from_seq: i64) -> Snapshot {
    Snapshot {
        resource: resource.into(),
        state,
        from_seq,
    }
}

fn envelope(channel: &str, seq: u64, action: Value) -> ActionEnvelope {
    serde_json::from_value(json!({"channel": channel, "serverSeq": seq, "action": action}))
        .expect("envelope")
}

fn tool_call(id: &str, name: &str, status: &str) -> Value {
    let mut tc = json!({
        "status": status,
        "toolCallId": id,
        "toolName": name,
        "displayName": "Read",
        "invocationMessage": "Reading file",
        "intention": "Look around",
        "_meta": {"toolKind": "read"},
        "toolInput": "{\"path\": \"secret.txt\"}"
    });
    if status == "running" {
        tc["confirmed"] = json!("not-needed");
    }
    if status == "completed" {
        tc["success"] = json!(true);
        tc["pastTenseMessage"] = json!("Read file");
        tc["confirmed"] = json!("not-needed");
        tc["content"] = json!([{"type": "text", "text": "file contents"}]);
    }
    json!({"kind": "toolCall", "toolCall": tc})
}

fn turn(id: &str, usage: Option<Value>, parts: Vec<Value>) -> Value {
    let mut t = json!({
        "id": id,
        "startedAt": "2026-01-01T00:00:00Z",
        "duration": 1500,
        "state": "complete",
        "message": {"text": "do it", "origin": {"kind": "user"}, "model": {"id": "gpt-5"}},
        "responseParts": parts,
    });
    if let Some(usage) = usage {
        t["usage"] = usage;
    }
    t
}

fn chat_state(uri: &str, turns: Vec<Value>, extra: Value) -> ChatState {
    let mut chat = json!({
        "resource": uri,
        "title": "Main",
        "status": status::IDLE,
        "modifiedAt": "2026-01-01T00:00:00.000Z",
        "turns": turns,
    });
    if let Value::Object(extra) = extra {
        for (k, v) in extra {
            chat[k] = v;
        }
    }
    serde_json::from_value(chat).expect("valid chat state")
}

/// A mirror with session s1 subscribed and its chat c1 mirrored.
fn mirror_with_chat(chat: ChatState) -> AhpMirror {
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("Fix bug", status::IDLE))),
        1,
    ));
    mirror.apply_snapshot(&snapshot(CHAT, SnapshotState::Chat(Box::new(chat)), 1));
    mirror
}

fn elements_with_label<'a>(
    projection: &'a GraphProjection,
    label: &str,
) -> Vec<&'a ProjectedElement> {
    projection.elements().filter(|e| e.label == label).collect()
}

fn node<'a>(projection: &'a GraphProjection, id: &str) -> &'a ProjectedElement {
    projection
        .elements()
        .find(|e| e.id == id)
        .unwrap_or_else(|| panic!("element '{id}' not projected"))
}

fn has_relation(projection: &GraphProjection, from: &str, label: &str, to: &str) -> bool {
    let id = crate::model::relation_id(from, label, to);
    projection.elements().any(|e| e.id == id)
}

/// A controllable clock for `lastActivityAt`.
fn manual_clock(start: DateTime<Utc>) -> (Clock, Arc<Mutex<DateTime<Utc>>>) {
    let now = Arc::new(Mutex::new(start));
    let handle = now.clone();
    (Clock::new(move || *handle.lock().expect("clock lock")), now)
}

#[test]
fn channel_id_strips_scheme() {
    assert_eq!(channel_id("ahp-session:/abc"), "abc");
    assert_eq!(channel_id("ahp-automations://"), "");
    assert_eq!(channel_id("plain"), "plain");
}

#[test]
fn session_projection_and_reducer_diff() {
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("Fix bug", status::IDLE))),
        10,
    ));
    let mut projection = GraphProjection::new();
    let initial = projection.refresh_all(&mirror);
    // Session + chat nodes, USES_AGENT + HAS_CHAT relations.
    assert_eq!(initial.len(), 4);
    assert!(initial
        .iter()
        .all(|c| matches!(c, ElementChange::Insert(_))));
    // Nodes come before relations.
    assert!(!initial[0].element().is_relation());
    assert!(initial[3].element().is_relation());
    // Without a chat subscription, chat-state properties are null.
    let chat = node(&projection, CHAT);
    assert_eq!(chat.properties["turnCount"], Value::Null);
    assert_eq!(chat.properties["runningToolCallCount"], Value::Null);
    assert_eq!(chat.properties["isSubAgent"], json!(false));

    // Stale action is ignored.
    let stale = envelope(
        SESSION,
        10,
        json!({"type": "session/titleChanged", "title": "old"}),
    );
    assert!(mirror.apply_action(&stale).is_empty());

    let rename = envelope(
        SESSION,
        11,
        json!({"type": "session/titleChanged", "title": "Renamed"}),
    );
    let scopes = mirror.apply_action(&rename);
    let changes = projection.refresh_scopes(&mirror, &scopes);
    assert_eq!(changes.len(), 1);
    let ElementChange::Update(element) = &changes[0] else {
        panic!("expected update");
    };
    assert_eq!(element.properties["title"], json!("Renamed"));
    assert_eq!(element.properties["additions"], json!(3));
}

#[test]
fn input_request_projection() {
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.upsert_summary(summary(SESSION, status::IN_PROGRESS));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("t", status::IN_PROGRESS))),
        1,
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);

    let add = envelope(
        SESSION,
        2,
        json!({"type": "session/inputNeededSet", "request": {
            "kind": "chatInput", "id": "q1", "chat": CHAT,
            "request": {"id": "q1", "message": "Which branch?"}
        }}),
    );
    let scopes = mirror.apply_action(&add);
    let changes = projection.refresh_scopes(&mirror, &scopes);
    let inserted: Vec<_> = changes
        .iter()
        .filter_map(|c| match c {
            ElementChange::Insert(e) => Some(e.label),
            _ => None,
        })
        .collect();
    assert!(inserted.contains(&labels::INPUT_REQUEST));
    assert!(inserted.contains(&relations::NEEDS_INPUT));
    assert!(inserted.contains(&relations::IN_CHAT));
    let request = elements_with_label(&projection, labels::INPUT_REQUEST)[0];
    assert_eq!(request.properties["message"], json!("Which branch?"));
    assert_eq!(request.properties["kind"], json!("chatInput"));

    let remove = envelope(
        SESSION,
        3,
        json!({"type": "session/inputNeededRemoved", "id": "q1"}),
    );
    let scopes = mirror.apply_action(&remove);
    let changes = projection.refresh_scopes(&mirror, &scopes);
    let deletes = changes
        .iter()
        .filter(|c| matches!(c, ElementChange::Delete(_)))
        .count();
    assert_eq!(deletes, 3);
    // Relation deletes precede the node delete.
    assert!(changes[0].element().is_relation());
}

#[test]
fn archived_sessions_are_removed_when_excluded() {
    let mut mirror = AhpMirror::new(SessionFilter {
        providers: vec![],
        include_archived: false,
    });
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    let mut projection = GraphProjection::new();
    assert_eq!(projection.refresh_all(&mirror).len(), 2);

    let changes = PartialSessionSummary {
        status: Some(status::IDLE | status::IS_ARCHIVED),
        ..Default::default()
    };
    let scope = mirror.merge_summary(SESSION, &changes).expect("known");
    let changes = projection.refresh(&mirror, &scope);
    assert_eq!(changes.len(), 2);
    assert!(changes
        .iter()
        .all(|c| matches!(c, ElementChange::Delete(_))));
    assert!(projection.is_empty());
}

#[test]
fn summary_chats_used_without_subscription() {
    let mut mirror = AhpMirror::new(SessionFilter::default());
    let mut s = summary(SESSION, status::IDLE);
    s.chats = Some(vec![
        serde_json::from_value(json!({
            "resource": "ahp-chat:/c9", "title": "Side", "status": 1
        }))
        .expect("chat"),
        serde_json::from_value(json!({
            "resource": "ahp-chat:/c10", "title": "Helper", "status": 1,
            "origin": {"kind": "tool", "chat": "ahp-chat:/c9", "toolCallId": "toolu_1"}
        }))
        .expect("chat"),
    ]);
    mirror.upsert_summary(s);
    let elements = mirror.project(&Scope::Session(SESSION.into()));
    assert!(elements.contains_key("ahp-chat:/c9"));
    assert_eq!(elements[SESSION].properties["chatCount"], json!(2));
    assert_eq!(elements[SESSION].properties["subAgentCount"], json!(1));
    assert_eq!(elements[SESSION].properties["toolCallCount"], Value::Null);
    assert_eq!(
        elements[SESSION].properties["pendingInputCount"],
        Value::Null
    );
    // Origin relations come from the catalogue summary as well.
    assert!(elements.contains_key(&crate::model::relation_id(
        "ahp-chat:/c10",
        relations::SUBAGENT_OF,
        "ahp-chat:/c9"
    )));
}

#[test]
fn remove_session_deletes_everything() {
    let mut mirror = mirror_with_chat(chat_state(
        CHAT,
        vec![turn(
            "t1",
            None,
            vec![tool_call("tc1", "view", "completed")],
        )],
        json!({}),
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    assert!(!elements_with_label(&projection, labels::TOOL_CALL).is_empty());
    let scopes = mirror.remove_session(SESSION);
    projection.refresh_scopes(&mirror, &scopes);
    assert!(projection.is_empty());
    assert!(mirror.chats().is_empty());
}

#[test]
fn chat_projection_with_turns_tool_calls_and_usage() {
    let usage =
        json!({"inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 5, "model": "gpt-5"});
    let mut drasi_turn = turn(
        "t2",
        Some(json!({"inputTokens": 50, "outputTokens": 10})),
        vec![
            json!({"kind": "markdown", "id": "m1", "content": "Working on it"}),
            tool_call("tc2", "powershell", "completed"),
            tool_call("tc3", "apply_patch", "completed"),
        ],
    );
    drasi_turn["message"]["_meta"] = json!({"drasi": {
        "workId": "drasi-abc-1-0", "resultKey": "id=7", "operation": "ADD",
        "queryId": "stalled-agents", "sequenceId": 4
    }});
    let chat = chat_state(
        CHAT,
        vec![
            turn(
                "t1",
                Some(usage),
                vec![tool_call("tc1", "view", "completed")],
            ),
            drasi_turn,
        ],
        json!({
            "activeTurn": {
                "id": "t3",
                "startedAt": "2026-01-01T00:01:00Z",
                "message": {"text": "next", "origin": {"kind": "user"}, "model": {"id": "claude"}},
                "responseParts": [tool_call("tc4", "view", "running")]
            },
            "steeringMessage": {"id": "p1", "message": {"text": "stop", "origin": {"kind": "user"}}},
            "queuedMessages": [{"id": "p2", "message": {"text": "then this", "origin": {"kind": "user"}}}],
            "backgroundWork": [{"kind": "shell", "id": "w1", "label": "npm test",
                                "startedAt": "2026-01-01T00:00:30Z", "command": "npm test"}],
            "interactivity": "full"
        }),
    );
    let mirror = mirror_with_chat(chat);
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);

    let c = node(&projection, CHAT);
    assert_eq!(c.properties["turnCount"], json!(3));
    assert_eq!(c.properties["toolCallCount"], json!(4));
    assert_eq!(c.properties["inputTokens"], json!(150));
    assert_eq!(c.properties["outputTokens"], json!(30));
    assert_eq!(c.properties["cacheReadTokens"], json!(5));
    assert_eq!(c.properties["model"], json!("claude"));
    assert_eq!(c.properties["activeTurnId"], json!("t3"));
    assert_eq!(c.properties["queuedMessageCount"], json!(1));
    assert_eq!(c.properties["hasSteeringMessage"], json!(true));
    assert_eq!(c.properties["backgroundWorkCount"], json!(1));
    assert_eq!(c.properties["interactivity"], json!("full"));
    assert_eq!(c.properties["originKind"], Value::Null);
    // Seeded from the newest snapshot timestamp (the active turn start).
    assert_eq!(
        c.properties["lastActivityAt"],
        json!("2026-01-01T00:01:00.000Z")
    );

    let s = node(&projection, SESSION);
    assert_eq!(s.properties["toolCallCount"], json!(4));
    assert_eq!(s.properties["inputTokens"], json!(150));
    assert_eq!(s.properties["outputTokens"], json!(30));
    assert_eq!(s.properties["cacheReadTokens"], json!(5));
    assert_eq!(s.properties["subAgentCount"], json!(0));

    assert_eq!(elements_with_label(&projection, labels::TURN).len(), 3);
    let active = node(&projection, &turn_id(CHAT, "t3"));
    assert_eq!(active.properties["state"], json!("active"));
    assert_eq!(active.properties["duration"], Value::Null);
    assert_eq!(active.properties["inputTokens"], Value::Null);
    let t2 = node(&projection, &turn_id(CHAT, "t2"));
    assert_eq!(t2.properties["state"], json!("complete"));
    assert_eq!(t2.properties["toolCallCount"], json!(2));
    assert_eq!(t2.properties["model"], json!("gpt-5"));
    assert_eq!(t2.properties["workId"], json!("drasi-abc-1-0"));
    assert_eq!(t2.properties["resultKey"], json!("id=7"));
    assert_eq!(t2.properties["drasiOperation"], json!("ADD"));
    assert_eq!(t2.properties["drasiQueryId"], json!("stalled-agents"));
    assert_eq!(t2.properties["messageOriginKind"], json!("user"));
    let t1 = node(&projection, &turn_id(CHAT, "t1"));
    assert_eq!(t1.properties["workId"], Value::Null);

    let tools = elements_with_label(&projection, labels::TOOL_CALL);
    assert_eq!(tools.len(), 4);
    let tc1 = node(&projection, &tool_call_id(CHAT, "tc1"));
    assert_eq!(tc1.properties["toolName"], json!("view"));
    assert_eq!(tc1.properties["displayName"], json!("Read"));
    assert_eq!(tc1.properties["toolKind"], json!("read"));
    assert_eq!(tc1.properties["status"], json!("completed"));
    assert_eq!(tc1.properties["success"], json!(true));
    assert_eq!(tc1.properties["confirmed"], json!("not-needed"));
    assert_eq!(tc1.properties["intention"], json!("Look around"));
    assert_eq!(tc1.properties["turnId"], json!("t1"));
    // Tool input and output are never projected.
    for tool in &tools {
        let text = serde_json::to_string(&tool.properties).expect("json");
        assert!(!text.contains("secret.txt") && !text.contains("file contents"));
    }
    let tc4 = node(&projection, &tool_call_id(CHAT, "tc4"));
    assert_eq!(tc4.properties["status"], json!("running"));

    assert_eq!(
        elements_with_label(&projection, labels::PENDING_MESSAGE).len(),
        2
    );
    let steering = node(&projection, &pending_message_id(CHAT, "p1"));
    assert_eq!(steering.properties["kind"], json!("steering"));
    let queued = node(&projection, &pending_message_id(CHAT, "p2"));
    assert_eq!(queued.properties["kind"], json!("queued"));
    assert_eq!(queued.properties["position"], json!(0));

    let work = node(&projection, &background_work_id(CHAT, "w1"));
    assert_eq!(work.properties["kind"], json!("shell"));
    assert_eq!(work.properties["label"], json!("npm test"));

    assert!(has_relation(
        &projection,
        CHAT,
        relations::HAS_TURN,
        &turn_id(CHAT, "t1")
    ));
    assert!(has_relation(
        &projection,
        &turn_id(CHAT, "t2"),
        relations::CALLED_TOOL,
        &tool_call_id(CHAT, "tc3")
    ));
    assert!(has_relation(
        &projection,
        CHAT,
        relations::HAS_PENDING,
        &pending_message_id(CHAT, "p2")
    ));
    assert!(has_relation(
        &projection,
        CHAT,
        relations::HAS_BACKGROUND_WORK,
        &background_work_id(CHAT, "w1")
    ));
}

#[test]
fn usage_totals_are_null_when_no_turn_reports_usage() {
    let mirror = mirror_with_chat(chat_state(
        CHAT,
        vec![turn(
            "t1",
            None,
            vec![tool_call("tc1", "view", "completed")],
        )],
        json!({}),
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    for id in [CHAT, SESSION] {
        let e = node(&projection, id);
        assert_eq!(e.properties["inputTokens"], Value::Null, "{id}");
        assert_eq!(e.properties["outputTokens"], Value::Null, "{id}");
        assert_eq!(e.properties["cacheReadTokens"], Value::Null, "{id}");
        assert_eq!(e.properties["toolCallCount"], json!(1), "{id}");
    }
}

#[test]
fn turn_cap_keeps_newest_turns_and_active_turn() {
    let turns: Vec<Value> = (1..=5)
        .map(|i| {
            turn(
                &format!("t{i}"),
                Some(json!({"inputTokens": 10})),
                vec![tool_call(&format!("tc{i}"), "view", "completed")],
            )
        })
        .collect();
    let chat = chat_state(
        CHAT,
        turns,
        json!({"activeTurn": {
            "id": "t6", "startedAt": "2026-01-01T00:01:00Z",
            "message": {"text": "x", "origin": {"kind": "user"}}, "responseParts": []
        }}),
    );
    let mut mirror = AhpMirror::with_options(
        SessionFilter::default(),
        ProjectionOptions {
            max_turns_per_chat: 2,
            ..Default::default()
        },
    );
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("x", status::IDLE))),
        1,
    ));
    mirror.apply_snapshot(&snapshot(CHAT, SnapshotState::Chat(Box::new(chat)), 1));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    let mut turn_ids: Vec<_> = elements_with_label(&projection, labels::TURN)
        .iter()
        .map(|t| t.properties["id"].as_str().unwrap_or_default().to_string())
        .collect();
    turn_ids.sort();
    assert_eq!(turn_ids, vec!["t4", "t5", "t6"]);
    assert_eq!(elements_with_label(&projection, labels::TOOL_CALL).len(), 2);
    // Aggregates still cover every mirrored turn.
    let c = node(&projection, CHAT);
    assert_eq!(c.properties["turnCount"], json!(6));
    assert_eq!(c.properties["toolCallCount"], json!(5));
    assert_eq!(c.properties["inputTokens"], json!(50));
}

#[test]
fn sub_agent_chats_link_to_parent_and_spawning_tool_call() {
    let sub = "ahp-chat:/c1-sub";
    let mut mirror = mirror_with_chat(chat_state(
        CHAT,
        vec![],
        json!({"activeTurn": {
            "id": "t1", "startedAt": "2026-01-01T00:01:00Z",
            "message": {"text": "x", "origin": {"kind": "user"}},
            "responseParts": [tool_call("toolu_1", "task", "running")]
        }}),
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);

    let origin = json!({"kind": "tool", "chat": CHAT, "toolCallId": "toolu_1"});
    let added = envelope(
        SESSION,
        2,
        json!({"type": "session/chatAdded", "summary": {
            "resource": sub, "title": "Explore", "status": status::IN_PROGRESS,
            "modifiedAt": "2026-01-01T00:01:05Z", "origin": origin
        }}),
    );
    let mut scopes = mirror.apply_action(&added);
    scopes.extend(mirror.apply_snapshot(&snapshot(
        sub,
        SnapshotState::Chat(Box::new(chat_state(
            sub,
            vec![turn(
                "s1",
                Some(json!({"inputTokens": 7, "outputTokens": 3})),
                vec![tool_call("tc9", "grep", "completed")],
            )],
            json!({"origin": origin}),
        ))),
        2,
    )));
    let changes = projection.refresh_scopes(&mirror, &scopes);
    // Nodes before relations across scopes.
    let first_relation = changes
        .iter()
        .position(|c| c.element().is_relation())
        .expect("relations");
    assert!(changes[first_relation..]
        .iter()
        .all(|c| c.element().is_relation()));

    let sub_node = node(&projection, sub);
    assert_eq!(sub_node.properties["isSubAgent"], json!(true));
    assert_eq!(sub_node.properties["originKind"], json!("tool"));
    assert_eq!(sub_node.properties["parentChatUri"], json!(CHAT));
    assert_eq!(sub_node.properties["spawnedByToolCallId"], json!("toolu_1"));
    assert!(has_relation(&projection, sub, relations::SUBAGENT_OF, CHAT));
    assert!(has_relation(
        &projection,
        sub,
        relations::SPAWNED_BY,
        &tool_call_id(CHAT, "toolu_1")
    ));
    // The spawning tool call is a projected node.
    node(&projection, &tool_call_id(CHAT, "toolu_1"));

    let s = node(&projection, SESSION);
    assert_eq!(s.properties["subAgentCount"], json!(1));
    assert_eq!(s.properties["toolCallCount"], json!(2));
    assert_eq!(s.properties["inputTokens"], json!(7));

    // Removing the sub-agent chat removes everything it contributed.
    let removed = envelope(
        SESSION,
        3,
        json!({"type": "session/chatRemoved", "chat": sub}),
    );
    let mut scopes = mirror.apply_action(&removed);
    scopes.extend(mirror.remove_chat(sub));
    projection.refresh_scopes(&mirror, &scopes);
    assert!(projection.elements().all(|e| !e.id.contains("c1-sub")));
    let s = node(&projection, SESSION);
    assert_eq!(s.properties["subAgentCount"], json!(0));
    assert_eq!(s.properties["toolCallCount"], json!(1));
}

#[test]
fn fork_and_side_chat_relations() {
    let mut state = session_state("x", status::IDLE);
    state.chats.push(
        serde_json::from_value(json!({
            "resource": "ahp-chat:/fork", "title": "Fork", "status": 1,
            "modifiedAt": "2026-01-01T00:00:00Z",
            "origin": {"kind": "fork", "chat": CHAT, "turnId": "t1"}
        }))
        .expect("chat"),
    );
    state.chats.push(
        serde_json::from_value(json!({
            "resource": "ahp-chat:/side", "title": "Side", "status": 1,
            "modifiedAt": "2026-01-01T00:00:00Z",
            "origin": {"kind": "sideChat", "chat": CHAT, "turnId": "t1"}
        }))
        .expect("chat"),
    );
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(state)),
        1,
    ));
    let elements = mirror.project(&Scope::Session(SESSION.into()));
    let id = crate::model::relation_id;
    assert!(elements.contains_key(&id("ahp-chat:/fork", relations::FORKED_FROM, CHAT)));
    assert!(elements.contains_key(&id("ahp-chat:/side", relations::SIDE_CHAT_OF, CHAT)));
    assert_eq!(
        elements["ahp-chat:/fork"].properties["originTurnId"],
        json!("t1")
    );
}

#[test]
fn tool_call_lifecycle_via_chat_actions() {
    let mut mirror = mirror_with_chat(chat_state(CHAT, vec![], json!({})));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    let mut seq = 1;
    let mut apply = |mirror: &mut AhpMirror, projection: &mut GraphProjection, action: Value| {
        seq += 1;
        let scopes = mirror.apply_action(&envelope(CHAT, seq, action));
        assert!(!scopes.is_empty(), "action was not applied");
        projection.refresh_scopes(mirror, &scopes)
    };
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/turnStarted", "turnId": "t1", "startedAt": "2026-01-01T00:02:00Z",
               "message": {"text": "go", "origin": {"kind": "user"}}}),
    );
    assert_eq!(
        node(&projection, &turn_id(CHAT, "t1")).properties["state"],
        json!("active")
    );
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallStart", "turnId": "t1", "toolCallId": "tc1",
               "toolName": "powershell", "displayName": "Run",
               "contributor": {"kind": "mcp", "customizationId": "gh"}}),
    );
    let tc = tool_call_id(CHAT, "tc1");
    assert_eq!(
        node(&projection, &tc).properties["status"],
        json!("streaming")
    );
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallReady", "turnId": "t1", "toolCallId": "tc1",
               "invocationMessage": "Run tests",
               "riskAssessment": {"status": "complete", "kind": "judge", "reason": "safe"}}),
    );
    let pending = node(&projection, &tc);
    assert_eq!(pending.properties["status"], json!("pending-confirmation"));
    assert_eq!(pending.properties["riskKind"], json!("judge"));
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallConfirmed", "turnId": "t1", "toolCallId": "tc1",
               "approved": true, "confirmed": "user-action"}),
    );
    assert_eq!(
        node(&projection, &tc).properties["status"],
        json!("running")
    );
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallComplete", "turnId": "t1", "toolCallId": "tc1",
               "result": {"success": false, "pastTenseMessage": "Ran tests"}}),
    );
    let done = node(&projection, &tc);
    assert_eq!(done.properties["status"], json!("completed"));
    assert_eq!(done.properties["success"], json!(false));
    assert_eq!(done.properties["confirmed"], json!("user-action"));
    assert_eq!(done.properties["contributorKind"], json!("mcp"));
    assert_eq!(done.properties["mcpCustomizationId"], json!("gh"));
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/usage", "turnId": "t1",
               "usage": {"inputTokens": 11, "outputTokens": 4, "model": "gpt-5"}}),
    );
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/turnComplete", "turnId": "t1", "duration": 2000}),
    );
    let t1 = node(&projection, &turn_id(CHAT, "t1"));
    assert_eq!(t1.properties["state"], json!("complete"));
    assert_eq!(t1.properties["inputTokens"], json!(11));
    assert_eq!(t1.properties["model"], json!("gpt-5"));
    assert_eq!(
        node(&projection, SESSION).properties["outputTokens"],
        json!(4)
    );
}

#[test]
fn streaming_deltas_only_advance_throttled_last_activity() {
    let start = Utc.with_ymd_and_hms(2026, 1, 1, 0, 5, 0).unwrap();
    let (clock, now) = manual_clock(start);
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.set_clock(clock);
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("x", status::IDLE))),
        1,
    ));
    mirror.apply_snapshot(&snapshot(
        CHAT,
        SnapshotState::Chat(Box::new(chat_state(
            CHAT,
            vec![],
            json!({"activeTurn": {
                "id": "t1", "startedAt": "2026-01-01T00:00:00Z",
                "message": {"text": "x", "origin": {"kind": "user"}},
                "responseParts": [{"kind": "markdown", "id": "m1", "content": ""}]
            }}),
        ))),
        1,
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    assert_eq!(
        node(&projection, CHAT).properties["lastActivityAt"],
        json!("2026-01-01T00:00:00.000Z")
    );
    let delta = |seq: u64| {
        envelope(
            CHAT,
            seq,
            json!({"type": "chat/delta", "turnId": "t1", "partId": "m1", "content": "tok "}),
        )
    };

    // First delta after a long gap advances lastActivityAt: one Chat update.
    let scopes = mirror.apply_action(&delta(2));
    let changes = projection.refresh_scopes(&mirror, &scopes);
    assert_eq!(changes.len(), 1);
    let ElementChange::Update(chat) = &changes[0] else {
        panic!("expected chat update");
    };
    assert_eq!(chat.id, CHAT);
    assert_eq!(
        chat.properties["lastActivityAt"],
        json!("2026-01-01T00:05:00.000Z")
    );

    // Deltas within the resolution produce no graph change at all.
    for (i, secs) in [1, 5, 9].into_iter().enumerate() {
        *now.lock().unwrap() = start + chrono::Duration::seconds(secs);
        let scopes = mirror.apply_action(&delta(3 + i as u64));
        assert!(scopes.is_empty());
        assert!(projection.refresh_scopes(&mirror, &scopes).is_empty());
    }
    // The text did accumulate in the mirror.
    let active = mirror.chats()[CHAT].state.active_turn.as_ref().unwrap();
    let ResponsePart::Markdown(markdown) = &active.response_parts[0] else {
        panic!("markdown part");
    };
    assert_eq!(markdown.content, "tok tok tok tok ");

    // Once the resolution has elapsed, the next action advances it again.
    *now.lock().unwrap() = start + chrono::Duration::seconds(10);
    let scopes = mirror.apply_action(&delta(10));
    let changes = projection.refresh_scopes(&mirror, &scopes);
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].element().properties["lastActivityAt"],
        json!("2026-01-01T00:05:10.000Z")
    );
}

#[test]
fn root_terminals_customizations_and_clients() {
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.apply_snapshot(&snapshot(
        ROOT_RESOURCE_URI,
        SnapshotState::Root(Box::new(
            serde_json::from_value(json!({
                "agents": [],
                "terminals": [{
                    "resource": "ahp-terminal:/term1", "title": "pwsh",
                    "claim": {"kind": "session", "session": SESSION, "chat": CHAT,
                              "turnId": "t1", "toolCallId": "tc1"},
                    "lifecycle": {"status": "exited", "exitCode": 1}
                }]
            }))
            .expect("root"),
        )),
        1,
    ));
    let mut state = session_state("x", status::IDLE);
    state.active_clients = serde_json::from_value(json!([
        {"clientId": "vscode-1", "displayName": "VS Code", "tools": []}
    ]))
    .expect("clients");
    state.customizations = Some(
        serde_json::from_value(json!([
            {"type": "mcpServer", "id": "gh", "uri": "file:///gh", "name": "github",
             "state": {"kind": "ready"}},
            {"type": "plugin", "id": "p1", "uri": "file:///p1", "name": "Plugin",
             "load": {"kind": "loaded"},
             "children": [{"type": "mcpServer", "id": "inner", "uri": "file:///inner",
                           "name": "inner-mcp",
                           "state": {"kind": "error", "error": {"errorType": "spawn", "message": "boom"}}}]}
        ]))
        .expect("customizations"),
    );
    mirror.upsert_summary(summary(SESSION, status::IDLE));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(state)),
        1,
    ));
    mirror.apply_snapshot(&snapshot(
        CHAT,
        SnapshotState::Chat(Box::new(chat_state(
            CHAT,
            vec![turn(
                "t1",
                None,
                vec![json!({"kind": "toolCall", "toolCall": {
                    "status": "running", "toolCallId": "tc1", "toolName": "issues",
                    "displayName": "Issues", "invocationMessage": "Listing",
                    "confirmed": "not-needed",
                    "contributor": {"kind": "mcp", "customizationId": "inner"}
                }})],
            )],
            json!({}),
        ))),
        1,
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);

    let terminal = node(&projection, "ahp-terminal:/term1");
    assert_eq!(terminal.label, labels::TERMINAL);
    assert_eq!(terminal.properties["lifecycle"], json!("exited"));
    assert_eq!(terminal.properties["exitCode"], json!(1));
    assert_eq!(terminal.properties["claimKind"], json!("session"));
    assert_eq!(terminal.properties["toolCallId"], json!("tc1"));

    let gh = node(&projection, &customization_id(SESSION, "gh"));
    assert_eq!(gh.properties["type"], json!("mcpServer"));
    assert_eq!(gh.properties["mcpStatus"], json!("ready"));
    let inner = node(&projection, &customization_id(SESSION, "p1/inner"));
    assert_eq!(inner.properties["parentId"], json!("p1"));
    assert_eq!(inner.properties["mcpStatus"], json!("error"));
    assert_eq!(inner.properties["mcpError"], json!("boom"));
    assert_eq!(
        node(&projection, &customization_id(SESSION, "p1")).properties["childCount"],
        json!(1)
    );

    let client = node(&projection, &active_client_id(SESSION, "vscode-1"));
    assert_eq!(client.properties["displayName"], json!("VS Code"));

    let tool = node(&projection, &tool_call_id(CHAT, "tc1"));
    assert_eq!(tool.properties["mcpServer"], json!("inner-mcp"));

    assert!(has_relation(
        &projection,
        SESSION,
        relations::HAS_TERMINAL,
        "ahp-terminal:/term1"
    ));
    assert!(has_relation(
        &projection,
        SESSION,
        relations::HAS_CUSTOMIZATION,
        &customization_id(SESSION, "p1/inner")
    ));
    assert!(has_relation(
        &projection,
        SESSION,
        relations::HAS_CLIENT,
        &active_client_id(SESSION, "vscode-1")
    ));
}

#[test]
fn excluded_sessions_hide_their_chats() {
    let mut mirror = mirror_with_chat(chat_state(CHAT, vec![turn("t1", None, vec![])], json!({})));
    assert!(!mirror.project(&Scope::Chat(CHAT.into())).is_empty());
    let changes = PartialSessionSummary {
        provider: Some("other".into()),
        ..Default::default()
    };
    mirror.filter = SessionFilter {
        providers: vec!["copilot".into()],
        include_archived: true,
    };
    mirror.merge_summary(SESSION, &changes).expect("known");
    assert!(mirror.project(&Scope::Chat(CHAT.into())).is_empty());
    assert!(mirror.project(&Scope::Session(SESSION.into())).is_empty());
}

fn tool_call_with_input(id: &str, name: &str, status: &str, input: Option<Value>) -> Value {
    let mut part = tool_call(id, name, status);
    match input {
        Some(input) => part["toolCall"]["toolInput"] = input,
        None => {
            part["toolCall"]
                .as_object_mut()
                .unwrap()
                .remove("toolInput");
        }
    }
    part
}

#[test]
fn running_since_tracks_tool_calls_started_by_actions() {
    let start = Utc.with_ymd_and_hms(2026, 1, 1, 1, 0, 0).unwrap();
    let (clock, now) = manual_clock(start);
    let mut mirror = mirror_with_chat(chat_state(CHAT, vec![], json!({})));
    mirror.set_clock(clock);
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    let mut seq = 1;
    let mut apply = |mirror: &mut AhpMirror, projection: &mut GraphProjection, action: Value| {
        seq += 1;
        let scopes = mirror.apply_action(&envelope(CHAT, seq, action));
        projection.refresh_scopes(mirror, &scopes);
    };
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/turnStarted", "turnId": "t1", "startedAt": "2026-01-01T00:59:00Z",
               "message": {"text": "go", "origin": {"kind": "user"}}}),
    );
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(0)
    );
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallStart", "turnId": "t1", "toolCallId": "tc1",
               "toolName": "powershell", "displayName": "Run"}),
    );
    let tc = tool_call_id(CHAT, "tc1");
    let streaming = node(&projection, &tc);
    assert_eq!(streaming.properties["runningSince"], Value::Null);
    assert_eq!(streaming.properties["inputHash"], Value::Null);
    assert_eq!(streaming.properties["repeatCount"], Value::Null);

    *now.lock().unwrap() = start + chrono::Duration::seconds(30);
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallReady", "turnId": "t1", "toolCallId": "tc1",
               "invocationMessage": "Run tests", "toolInput": "npm test",
               "confirmed": "not-needed"}),
    );
    let running = node(&projection, &tc);
    assert_eq!(running.properties["status"], json!("running"));
    assert_eq!(
        running.properties["runningSince"],
        json!("2026-01-01T01:00:30.000Z")
    );
    assert_eq!(running.properties["repeatCount"], json!(1));
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(1)
    );

    // Unrelated later actions keep the original start time.
    *now.lock().unwrap() = start + chrono::Duration::seconds(90);
    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/usage", "turnId": "t1", "usage": {"inputTokens": 1}}),
    );
    assert_eq!(
        node(&projection, &tc).properties["runningSince"],
        json!("2026-01-01T01:00:30.000Z")
    );
    assert_eq!(
        mirror.chats()[CHAT].running_since("tc1"),
        Some(start + chrono::Duration::seconds(30))
    );

    apply(
        &mut mirror,
        &mut projection,
        json!({"type": "chat/toolCallComplete", "turnId": "t1", "toolCallId": "tc1",
               "result": {"success": true, "pastTenseMessage": "Ran tests"}}),
    );
    let done = node(&projection, &tc);
    assert_eq!(done.properties["runningSince"], Value::Null);
    assert!(done.properties["inputHash"].is_string());
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(0)
    );
    assert_eq!(mirror.chats()[CHAT].running_since("tc1"), None);
}

#[test]
fn running_since_seeded_from_snapshot_and_kept_across_resnapshot() {
    let start = Utc.with_ymd_and_hms(2026, 1, 1, 2, 0, 0).unwrap();
    let (clock, now) = manual_clock(start);
    let mut mirror = AhpMirror::new(SessionFilter::default());
    mirror.set_clock(clock);
    mirror.upsert_summary(summary(SESSION, status::IN_PROGRESS));
    mirror.apply_snapshot(&snapshot(
        SESSION,
        SnapshotState::Session(Box::new(session_state("x", status::IN_PROGRESS))),
        1,
    ));
    let running_chat = || {
        chat_state(
            CHAT,
            vec![],
            json!({"activeTurn": {
                "id": "t1", "startedAt": "2026-01-01T01:00:00Z",
                "message": {"text": "x", "origin": {"kind": "user"}},
                "responseParts": [
                    tool_call("tc1", "view", "running"),
                    tool_call("tc2", "view", "completed")
                ]
            }}),
        )
    };
    mirror.apply_snapshot(&snapshot(
        CHAT,
        SnapshotState::Chat(Box::new(running_chat())),
        1,
    ));
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    let tc1 = tool_call_id(CHAT, "tc1");
    assert_eq!(
        node(&projection, &tc1).properties["runningSince"],
        json!("2026-01-01T02:00:00.000Z")
    );
    assert_eq!(
        node(&projection, &tool_call_id(CHAT, "tc2")).properties["runningSince"],
        Value::Null
    );
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(1)
    );

    // A reconnect re-snapshot does not restart the clock for tc1.
    *now.lock().unwrap() = start + chrono::Duration::minutes(5);
    let scopes = mirror.apply_snapshot(&snapshot(
        CHAT,
        SnapshotState::Chat(Box::new(running_chat())),
        7,
    ));
    projection.refresh_scopes(&mirror, &scopes);
    assert_eq!(
        node(&projection, &tc1).properties["runningSince"],
        json!("2026-01-01T02:00:00.000Z")
    );

    // A re-snapshot without the running tool call drops its entry.
    let scopes = mirror.apply_snapshot(&snapshot(
        CHAT,
        SnapshotState::Chat(Box::new(chat_state(CHAT, vec![], json!({})))),
        8,
    ));
    projection.refresh_scopes(&mirror, &scopes);
    assert_eq!(mirror.chats()[CHAT].running_since("tc1"), None);
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(0)
    );
}

#[test]
fn input_hash_and_repeat_count() {
    let reference = json!({"uri": "ahp-content:/in/1", "contentType": "application/json"});
    let reordered = json!({"contentType": "application/json", "uri": "ahp-content:/in/1"});
    let chat = chat_state(
        CHAT,
        vec![
            turn(
                "t1",
                None,
                vec![
                    tool_call_with_input("a1", "view", "completed", Some(json!("same"))),
                    tool_call_with_input("a2", "view", "completed", Some(json!("same"))),
                    tool_call_with_input("a3", "grep", "completed", Some(json!("same"))),
                    tool_call_with_input("a4", "view", "completed", Some(json!("other"))),
                    tool_call_with_input("a5", "view", "completed", None),
                    tool_call_with_input("a6", "view", "completed", Some(reference)),
                    tool_call_with_input("a7", "view", "completed", Some(reordered)),
                ],
            ),
            turn(
                "t2",
                None,
                vec![tool_call_with_input(
                    "b1",
                    "view",
                    "completed",
                    Some(json!("same")),
                )],
            ),
        ],
        json!({}),
    );
    let mirror = mirror_with_chat(chat);
    let mut projection = GraphProjection::new();
    projection.refresh_all(&mirror);
    let prop =
        |id: &str, key: &str| node(&projection, &tool_call_id(CHAT, id)).properties[key].clone();

    let same = prop("a1", "inputHash");
    let hash = same.as_str().expect("hash string");
    assert_eq!(hash.len(), 32);
    assert!(hash
        .chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
    assert_eq!(prop("a2", "inputHash"), same);
    assert_eq!(prop("b1", "inputHash"), same);
    assert_ne!(prop("a4", "inputHash"), same);
    assert_eq!(prop("a5", "inputHash"), Value::Null);
    // Content references hash their canonical JSON, independent of key order.
    assert!(prop("a6", "inputHash").is_string());
    assert_eq!(prop("a6", "inputHash"), prop("a7", "inputHash"));
    assert_ne!(prop("a6", "inputHash"), same);
    // The input itself is never projected.
    assert!(!node(&projection, &tool_call_id(CHAT, "a1"))
        .properties
        .contains_key("toolInput"));

    assert_eq!(prop("a1", "repeatCount"), json!(2));
    assert_eq!(prop("a2", "repeatCount"), json!(2));
    assert_eq!(prop("a1", "repeatIndex"), json!(1));
    assert_eq!(prop("a2", "repeatIndex"), json!(2));
    assert_eq!(prop("a5", "repeatIndex"), Value::Null);
    // Same input, different tool.
    assert_eq!(prop("a3", "repeatCount"), json!(1));
    assert_eq!(prop("a4", "repeatCount"), json!(1));
    assert_eq!(prop("a5", "repeatCount"), Value::Null);
    assert_eq!(prop("a6", "repeatCount"), json!(2));
    // Repeats are counted within a turn only.
    assert_eq!(prop("b1", "repeatCount"), json!(1));
    // No active turn: nothing running.
    assert_eq!(
        node(&projection, CHAT).properties["runningToolCallCount"],
        json!(0)
    );
}

#[test]
fn input_hash_is_stable() {
    // Pinned so a hashing change cannot silently break stored query state.
    assert_eq!(
        input_hash(&json!("npm test")).as_deref(),
        Some("16e0e1cfe25c4f2522c508bded47e82e")
    );
    assert_eq!(input_hash(&Value::Null), None);
}
