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

use drasi_core::computation::ComputationIndexProvider;

use super::{StorageBackendRef, StorageBackendSpec};

/// A query names an index provider that is not registered on its instance.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "index provider '{name}' is not registered on this instance; register it with \
     DrasiLibBuilder::with_index_provider(\"{name}\", ...)"
)]
pub struct UnknownIndexProvider {
    pub name: String,
}

/// The index providers registered on an instance, by name, and the storage
/// of queries that do not select one.
#[derive(Clone, Default)]
pub struct IndexProviders {
    providers: BTreeMap<String, Arc<dyn ComputationIndexProvider>>,
    default: Option<StorageBackendRef>,
}

impl std::fmt::Debug for IndexProviders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexProviders")
            .field("providers", &self.providers.keys().collect::<Vec<_>>())
            .field("default", &self.default)
            .finish()
    }
}

impl IndexProviders {
    pub fn new(
        providers: impl IntoIterator<Item = (String, Arc<dyn ComputationIndexProvider>)>,
        default: Option<StorageBackendRef>,
    ) -> Result<Self, UnknownIndexProvider> {
        let providers: BTreeMap<_, _> = providers.into_iter().collect();
        if let Some(StorageBackendRef::Named(name)) = &default {
            if !providers.contains_key(name) {
                return Err(UnknownIndexProvider { name: name.clone() });
            }
        }
        Ok(Self { providers, default })
    }

    /// The distinct registered providers. A provider registered under several
    /// names appears once, under the first of its names in order.
    pub fn providers(&self) -> impl Iterator<Item = (&str, &Arc<dyn ComputationIndexProvider>)> {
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

    /// The registered provider a query uses, under its distinct name in
    /// [`providers`](Self::providers), when it selects one.
    pub fn selected(
        &self,
        requested: Option<&StorageBackendRef>,
    ) -> Option<(&str, &Arc<dyn ComputationIndexProvider>)> {
        let StorageBackendRef::Named(name) = requested.or(self.default.as_ref())? else {
            return None;
        };
        let selected = self.providers.get(name)?;
        self.providers()
            .find(|(_, provider)| Arc::ptr_eq(provider, selected))
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn ComputationIndexProvider>> {
        self.providers.get(name)
    }

    /// The storage applied to queries with no `storage_backend`, if any.
    pub fn default_backend(&self) -> Option<&StorageBackendRef> {
        self.default.as_ref()
    }

    /// The storage a query uses: its own selection, else the instance
    /// default, else volatile memory. A named provider must be registered.
    pub fn resolve(
        &self,
        requested: Option<&StorageBackendRef>,
    ) -> Result<StorageBackendRef, UnknownIndexProvider> {
        let backend =
            requested
                .or(self.default.as_ref())
                .cloned()
                .unwrap_or(StorageBackendRef::Inline(StorageBackendSpec::Memory {
                    enable_archive: false,
                }));
        if let StorageBackendRef::Named(name) = &backend {
            if !self.providers.contains_key(name) {
                return Err(UnknownIndexProvider { name: name.clone() });
            }
        }
        Ok(backend)
    }
}
