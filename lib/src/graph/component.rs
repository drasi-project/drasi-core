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

//! The component model: the component contracts, their lifecycle hooks and
//! reports, component state, the transaction context and the built-in factories.

pub(in crate::graph) mod contract;
pub(in crate::graph) mod factories;
pub(in crate::graph) mod hooks;
pub(in crate::graph) mod lifecycle;
pub(in crate::graph) mod owned_state;
pub(in crate::graph) mod state;
pub(in crate::graph) mod transaction;
