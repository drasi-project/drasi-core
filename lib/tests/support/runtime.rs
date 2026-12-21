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

use drasi_lib::{DrasiLib, DrasiLibBuilder};

use super::query as query_support;

/// A builder as a host writes it: the query plugin given with
/// `with_plugins`, so Continuous Query entries run, and so does a graph a
/// test builds directly with the low-level pipeline (`DrasiLib::pipeline`)
/// or `build_with_queries`, which take the plugin's query factory.
pub fn builder() -> DrasiLibBuilder {
    DrasiLib::builder().with_plugins(&query_support::plugins())
}
