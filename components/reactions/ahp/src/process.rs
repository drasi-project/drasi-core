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

//! Per-diff processing: correlation, templating, and AHP dispatch.

use std::collections::{HashMap, HashSet};

use ahp::ahp_types::common::JsonObject;
use ahp::ahp_types::state::PendingMessageKind;
use anyhow::Context;
use handlebars::Handlebars;
use log::{debug, warn};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use drasi_lib::channels::{QueryResult, ResultDiff};
use drasi_lib::reactions::common::base::ReactionBase;
use drasi_lib::reactions::common::{QueryConfig, TemplateSpec};

use crate::activation::{length_prefixed, next_action, Action, Activation, Operation, ResultKey};
use crate::config::{AhpReactionConfig, FollowUpKind, OnDelete};
use crate::host::{AhpHost, FollowUpOutcome, OutboundMessage, CHAT_SCHEME, SESSION_SCHEME};

const STATE_KEY_PREFIX: &str = "activation";
const META_KEY: &str = "drasi";
pub(crate) const MAX_ACTIVATION_CACHE: usize = 10_000;
/// Attempts per diff before the recovery policy applies. Retries rely on
/// deterministic ids plus host-state checks; see the README for the cases
/// (e.g. consumed steering input) where a retry can redeliver.
const MAX_ATTEMPTS: u32 = 3;
const RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);

/// Build the Handlebars registry with the standard `json` helper.
pub fn build_handlebars() -> Handlebars<'static> {
    let mut handlebars = Handlebars::new();
    handlebars.register_helper(
        "json",
        Box::new(
            |h: &handlebars::Helper,
             _: &Handlebars,
             _: &handlebars::Context,
             _: &mut handlebars::RenderContext,
             out: &mut dyn handlebars::Output|
             -> handlebars::HelperResult {
                if let Some(value) = h.param(0) {
                    let rendered =
                        serde_json::to_string(value.value()).unwrap_or_else(|_| "null".to_string());
                    out.write(&rendered)?;
                }
                Ok(())
            },
        ),
    );
    handlebars
}

/// Before/after view of one result diff.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DiffPayload {
    pub operation: Operation,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub data: Option<Value>,
}

impl DiffPayload {
    pub fn from_result_diff(diff: &ResultDiff) -> Option<Self> {
        match diff {
            ResultDiff::Add { data, .. } => Some(Self {
                operation: Operation::Add,
                before: None,
                after: Some(data.clone()),
                data: None,
            }),
            ResultDiff::Delete { data, .. } => Some(Self {
                operation: Operation::Delete,
                before: Some(data.clone()),
                after: None,
                data: None,
            }),
            ResultDiff::Update {
                data,
                before,
                after,
                ..
            } => Some(Self {
                operation: Operation::Update,
                before: Some(before.clone()),
                after: Some(after.clone()),
                data: Some(data.clone()),
            }),
            ResultDiff::Aggregation { before, after, .. } => Some(Self {
                operation: if before.is_some() {
                    Operation::Update
                } else {
                    Operation::Add
                },
                before: before.clone(),
                after: Some(after.clone()),
                data: None,
            }),
            ResultDiff::Noop => None,
        }
    }
}

/// Stateful diff processor owned by the reaction's processing task.
pub(crate) struct Processor {
    pub reaction_id: String,
    pub base: ReactionBase,
    pub config: AhpReactionConfig,
    pub host: AhpHost,
    pub handlebars: Handlebars<'static>,
    /// Authoritative correlations when no state store is configured. Never
    /// evicted: dropping an entry would orphan live AHP work.
    pub live: HashMap<String, Activation>,
    /// Bounded read cache in front of a configured state store.
    pub cache: HashMap<String, Option<Activation>>,
    /// Work ids whose host side effect was acknowledged during the current
    /// diff but whose correlation has not been persisted yet. Lets an
    /// in-process retry persist without re-dispatching.
    pub confirmed: HashSet<String>,
}

impl Processor {
    /// Process every diff of `query_result`; an error leaves the checkpoint
    /// unadvanced (subject to the recovery policy).
    pub async fn process(&mut self, query_result: &QueryResult) -> anyhow::Result<()> {
        for (index, diff) in query_result.results.iter().enumerate() {
            let Some(payload) = DiffPayload::from_result_diff(diff) else {
                continue;
            };
            let diff_index = u32::try_from(index).unwrap_or(u32::MAX);
            self.confirmed.clear();
            let mut attempt = 1;
            loop {
                match self.process_diff(query_result, &payload, diff_index).await {
                    Ok(()) => {
                        self.confirmed.clear();
                        break;
                    }
                    Err(error) if attempt < MAX_ATTEMPTS => {
                        warn!(
                            "[{}] Attempt {attempt}/{MAX_ATTEMPTS} failed for query '{}' seq {}; retrying: {error:#}",
                            self.reaction_id, query_result.query_id, query_result.sequence
                        );
                        tokio::time::sleep(RETRY_BACKOFF * attempt).await;
                        attempt += 1;
                    }
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!(
                                "failed processing {} diff {diff_index} of query '{}' seq {}",
                                payload.operation.as_str(),
                                query_result.query_id,
                                query_result.sequence
                            )
                        })
                    }
                }
            }
        }
        Ok(())
    }

    async fn process_diff(
        &mut self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        diff_index: u32,
    ) -> anyhow::Result<()> {
        let result_key = match extract_result_key(payload, &self.config.result_key_fields) {
            Ok(key) => key,
            Err(error) => {
                warn!(
                    "[{}] Dropping {} diff of query '{}' seq {}: {error:#}",
                    self.reaction_id,
                    payload.operation.as_str(),
                    query_result.query_id,
                    query_result.sequence
                );
                return Ok(());
            }
        };
        let sequence = query_result.sequence;
        let state_key = format!(
            "{STATE_KEY_PREFIX}:{}",
            length_prefixed(&[&query_result.query_id, result_key.as_str()])
        );
        let activation = self.load(&state_key).await?;
        let work_id = work_id(
            &self.reaction_id,
            &query_result.query_id,
            &result_key,
            sequence,
            diff_index,
        );

        if let Some(field) = self.config.target_chat_field.clone() {
            let ids = DiffIds {
                result_key: &result_key,
                work_id: &work_id,
                state_key: &state_key,
                diff_index,
            };
            return self
                .process_target(query_result, payload, ids, &field, activation)
                .await;
        }

        let action = next_action(
            self.config.mode,
            payload.operation,
            activation.as_ref(),
            sequence,
            diff_index,
        );
        match action {
            Action::StartSession => {
                self.start_session(
                    query_result,
                    payload,
                    &result_key,
                    &work_id,
                    &state_key,
                    diff_index,
                )
                .await?;
            }
            Action::RunAutomation => {
                let automation = self
                    .config
                    .automation
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("`automation` is not configured"))?;
                let mut meta = JsonObject::new();
                meta.insert(
                    META_KEY.to_string(),
                    change_envelope(query_result, payload, &result_key),
                );
                let run = self
                    .host
                    .run_automation(&automation, &work_id, meta)
                    .await?;
                self.save(
                    &state_key,
                    Some(Activation::Automation {
                        run,
                        sequence,
                        diff_index,
                    }),
                )
                .await?;
            }
            Action::FollowUp { session, chat } => {
                let message = self.render_message(query_result, payload, &result_key, &work_id);
                let kind = pending_kind(self.config.effective_follow_up_kind());
                let outcome = if self.confirmed.contains(&work_id) {
                    FollowUpOutcome::Sent
                } else {
                    self.host
                        .set_pending_message(&chat, &work_id, kind, message)
                        .await?
                };
                if outcome != FollowUpOutcome::Sent {
                    debug!(
                        "[{}] Follow-up '{work_id}' on '{chat}': {outcome:?}",
                        self.reaction_id
                    );
                }
                if outcome != FollowUpOutcome::ChatGone {
                    self.confirmed.insert(work_id.clone());
                    let updated = Activation::Session {
                        session,
                        chat,
                        sequence,
                        diff_index,
                    };
                    self.save(&state_key, Some(updated)).await?;
                } else {
                    debug!(
                        "[{}] AHP chat '{chat}' is gone; starting a new session for '{result_key}'",
                        self.reaction_id
                    );
                    self.start_session(
                        query_result,
                        payload,
                        &result_key,
                        &work_id,
                        &state_key,
                        diff_index,
                    )
                    .await?;
                }
            }
            Action::Close(existing) => {
                self.close(query_result, payload, &result_key, &work_id, existing)
                    .await?;
                self.save(&state_key, None).await?;
            }
            Action::Drop { reason } => {
                debug!(
                    "[{}] Dropping {} diff for query '{}' key '{result_key}': {reason}",
                    self.reaction_id,
                    payload.operation.as_str(),
                    query_result.query_id
                );
            }
        }
        Ok(())
    }

    async fn start_session(
        &mut self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
        work_id: &str,
        state_key: &str,
        diff_index: u32,
    ) -> anyhow::Result<()> {
        let session_uri = format!("ahp-session:/{work_id}");
        let title = self.render_title(query_result, payload, result_key);
        let chat = self.host.create_session(&session_uri).await?;
        let message = self.render_message(query_result, payload, result_key, work_id);
        self.host.start_turn(&chat, work_id, message).await?;
        if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
            self.host.set_title(&session_uri, title).await;
        }
        self.save(
            state_key,
            Some(Activation::Session {
                session: session_uri,
                chat,
                sequence: query_result.sequence,
                diff_index,
            }),
        )
        .await
    }

    async fn close(
        &mut self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
        work_id: &str,
        existing: Activation,
    ) -> anyhow::Result<()> {
        let on_delete = self.config.effective_on_delete();
        match existing {
            Activation::Session { session, chat, .. } => {
                if on_delete != OnDelete::None {
                    let owner = correlation_prefix(work_id);
                    self.host
                        .clear_reaction_work(&chat, owner, Some(work_id))
                        .await?;
                }
                if on_delete != OnDelete::Dispose && !self.confirmed.contains(work_id) {
                    if let Some(message) =
                        self.render_template_only(query_result, payload, result_key, work_id)
                    {
                        self.host
                            .set_pending_message(
                                &chat,
                                work_id,
                                PendingMessageKind::Queued,
                                message,
                            )
                            .await?;
                        self.confirmed.insert(work_id.to_string());
                    }
                }
                match on_delete {
                    OnDelete::Archive => self.host.archive_session(&session).await?,
                    OnDelete::Dispose => self.host.dispose_session(&session).await?,
                    OnDelete::None | OnDelete::Cancel => {}
                }
            }
            Activation::Automation { run, .. } => {
                if on_delete != OnDelete::None {
                    self.host.cancel_run(&run).await?;
                }
            }
            // Left behind by an earlier `targetChatField` configuration; the
            // reaction does not own that chat, so the correlation is only
            // forgotten.
            Activation::Target { .. } => {}
        }
        Ok(())
    }

    /// `targetChatField` processing: message the existing chat named by the
    /// row instead of creating a session. Rows without a usable target, or
    /// whose chat or session does not exist, are logged and skipped.
    async fn process_target(
        &mut self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        ids: DiffIds<'_>,
        field: &str,
        activation: Option<Activation>,
    ) -> anyhow::Result<()> {
        let DiffIds {
            result_key,
            work_id,
            state_key,
            diff_index,
        } = ids;
        let sequence = query_result.sequence;
        let operation = payload.operation.as_str();
        if activation
            .as_ref()
            .is_some_and(|a| a.already_applied(sequence, diff_index))
        {
            debug!(
                "[{}] Dropping {operation} diff for query '{}' key '{result_key}': diff already applied",
                self.reaction_id, query_result.query_id
            );
            return Ok(());
        }
        let uri = match target_uri(payload, field) {
            Ok(uri) => uri,
            Err(error) => {
                warn!(
                    "[{}] Skipping {operation} diff of query '{}' key '{result_key}': {error:#}",
                    self.reaction_id, query_result.query_id
                );
                return Ok(());
            }
        };
        let Some(target) = self.host.resolve_target(&uri).await? else {
            warn!(
                "[{}] Skipping {operation} diff of query '{}' key '{result_key}': target '{uri}' was not found or has no chat",
                self.reaction_id, query_result.query_id
            );
            if payload.operation == Operation::Delete {
                self.save(state_key, None).await?;
            }
            return Ok(());
        };

        match payload.operation {
            Operation::Add | Operation::Update => {
                let message = if payload.operation == Operation::Add {
                    Some(self.render_message(query_result, payload, result_key, work_id))
                } else {
                    self.render_template_only(query_result, payload, result_key, work_id)
                };
                match message {
                    Some(message) => {
                        if !self
                            .deliver_to_target(&target.chat, work_id, message)
                            .await?
                        {
                            return Ok(());
                        }
                    }
                    None => debug!(
                        "[{}] No `updated` template for query '{}'; nothing sent to '{}'",
                        self.reaction_id, query_result.query_id, target.chat
                    ),
                }
                self.save(
                    state_key,
                    Some(Activation::Target {
                        chat: target.chat,
                        session: target.session,
                        sequence,
                        diff_index,
                    }),
                )
                .await
            }
            Operation::Delete => {
                let on_delete = self.config.effective_on_delete();
                if on_delete != OnDelete::None {
                    let owner = correlation_prefix(work_id);
                    self.host
                        .clear_reaction_work(&target.chat, owner, Some(work_id))
                        .await?;
                }
                if on_delete != OnDelete::Dispose {
                    if let Some(message) =
                        self.render_template_only(query_result, payload, result_key, work_id)
                    {
                        self.deliver_to_target(&target.chat, work_id, message)
                            .await?;
                    }
                }
                match (on_delete, &target.session) {
                    (OnDelete::Archive, Some(session)) => {
                        self.host.archive_session(session).await?
                    }
                    (OnDelete::Dispose, Some(session)) => {
                        self.host.dispose_session(session).await?
                    }
                    (OnDelete::Archive | OnDelete::Dispose, None) => warn!(
                        "[{}] `onDelete: {on_delete:?}` needs a session URI in `{field}`; chat '{}' left as is",
                        self.reaction_id, target.chat
                    ),
                    (OnDelete::None | OnDelete::Cancel, _) => {}
                }
                self.save(state_key, None).await
            }
        }
    }

    /// Deliver `message` to a target chat once per work id. Returns `false`
    /// (after logging) when the chat no longer exists.
    async fn deliver_to_target(
        &mut self,
        chat: &str,
        work_id: &str,
        message: OutboundMessage,
    ) -> anyhow::Result<bool> {
        if self.confirmed.contains(work_id) {
            return Ok(true);
        }
        let kind = pending_kind(self.config.effective_follow_up_kind());
        let outcome = self.host.deliver(chat, work_id, kind, message).await?;
        if outcome == FollowUpOutcome::ChatGone {
            warn!(
                "[{}] Target chat '{chat}' was not found; skipping '{work_id}'",
                self.reaction_id
            );
            return Ok(false);
        }
        if outcome != FollowUpOutcome::Sent {
            debug!(
                "[{}] Message '{work_id}' on '{chat}': {outcome:?}",
                self.reaction_id
            );
        }
        self.confirmed.insert(work_id.to_string());
        Ok(true)
    }

    fn template_spec(&self, query_id: &str, operation: Operation) -> Option<&TemplateSpec> {
        let config = resolve_query_config(
            query_id,
            &self.config.routes,
            self.config.default_template.as_ref(),
        )?;
        match operation {
            Operation::Add => config.added.as_ref(),
            Operation::Update => config.updated.as_ref(),
            Operation::Delete => config.deleted.as_ref(),
        }
    }

    /// Render the configured template for `payload`, falling back to the
    /// default text on a missing template or render failure.
    fn render_message(
        &self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
        work_id: &str,
    ) -> OutboundMessage {
        let text = self
            .render_configured(query_result, payload, result_key)
            .unwrap_or_else(|| default_text(query_result, payload, result_key));
        self.outbound(query_result, payload, result_key, work_id, text)
    }

    /// Render only an explicitly configured template (used for `deleted`).
    fn render_template_only(
        &self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
        work_id: &str,
    ) -> Option<OutboundMessage> {
        let text = self.render_configured(query_result, payload, result_key)?;
        Some(self.outbound(query_result, payload, result_key, work_id, text))
    }

    fn render_configured(
        &self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
    ) -> Option<String> {
        let spec = self.template_spec(&query_result.query_id, payload.operation)?;
        if spec.template.trim().is_empty() {
            return None;
        }
        let context = template_context(query_result, payload, result_key);
        match self.handlebars.render_template(&spec.template, &context) {
            Ok(text) if !text.trim().is_empty() => Some(text),
            Ok(_) => None,
            Err(error) => {
                warn!(
                    "[{}] Message template render failed for query '{}'; using default text: {error}",
                    self.reaction_id, query_result.query_id
                );
                None
            }
        }
    }

    fn render_title(
        &self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
    ) -> Option<String> {
        let template = self.config.title_template.as_ref()?;
        let context = template_context(query_result, payload, result_key);
        match self.handlebars.render_template(template, &context) {
            Ok(title) => Some(title),
            Err(error) => {
                warn!(
                    "[{}] Title template render failed; leaving host default title: {error}",
                    self.reaction_id
                );
                None
            }
        }
    }

    fn outbound(
        &self,
        query_result: &QueryResult,
        payload: &DiffPayload,
        result_key: &ResultKey,
        work_id: &str,
        text: String,
    ) -> OutboundMessage {
        let mut envelope = change_envelope(query_result, payload, result_key);
        envelope["workId"] = json!(work_id);
        let mut meta = JsonObject::new();
        meta.insert(META_KEY.to_string(), envelope);
        OutboundMessage { text, meta }
    }

    async fn load(&mut self, state_key: &str) -> anyhow::Result<Option<Activation>> {
        let Some(store) = self.base.state_store().await else {
            return Ok(self.live.get(state_key).cloned());
        };
        if let Some(cached) = self.cache.get(state_key) {
            return Ok(cached.clone());
        }
        let activation = match store
            .get(&self.base.id, state_key)
            .await
            .map_err(|e| anyhow::anyhow!("state store read failed for '{state_key}': {e}"))?
        {
            Some(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .with_context(|| format!("failed decoding activation state '{state_key}'"))?,
            ),
            None => None,
        };
        self.cache_insert(state_key, activation.clone());
        Ok(activation)
    }

    async fn save(
        &mut self,
        state_key: &str,
        activation: Option<Activation>,
    ) -> anyhow::Result<()> {
        let Some(store) = self.base.state_store().await else {
            match activation {
                Some(value) => self.live.insert(state_key.to_string(), value),
                None => self.live.remove(state_key),
            };
            return Ok(());
        };
        match &activation {
            Some(value) => {
                let bytes = serde_json::to_vec(value).context("failed encoding activation")?;
                store
                    .set(&self.base.id, state_key, bytes)
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("state store write failed for '{state_key}': {e}")
                    })?;
            }
            None => {
                store.delete(&self.base.id, state_key).await.map_err(|e| {
                    anyhow::anyhow!("state store delete failed for '{state_key}': {e}")
                })?;
            }
        }
        self.cache_insert(state_key, activation);
        Ok(())
    }

    /// Bounded cache in front of the state store; safe to drop because every
    /// entry can be re-read from the store.
    fn cache_insert(&mut self, state_key: &str, activation: Option<Activation>) {
        if self.cache.len() >= MAX_ACTIVATION_CACHE && !self.cache.contains_key(state_key) {
            self.cache.clear();
        }
        self.cache.insert(state_key.to_string(), activation);
    }
}

/// Identifiers derived for one diff.
#[derive(Clone, Copy)]
struct DiffIds<'a> {
    result_key: &'a ResultKey,
    work_id: &'a str,
    state_key: &'a str,
    diff_index: u32,
}

fn pending_kind(kind: FollowUpKind) -> PendingMessageKind {
    match kind {
        FollowUpKind::Queued => PendingMessageKind::Queued,
        FollowUpKind::Steering => PendingMessageKind::Steering,
    }
}

/// The row a diff describes: `before` for `DELETE`, `after` otherwise.
fn diff_row(payload: &DiffPayload) -> Option<&Value> {
    match payload.operation {
        Operation::Delete => payload.before.as_ref(),
        Operation::Add | Operation::Update => payload.after.as_ref(),
    }
}

/// Resolve a dotted field path within `row`.
fn lookup_path<'a>(row: &'a Value, field: &str) -> Option<&'a Value> {
    field
        .split('.')
        .try_fold(row, |value, segment| value.get(segment))
}

/// The chat or session URI named by `field` in the diff's row.
pub(crate) fn target_uri(payload: &DiffPayload, field: &str) -> anyhow::Result<String> {
    let row =
        diff_row(payload).ok_or_else(|| anyhow::anyhow!("diff has no row to read `{field}`"))?;
    let uri = match lookup_path(row, field) {
        Some(Value::String(uri)) => uri.trim(),
        Some(Value::Null) | None => anyhow::bail!("missing target chat field '{field}'"),
        Some(other) => anyhow::bail!("target chat field '{field}' is not a string: {other}"),
    };
    if !uri.starts_with(CHAT_SCHEME) && !uri.starts_with(SESSION_SCHEME) {
        anyhow::bail!(
            "target chat field '{field}' must hold an `{CHAT_SCHEME}` or `{SESSION_SCHEME}` URI, got '{uri}'"
        );
    }
    Ok(uri.to_string())
}

/// Prefix shared by every work id of one correlation (`drasi-<hash>-`).
pub(crate) fn correlation_prefix(work_id: &str) -> &str {
    match work_id.match_indices('-').nth(1) {
        Some((index, _)) => &work_id[..=index],
        None => work_id,
    }
}
/// Route lookup: exact query id → last dotted segment → default template.
pub(crate) fn resolve_query_config<'a>(
    query_id: &str,
    routes: &'a HashMap<String, QueryConfig>,
    default_template: Option<&'a QueryConfig>,
) -> Option<&'a QueryConfig> {
    routes
        .get(query_id)
        .or_else(|| {
            query_id
                .contains('.')
                .then(|| query_id.rsplit('.').next())
                .flatten()
                .and_then(|name| routes.get(name))
        })
        .or(default_template)
}

/// Deterministic, URI-safe identifier for the work triggered by one diff.
pub(crate) fn work_id(
    reaction_id: &str,
    query_id: &str,
    result_key: &ResultKey,
    sequence: u64,
    diff_index: u32,
) -> String {
    let identity = length_prefixed(&[reaction_id, query_id, result_key.as_str()]);
    let digest = Sha256::digest(identity.as_bytes());
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("drasi-{hex}-{sequence}-{diff_index}")
}

pub(crate) fn extract_result_key(
    payload: &DiffPayload,
    fields: &[String],
) -> anyhow::Result<ResultKey> {
    let source = diff_row(payload)
        .ok_or_else(|| anyhow::anyhow!("diff has no row to read result key fields from"))?;

    let lookup = |field: &str| -> anyhow::Result<String> {
        let value = lookup_path(source, field)
            .ok_or_else(|| anyhow::anyhow!("missing result key field '{field}'"))?;
        Ok(match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    };

    if let [field] = fields {
        return lookup(field).map(ResultKey);
    }
    let mut parts = Vec::with_capacity(fields.len());
    for field in fields {
        let value = lookup(field)?;
        parts.push(format!(
            "{}={}",
            urlencoding::encode(field),
            urlencoding::encode(&value)
        ));
    }
    Ok(ResultKey(parts.join("&")))
}

/// Standard template context (README §11) plus `result_key` and `sequence`.
pub(crate) fn template_context(
    query_result: &QueryResult,
    payload: &DiffPayload,
    result_key: &ResultKey,
) -> Value {
    let query_name = query_result
        .query_id
        .rsplit('.')
        .next()
        .unwrap_or(&query_result.query_id);
    json!({
        "query_id": query_result.query_id,
        "query_name": query_name,
        "operation": payload.operation.as_str(),
        "timestamp": query_result.timestamp.timestamp_millis(),
        "sequence": query_result.sequence,
        "result_key": result_key.as_str(),
        "metadata": query_result.metadata,
        "before": payload.before,
        "after": payload.after,
        "data": payload.data,
    })
}

/// Canonical change envelope (README §10) carried in `Message._meta.drasi`.
pub(crate) fn change_envelope(
    query_result: &QueryResult,
    payload: &DiffPayload,
    result_key: &ResultKey,
) -> Value {
    let mut root = Map::new();
    root.insert("queryId".into(), json!(query_result.query_id));
    root.insert("sequenceId".into(), json!(query_result.sequence));
    root.insert(
        "timestamp".into(),
        json!(query_result.timestamp.timestamp_millis()),
    );
    root.insert("operation".into(), json!(payload.operation.as_str()));
    root.insert("resultKey".into(), json!(result_key.as_str()));
    if let Some(before) = &payload.before {
        root.insert("before".into(), before.clone());
    }
    if let Some(after) = &payload.after {
        root.insert("after".into(), after.clone());
    }
    if !query_result.metadata.is_empty() {
        root.insert(
            "metadata".into(),
            Value::Object(query_result.metadata.clone().into_iter().collect()),
        );
    }
    Value::Object(root)
}

fn default_text(
    query_result: &QueryResult,
    payload: &DiffPayload,
    result_key: &ResultKey,
) -> String {
    let pretty = |v: &Option<Value>| {
        v.as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .unwrap_or_else(|| "null".to_string())
    };
    match payload.operation {
        Operation::Add => format!(
            "Drasi continuous query `{}` has a new result `{result_key}`:\n\n```json\n{}\n```",
            query_result.query_id,
            pretty(&payload.after)
        ),
        Operation::Update => format!(
            "Drasi continuous query `{}` updated result `{result_key}`.\n\nBefore:\n```json\n{}\n```\n\nAfter:\n```json\n{}\n```",
            query_result.query_id,
            pretty(&payload.before),
            pretty(&payload.after)
        ),
        Operation::Delete => format!(
            "Drasi continuous query `{}` no longer contains result `{result_key}`.",
            query_result.query_id
        ),
    }
}

/// Settings derived for the host connection from `config`.
pub(crate) fn host_settings(
    reaction_id: &str,
    config: &AhpReactionConfig,
) -> crate::host::HostSettings {
    crate::host::HostSettings {
        endpoint: config.endpoint.trim().to_string(),
        socket_path: config
            .socket_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string),
        token: config.token.clone(),
        resource_tokens: config
            .auth_resource
            .iter()
            .zip(config.token.iter())
            .map(|(resource, token)| (resource.clone(), token.clone()))
            .chain(
                config
                    .resource_tokens
                    .iter()
                    .map(|t| (t.resource.clone(), t.token.clone())),
            )
            .collect(),
        client_id: config
            .client_id
            .clone()
            .unwrap_or_else(|| format!("drasi-reaction-{reaction_id}")),
        timeout: std::time::Duration::from_millis(config.timeout_ms),
        ready_timeout: std::time::Duration::from_millis(config.session_ready_timeout_ms),
        provider: config.provider.clone(),
        working_directories: config.working_directories.clone(),
        session_config: config.session_config.clone(),
    }
}
