// Copyright 2025 The Drasi Authors.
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

//! The persistent outbox of an output, for reaction recovery.
//!
//! The outbox is a bounded ring buffer of serialized results, keyed by output
//! partition and sequence number. Reactions read it on restart to replay
//! results they missed while stopped. The trait works on serialized bytes so
//! storage backends (RocksDB, Garnet) do not depend on `drasi-lib`.
//!
//! ## Key semantics
//!
//! - **append**: Store a result at a given sequence. Does not evict.
//! - **read_from**: Return all entries with sequence > `after_sequence`, in order.
//! - **append_and_trim**: Append then evict below `retain_from`. Durable output
//!   uses this so the ring cannot grow without a matching trim.
//! - **trim_before**: Delete entries with sequence `< retain_from`.
//! - **trim_to_capacity**: Count-based eviction for the default `trim_before`
//!   and for tests. Not used on the durable output path.

use async_trait::async_trait;
use std::num::NonZeroUsize;

use super::{IndexError, OutputPartition};

/// Bounds one read's record count and stored payload bytes. A first record larger
/// than the byte limit is returned alone so paging always makes progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboxPageLimits {
    /// The most records in one page.
    pub max_records: NonZeroUsize,
    /// The most stored payload bytes in one page, except a lone first record.
    pub max_bytes: NonZeroUsize,
}

impl OutboxPageLimits {
    /// Returns whether a page holding `records` records of `bytes` bytes can take
    /// one more record of `next_bytes` bytes.
    pub fn admits(&self, records: usize, bytes: usize, next_bytes: usize) -> bool {
        records < self.max_records.get()
            && (records == 0
                || (bytes <= self.max_bytes.get() && next_bytes <= self.max_bytes.get() - bytes))
    }

    /// Checks that a page read from storage respects these limits.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::CorruptedData`] when it does not.
    pub fn validate_page(&self, entries: &[(u64, Vec<u8>)]) -> Result<(), IndexError> {
        let mut bytes = 0;
        for (records, (_, value)) in entries.iter().enumerate() {
            if !self.admits(records, bytes, value.len()) {
                return Err(IndexError::CorruptedData);
            }
            bytes += value.len();
        }
        Ok(())
    }
}

/// Persistent outbox storage for query result replay.
///
/// Implementations store serialized result bytes keyed by output partition and
/// sequence.
/// The `lib` layer handles serialization/deserialization.
#[async_trait]
pub trait OutboxWriter: Send + Sync {
    /// Appends a serialized query result entry.
    ///
    /// If the outbox already contains an entry at this sequence, it is overwritten.
    /// This does not evict older entries. Durable output uses
    /// [`append_and_trim`](Self::append_and_trim) so the ring stays bounded.
    async fn append(
        &self,
        output: &OutputPartition,
        sequence: u64,
        data: &[u8],
    ) -> Result<(), IndexError>;

    /// Reads all entries with sequence strictly greater than `after_sequence`.
    ///
    /// Returns entries in ascending sequence order as `(sequence, data)` pairs.
    /// Returns an empty vec if no entries exist after the given sequence.
    async fn read_from(
        &self,
        output: &OutputPartition,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError>;

    /// Reads a bounded prefix of the entries strictly after `after_sequence`.
    /// Empty means EOF, not an unsupported operation or a record that does not fit.
    /// Callers needing a consistent multi-page view must exclude concurrent writers.
    /// Implementations must not materialize all history and truncate afterwards.
    async fn read_page(
        &self,
        _output: &OutputPartition,
        _after_sequence: u64,
        _limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        Err(IndexError::NotSupported)
    }

    /// Reads the highest sequence number stored for this query.
    ///
    /// Returns `None` if the outbox is empty for this query.
    async fn read_latest_sequence(
        &self,
        output: &OutputPartition,
    ) -> Result<Option<u64>, IndexError>;

    /// Deletes all outbox entries for a query.
    ///
    /// Used during `AutoReset` recovery and reaction deprovisioning.
    async fn clear(&self, output: &OutputPartition) -> Result<(), IndexError>;

    /// Appends `data` at `sequence`, then deletes entries below `retain_from`.
    ///
    /// Durable output uses this so append cannot commit without the matching
    /// eviction. The default calls [`append`](Self::append) then
    /// [`trim_before`](Self::trim_before).
    async fn append_and_trim(
        &self,
        output: &OutputPartition,
        sequence: u64,
        data: &[u8],
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        self.append(output, sequence, data).await?;
        self.trim_before(output, retain_from).await
    }

    /// Deletes outbox entries with sequence strictly less than `retain_from`.
    ///
    /// Returns the number of entries removed. When a session is active,
    /// deletes are staged in that session so they commit atomically with a
    /// preceding [`append`](Self::append).
    ///
    /// The default implementation keeps entries with sequence `>= retain_from`
    /// by counting them via [`read_from`](Self::read_from) and calling
    /// [`trim_to_capacity`](Self::trim_to_capacity). It is not session-atomic.
    /// Backends that join an outer transaction must override this.
    async fn trim_before(
        &self,
        output: &OutputPartition,
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        let after = retain_from.saturating_sub(1);
        let keep = self.read_from(output, after).await?.len();
        self.trim_to_capacity(output, keep).await
    }

    /// Trims the outbox to at most `capacity` entries, removing the oldest.
    ///
    /// Count-based eviction for the default [`trim_before`](Self::trim_before)
    /// and for tests. Durable output uses sequence-based
    /// [`append_and_trim`](Self::append_and_trim) instead.
    ///
    /// Returns the number of entries removed. If the outbox has ≤ `capacity`
    /// entries, this is a no-op returning 0. When a session is active, deletes
    /// are staged in that session.
    async fn trim_to_capacity(
        &self,
        output: &OutputPartition,
        capacity: usize,
    ) -> Result<usize, IndexError>;
}
