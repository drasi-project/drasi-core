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

#![allow(unexpected_cfgs)]

//! Garnet/Redis-Based State Store Provider for Drasi
//!
//! This crate provides a persistent [`StateStoreProvider`](drasi_lib::StateStoreProvider)
//! implementation backed by Redis or Microsoft Garnet.
//!
//! Each `store_id` partition maps to a single Redis Hash keyed with cluster-safe
//! hash tags (`state:{<store_id>}` or `<prefix>:state:{<store_id>}`).
//!
//! # Usage
//!
//! ```ignore
//! use drasi_state_store_garnet::GarnetStateStoreProvider;
//! use drasi_lib::DrasiLib;
//! use std::sync::Arc;
//!
//! let state_store = GarnetStateStoreProvider::new("redis://localhost:6379")?;
//! let drasi = DrasiLib::builder()
//!     .with_state_store_provider(Arc::new(state_store))
//!     .build()
//!     .await?;
//! ```

mod provider;

pub use provider::GarnetStateStoreProvider;
