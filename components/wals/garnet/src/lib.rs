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

//! Garnet/Redis-backed Write-Ahead Log implementation for Drasi transient sources.
//!
//! Implements [`WalProvider`](drasi_lib::WalProvider) using standard Redis/Garnet
//! commands and `WATCH`/`MULTI`/`EXEC` transactions (no Lua scripting required), so it
//! works with both Redis and default Microsoft Garnet configurations.
//!
//! Each registered source uses three hash-tagged keys so all operations stay in
//! a single Redis Cluster slot:
//! - `[<prefix>:]wal:{<source_id>}:counter` — monotonic `u64` counter string
//! - `[<prefix>:]wal:{<source_id>}:index` — sorted set of retained sequences
//! - `[<prefix>:]wal:{<source_id>}:events` — hash mapping sequence to encoded [`WalRecord`](drasi_wal_common::WalRecord)

mod provider;

pub use provider::GarnetWalProvider;
