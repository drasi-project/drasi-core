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
//! A query keeps its indexes in a state store. The `stateStore` of its entry names it
//! ([`crate::Query::state_store`]): a store that the definition declares, or
//! `memory`, the default, which keeps everything in the process. A store that
//! the definition declares as `drasi.state-store/application` is the one that
//! the program gives under that name with
//! [`crate::builder::DrasiLibBuilder::with_state_store`].
//!
//! That is so in a memory graph. In a logged graph no component has a store of its own:
//! `graph` names the one store of the graph, and its log has the data of every component. A
//! store that can keep a log says so with [`StateStore::graph_log_store`].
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
//! What one step of a query writes is kept whole or not at all, and DrasiLib
//! refuses a store that cannot do that
//! ([`IndexBundle::is_atomic`](drasi_core::graph::IndexBundle::is_atomic)).
//!
//! ```no_run
//! use drasi_state_store_rocksdb::{
//!     provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
//! };
//! use drasi_continuous_model_query::continuous_query::ContinuousQuery;
//! use drasi_lib::{DrasiLib, Query};
//! use std::sync::Arc;
//!
//! # async fn example() -> anyhow::Result<()> {
//! let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
//! let store = RocksDbGraphStateStore::new(
//!     "/data/drasi",
//!     RocksIndexOptions::new(false, false, budget),
//! );
//! // The definition declares the store `rocks`, and `with_state_store`
//! // supplies it.
//! let core = DrasiLib::builder()
//!     .with_component::<ContinuousQuery>()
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

mod registered;

pub use drasi_core::graph::StateStore;
pub use registered::StateStores;
