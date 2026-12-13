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

//! # Query storage
//!
//! A query keeps its indexes, checkpoints, outbox and live results in an
//! index provider. [`StorageBackendRef`] on a query selects it:
//!
//! - **Inline memory** (`kind: memory`, the default): volatile in-process
//!   indexes owned by the query. `enableArchive` keeps element history.
//! - **Named**: an index provider registered on the instance under that name
//!   with [`crate::builder::DrasiLibBuilder::with_index_provider`] or
//!   [`crate::builder::DrasiLibBuilder::with_default_index_provider`].
//!
//! Index providers are static-only plugins: a provider plugin (for example
//! `drasi_index_rocksdb::provider::plugin()`) publishes a factory that
//! the host links in process and uses to construct the
//! [`IndexProvider`]. The Host SDK constructs providers from
//! registered plugins (`HostManagementResources::with_provider_instance` and
//! `HostManagementResources::index_provider`); an embedding application may also
//! construct a provider such as `RocksDbGraphIndexProvider` directly.
//!
//! Each query reads and writes its own isolated namespace of the provider,
//! scoped by instance, graph and query, so instances may share one provider.
//! A query on a persistent provider publishes its results atomically with its
//! input; the provider must prove that shared transaction.
//!
//! ```yaml
//! queries:
//!   - name: my_query
//!     query: "MATCH (n) RETURN n"
//!     storage_backend: rocks        # a registered index provider
//!   - name: scratch
//!     query: "MATCH (n) RETURN n"
//!     storage_backend:
//!       kind: memory
//!       enableArchive: true
//! ```
//!
//! ```no_run
//! use drasi_index_rocksdb::{
//!     provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions,
//! };
//! use drasi_lib::{DrasiLib, Query, StorageBackendRef};
//! use std::sync::Arc;
//!
//! # async fn example(
//! #     query_factory: Arc<dyn drasi_lib::graph::ComponentFactory>,
//! # ) -> anyhow::Result<()> {
//! let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
//! let provider = RocksDbGraphIndexProvider::new(
//!     "/data/drasi",
//!     RocksIndexOptions::new(false, false, budget),
//! );
//! let query = Query::cypher(drasi_lib::ComponentName::try_new("my_query")?)
//!     .query("MATCH (n) RETURN n")
//!     .with_input_by_name(drasi_lib::ComponentName::try_new("my_source")?)
//!     .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
//!     .build();
//! let core = DrasiLib::builder()
//!     .with_query_factory(query_factory)
//!     .with_index_provider("rocks", Arc::new(provider))
//!     .build()
//!     .await?;
//! core.add_continuous_model(query).await?;
//! # core.shutdown().await?;
//! # Ok(())
//! # }
//! ```

pub mod config;
mod providers;

pub use config::{StorageBackendRef, StorageBackendSpec};
pub use drasi_core::graph::IndexProvider;
pub use providers::{IndexProviders, UnknownIndexProvider};

#[cfg(test)]
pub(crate) fn operation_error(
    query: &crate::ComponentId,
    operation: &str,
    error: drasi_core::interface::IndexError,
) -> drasi_core::interface::IndexError {
    drasi_core::interface::IndexError::Other(
        anyhow::Error::new(error)
            .context(format!("Query '{query}' failed to {operation}"))
            .into_boxed_dyn_error(),
    )
}

#[cfg(test)]
pub(crate) fn check_clear(
    query: &crate::ComponentId,
    operation: &str,
    result: Result<(), drasi_core::interface::IndexError>,
) -> Result<(), drasi_core::interface::IndexError> {
    result.map_err(|error| operation_error(query, operation, error))
}
