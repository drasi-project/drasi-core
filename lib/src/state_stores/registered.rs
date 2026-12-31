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

use std::{collections::BTreeMap, sync::Arc};

use drasi_core::graph::StateStore;

/// The state stores registered on an instance, by name.
#[derive(Clone, Default)]
pub struct StateStores {
    providers: BTreeMap<String, Arc<dyn StateStore>>,
}

impl std::fmt::Debug for StateStores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateStores")
            .field("providers", &self.providers.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl StateStores {
    pub fn new(providers: impl IntoIterator<Item = (String, Arc<dyn StateStore>)>) -> Self {
        Self {
            providers: providers.into_iter().collect(),
        }
    }

    /// The distinct registered providers. A provider registered under several
    /// names appears once, under the first of its names in order.
    pub fn providers(&self) -> impl Iterator<Item = (&str, &Arc<dyn StateStore>)> {
        self.providers
            .iter()
            .enumerate()
            .filter(|(index, (_, provider))| {
                !self
                    .providers
                    .values()
                    .take(*index)
                    .any(|earlier| Arc::ptr_eq(earlier, provider))
            })
            .map(|(_, (name, provider))| (name.as_str(), provider))
    }
}
