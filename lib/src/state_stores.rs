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
//! A query keeps its indexes, checkpoints, outbox and live results in a
//! state store. [`StateStoreRef`] on a query selects it:
//!
//! - **Inline memory** (`kind: drasi.state-store/memory`, the default): volatile in-process
//!   indexes owned by the query. `enableArchive` keeps element history.
//! - **Named**: a state store registered on the instance under that name
//!   with [`crate::builder::DrasiLibBuilder::with_state_store`] or
//!   [`crate::builder::DrasiLibBuilder::with_default_state_store`].
//!
//! State stores are static-only plugins: a state store plugin (for example
//! `drasi_state_store_rocksdb::provider::plugin()`) publishes a factory that
//! the host links in process and uses to construct the
//! [`StateStore`]. The Host SDK constructs stores from
//! registered plugins (`HostManagementResources::with_provider_instance` and
//! `HostManagementResources::state_store`); an embedding application may also
//! construct a store such as `RocksDbGraphStateStore` directly.
//!
//! Each query reads and writes its own isolated namespace of the store,
//! scoped by instance, graph and query, so instances may share one store.
//! A query on a persistent store publishes its results atomically with its
//! input; the store must prove that shared transaction.
//!
//! The `stateStore` setting of a query, in its two forms:
//!
//! ```yaml
//! stateStore: rocks        # a registered state store
//! ```
//!
//! ```yaml
//! stateStore:
//!   kind: drasi.state-store/memory
//!   enableArchive: true
//! ```
//!
//! ```no_run
//! use drasi_state_store_rocksdb::{
//!     provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
//! };
//! use drasi_lib::{DrasiLib, Query};
//! use std::sync::Arc;
//!
//! # async fn example(
//! #     factories: drasi_lib::graph::FactoryRegistry,
//! # ) -> anyhow::Result<()> {
//! let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
//! let store = RocksDbGraphStateStore::new(
//!     "/data/drasi",
//!     RocksIndexOptions::new(false, false, budget),
//! );
//! // `factories` registers the query plugin's `drasi.continuous-model/query` kind.
//! // The definition declares the store `rocks`, and `with_state_store`
//! // supplies it.
//! let core = DrasiLib::builder()
//!     .with_component_factories(factories)
//!     .with_definition_yaml(
//!         "version: 1\nstateStores:\n  rocks: {kind: drasi.state-store/application}\n",
//!     )
//!     .with_state_store("rocks", Arc::new(store))
//!     .build()
//!     .await?;
//! core.add_continuous_model(
//!     "my_query",
//!     Query::cypher("MATCH (n) RETURN n")
//!         .input("my_source")
//!         .state_store("rocks"),
//! )
//! .await?;
//! # core.shutdown().await.result?;
//! # Ok(())
//! # }
//! ```

pub mod config;
mod registered;

pub use config::{StateStoreRef, StateStoreSpec};
pub use drasi_core::graph::StateStore;
pub use registered::{StateStores, UnknownStateStore};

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
