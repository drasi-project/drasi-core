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

#![allow(unexpected_cfgs)]

//! Azure Cosmos DB (NoSQL API) Index Backend for Drasi.
//!
//! Stores all index state for each query inside a single logical partition
//! (`/pk` = `query_id`) of an Azure Cosmos DB container, enabling single-partition
//! queries and atomic `TransactionalBatch` commits across elements, archive,
//! results, future queue, checkpoints, outbox, and live results.
//!
//! # Usage
//!
//! ```ignore
//! use drasi_index_cosmosdb::CosmosDbIndexProvider;
//! use drasi_lib::DrasiLib;
//! use std::sync::Arc;
//!
//! let provider = CosmosDbIndexProvider::with_connection_string(
//!     "AccountEndpoint=https://<account>.documents.azure.com:443/;AccountKey=<key>;",
//!     "drasi",
//!     "indexes",
//! )
//! .with_enable_archive(true);
//!
//! let drasi = DrasiLib::builder()
//!     .with_index_provider("cosmosdb", Arc::new(provider))
//!     .build()
//!     .await?;
//! ```

pub mod checkpoint;
#[cfg(feature = "plugin-descriptor")]
mod descriptor;
mod document;
pub mod element_index;
pub mod future_queue;
mod keys;
pub mod live_results;
pub mod outbox;
mod plugin;
pub mod result_index;
mod session_state;
mod storage_models;

pub use checkpoint::CosmosCheckpointStore;
pub use live_results::CosmosLiveResultsWriter;
pub use outbox::CosmosOutboxWriter;
pub use plugin::{default_indexing_policy, CosmosDbAuth, CosmosDbIndexProvider};
pub use session_state::{CosmosSessionControl, CosmosSessionState};

#[cfg(feature = "plugin-descriptor")]
pub use descriptor::{CosmosDbAuthMethod, CosmosDbIndexConfigDto, CosmosDbIndexDescriptor};
