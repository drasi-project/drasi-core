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

//! The built-in transformers: the middleware pipeline and its durable state,
//! the source-time merge, and the transaction transformer.

pub(in crate::graph) mod middleware;
pub(in crate::graph) mod middleware_recovery;
pub(in crate::graph) mod time_merge;
pub(in crate::graph) mod transaction;
