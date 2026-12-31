// Copyright 2024 The Drasi Authors.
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

use std::{collections::HashSet, sync::Arc};

use async_trait::async_trait;
use drasi_core::{interface::StorageScope, ComponentId};
use drasi_core::{
    interface::{FutureElementRef, FutureQueue, IndexError, PushType},
    models::{ElementReference, ElementTimestamp},
};
use prost::Message;
use redis::{aio::MultiplexedConnection, AsyncCommands, ToRedisArgs};

use crate::{
    session_state::{BufferReadResult, GarnetSessionState},
    storage_models::{StoredFutureElementRef, StoredFutureElementRefWithContext},
};

/// Redis key structure (hash-tagged for cluster compatibility):
///
/// fqi:{<storage_key>} -> {full future_ref}  (sorted set by due_time)
/// fqi:{<storage_key>}:{position_in_query}:{group_signature} -> {future_ref}  (set)
pub struct GarnetFutureQueue {
    storage_key: Arc<str>,
    connection: MultiplexedConnection,
    session_state: Arc<GarnetSessionState>,
}

impl GarnetFutureQueue {
    /// Creates a new GarnetFutureQueue from a shared connection.
    pub fn new(
        scope: &StorageScope,
        component_id: &ComponentId,
        connection: MultiplexedConnection,
        session_state: Arc<GarnetSessionState>,
    ) -> Self {
        let storage_key: Arc<str> = scope.component_key(component_id).into();
        Self {
            storage_key,
            connection,
            session_state,
        }
    }

    fn queue_key(&self) -> String {
        format!("fqi:{{{}}}", self.storage_key)
    }

    fn get_index_key(&self, position_in_query: usize, group_signature: u64) -> String {
        format!(
            "fqi:{{{}}}:{}:{}",
            self.storage_key, position_in_query, group_signature
        )
    }

    /// Whether the open session has left an entry in this group.
    async fn group_has_entries(&self, index_key: &str) -> Result<bool, IndexError> {
        let deltas = self
            .session_state
            .with_active_buffer_required(|buffer| buffer.set_get_deltas(index_key))?;
        let removed = match deltas {
            BufferReadResult::Found(deltas) if !deltas.added.is_empty() => return Ok(true),
            BufferReadResult::Found(deltas) if deltas.full_replace => return Ok(false),
            BufferReadResult::KeyDeleted => return Ok(false),
            BufferReadResult::Found(deltas) => deltas.removed,
            BufferReadResult::NotInBuffer => HashSet::new(),
        };
        let mut con = self.connection.clone();
        if removed.is_empty() {
            return con.exists(index_key).await.map_err(crate::failure::redis);
        }
        let committed: Vec<Vec<u8>> = con
            .smembers(index_key)
            .await
            .map_err(crate::failure::redis)?;
        Ok(committed.iter().any(|member| !removed.contains(member)))
    }

    /// The member of the queue with the earliest due time, as the open session has left
    /// the queue. With no session open, as it was committed.
    async fn head(&self) -> Result<Option<Vec<u8>>, IndexError> {
        let queue_key = self.queue_key();
        let deltas = self
            .session_state
            .with_active_buffer(|buffer| buffer.zset_get_deltas(&queue_key))?;
        let (added, removed, is_replaced) = match deltas {
            Some(BufferReadResult::Found(deltas)) => {
                (deltas.added, deltas.removed, deltas.full_replace)
            }
            Some(BufferReadResult::KeyDeleted) => return Ok(None),
            Some(BufferReadResult::NotInBuffer) | None => Default::default(),
        };

        let committed: Vec<(Vec<u8>, f64)> = if is_replaced {
            Vec::new()
        } else {
            // A removed member hides one committed member at most, so among this many
            // is the first one that is left.
            let most = isize::try_from(removed.len() + 1).unwrap_or(isize::MAX);
            let mut con = self.connection.clone();
            con.zrangebyscore_limit_withscores(&queue_key, 0, "+inf", 0, most)
                .await
                .map_err(crate::failure::redis)?
        };
        let committed = committed
            .into_iter()
            .find(|(member, _)| !removed.contains(member));
        let first = committed
            .into_iter()
            .chain(added)
            .min_by(|(_, a), (_, b)| a.total_cmp(b));
        Ok(first.map(|(member, _)| member))
    }
}

#[async_trait]
impl FutureQueue for GarnetFutureQueue {
    async fn push(
        &self,
        push_type: PushType,
        position_in_query: usize,
        group_signature: u64,
        element_ref: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        let future_ref = StoredFutureElementRef {
            element_ref: element_ref.into(),
            original_time,
            due_time,
        };

        let index_key = self.get_index_key(position_in_query, group_signature);
        let queue_key = self.queue_key();

        let should_push = match push_type {
            PushType::Always => true,
            PushType::IfNotExists => !self.group_has_entries(&index_key).await?,
            PushType::Overwrite => {
                self.remove(position_in_query, group_signature).await?;
                true
            }
        };

        if should_push {
            let future_ref_bytes = (&future_ref).to_redis_args();
            let context_ref = StoredFutureElementRefWithContext {
                future_ref,
                position_in_query: position_in_query as u32,
                group_signature,
            };
            let context_ref_bytes = context_ref.to_redis_args();

            let mut guard = self.session_state.lock()?;
            let buffer = guard.as_mut().ok_or_else(|| {
                crate::failure::permanent(std::io::Error::other(
                    "write operation requires an active session",
                ))
            })?;

            // Serialize the members for buffer storage
            let ref_bytes_flat = future_ref_bytes.into_iter().next().ok_or_else(|| {
                crate::failure::permanent(std::io::Error::other("empty redis args"))
            })?;
            let ctx_bytes_flat = context_ref_bytes.into_iter().next().ok_or_else(|| {
                crate::failure::permanent(std::io::Error::other("empty redis args"))
            })?;
            buffer.set_add(index_key, ref_bytes_flat);
            buffer.zset_add(queue_key, ctx_bytes_flat, due_time as f64);
        }

        Ok(should_push)
    }

    async fn remove(
        &self,
        position_in_query: usize,
        group_signature: u64,
    ) -> Result<(), IndexError> {
        let index_key = self.get_index_key(position_in_query, group_signature);
        let queue_key = self.queue_key();

        // Phase 1: Check buffer state (sync block — guard dropped before any await)
        enum NeedRedis {
            Yes,
            No(Vec<StoredFutureElementRef>),
        }
        let need_redis = {
            let guard = self.session_state.lock()?;
            let buffer = guard.as_ref().ok_or_else(|| {
                crate::failure::permanent(std::io::Error::other(
                    "write operation requires an active session",
                ))
            })?;
            match buffer.set_get_deltas(&index_key) {
                BufferReadResult::Found(deltas) if deltas.full_replace => {
                    // Only buffer additions — no Redis needed
                    let mut members = Vec::new();
                    for added_bytes in &deltas.added {
                        let member = StoredFutureElementRef::decode(added_bytes.as_slice())
                            .map_err(crate::failure::permanent)?;
                        members.push(member);
                    }
                    NeedRedis::No(members)
                }
                BufferReadResult::Found(_) | BufferReadResult::NotInBuffer => NeedRedis::Yes,
                BufferReadResult::KeyDeleted => NeedRedis::No(Vec::new()),
            }
        }; // guard dropped here

        // Phase 2: Optionally fetch from Redis
        let redis_members: Vec<StoredFutureElementRef> = match &need_redis {
            NeedRedis::Yes => {
                let mut con = self.connection.clone();
                match con.smembers(&index_key).await {
                    Ok(v) => v,
                    Err(e) => return Err(crate::failure::redis(e)),
                }
            }
            NeedRedis::No(_) => Vec::new(),
        };

        // Phase 3: Re-lock, merge, and buffer removals
        let mut guard = self.session_state.lock()?;
        let buffer = guard.as_mut().ok_or_else(|| {
            crate::failure::permanent(std::io::Error::other(
                "write operation requires an active session",
            ))
        })?;

        let all_members: Vec<StoredFutureElementRef> = match need_redis {
            NeedRedis::No(members) => members,
            NeedRedis::Yes => {
                let mut members = Vec::new();
                match buffer.set_get_deltas(&index_key) {
                    BufferReadResult::Found(deltas) => {
                        for m in redis_members {
                            let m_bytes = (&m).to_redis_args();
                            let mb = m_bytes.into_iter().next().ok_or_else(|| {
                                crate::failure::permanent(std::io::Error::other("empty redis args"))
                            })?;
                            if !deltas.removed.contains(&mb) {
                                members.push(m);
                            }
                        }
                        for added_bytes in &deltas.added {
                            let member = StoredFutureElementRef::decode(added_bytes.as_slice())
                                .map_err(crate::failure::permanent)?;
                            members.push(member);
                        }
                    }
                    BufferReadResult::KeyDeleted => {}
                    BufferReadResult::NotInBuffer => {
                        members = redis_members;
                    }
                }
                members
            }
        };

        // Remove each member from the queue sorted set
        for m in all_members {
            let ctx = StoredFutureElementRefWithContext {
                future_ref: m,
                position_in_query: position_in_query as u32,
                group_signature,
            };
            let ctx_bytes = ctx.to_redis_args();
            let bytes = ctx_bytes.into_iter().next().ok_or_else(|| {
                crate::failure::permanent(std::io::Error::other("empty redis args"))
            })?;
            buffer.zset_remove(queue_key.clone(), bytes);
        }

        // Delete the index key
        buffer.del(index_key);

        Ok(())
    }

    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        self.session_state.with_active_buffer_required(|_| ())?;
        let Some(member) = self.head().await? else {
            return Ok(None);
        };
        let head = StoredFutureElementRefWithContext::decode(member.as_slice())
            .map_err(crate::failure::permanent)?;
        let index_key = self.get_index_key(head.position_in_query as usize, head.group_signature);
        let future_ref = head.future_ref.encode_to_vec();
        self.session_state.with_active_buffer_required(|buffer| {
            buffer.zset_remove(self.queue_key(), member);
            buffer.set_remove(index_key, future_ref);
        })?;
        Ok(Some((&head).into()))
    }

    async fn peek_due_time(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        let Some(member) = self.head().await? else {
            return Ok(None);
        };
        let head = StoredFutureElementRefWithContext::decode(member.as_slice())
            .map_err(crate::failure::permanent)?;
        Ok(Some(head.future_ref.due_time))
    }

    async fn clear(&self) -> Result<(), IndexError> {
        // The key of the queue is where the keys of its groups begin.
        self.session_state.clear(&self.queue_key()).await
    }
}

#[cfg(test)]
mod tests;
