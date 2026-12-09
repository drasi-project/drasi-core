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

//! Shared Azure Cosmos DB utilities for Drasi durability backends
//! (`drasi-index-cosmosdb`, `drasi-state-store-cosmosdb`, and `drasi-wal-cosmosdb`).

mod config;
mod keys;
mod ops;

pub use config::{
    parse_connection_string, parse_connection_string_for_mode, validate_endpoint,
    validate_endpoint_for_mode, CosmosConnectionConfig, CosmosContainerHandle, CosmosDbAuth,
};
pub use keys::{
    decode_b64, encode_b64, hash_bytes_128, hash_parts_128, hash_str_128, u64_sort_key,
};
pub use ops::{
    chunk_batch_ops, delete_item_ignore_missing, execute_atomic_batch_ops, execute_batch_ops,
    execute_batch_ops_lenient_deletes, execute_parallel_batch_ops,
    execute_parallel_batch_ops_lenient_deletes, exists_item, fits_single_batch, is_conflict,
    is_not_found, query_partition, read_item_opt, BatchOp, IdOnly, MAX_BATCH_BYTES, MAX_BATCH_OPS,
};
