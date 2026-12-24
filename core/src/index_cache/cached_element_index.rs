// Copyright 2024 The Drasi Authors.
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

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use async_stream::stream;
use async_trait::async_trait;
use tokio_stream::StreamExt;

use super::lru::SafeLru;

use crate::{
    interface::{ElementIndex, ElementStream, IndexError},
    models::{Element, ElementReference, QueryJoin},
    path_solver::match_path::MatchPath,
};

pub struct CachedElementIndex {
    element_index: Arc<dyn ElementIndex>,
    element_cache: Arc<Mutex<SafeLru<ElementReference, Arc<Element>>>>,
    slot_cache: Arc<Mutex<SafeLru<ElementReference, HashMap<usize, bool>>>>,
    inbound_cache: Arc<Mutex<SafeLru<(ElementReference, usize), Vec<ElementReference>>>>,
    outbound_cache: Arc<Mutex<SafeLru<(ElementReference, usize), Vec<ElementReference>>>>,
}

impl CachedElementIndex {
    pub fn new(element_index: Arc<dyn ElementIndex>, cache_size: usize) -> Self {
        log::info!("using cached element index with size {cache_size}");

        Self {
            element_index,
            element_cache: Arc::new(Mutex::new(SafeLru::new(cache_size))),
            slot_cache: Arc::new(Mutex::new(SafeLru::new(cache_size))),
            inbound_cache: Arc::new(Mutex::new(SafeLru::new(cache_size))),
            outbound_cache: Arc::new(Mutex::new(SafeLru::new(cache_size))),
        }
    }

    /// Synchronously purge all in-memory LRU caches without clearing the
    /// underlying index. Intended for session rollback / failed-commit
    /// invalidation so uncommitted writes cannot remain cached.
    pub fn purge_cache(&self) {
        self.element_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();
        self.slot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();
        self.inbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();
        self.outbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();
    }
}

#[async_trait]
impl ElementIndex for CachedElementIndex {
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let element_index = self.element_index.clone();
        let cache = self.element_cache.clone();

        get_element_internal(element_index, cache, element_ref).await
    }

    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        self.element_index
            .set_element(element, slot_affinity)
            .await?;

        self.element_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(element.get_reference().clone(), Arc::new(element.clone()));

        self.slot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(element.get_reference());

        self.inbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();

        self.outbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();

        Ok(())
    }

    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        self.element_index.delete_element(element_ref).await?;

        self.element_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(element_ref);

        self.slot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(element_ref);

        self.inbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();

        self.outbound_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .purge();

        Ok(())
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let cached = {
            let mut slot_cache = self.slot_cache.lock().unwrap_or_else(|e| e.into_inner());
            slot_cache
                .get(element_ref)
                .and_then(|slot_elements| slot_elements.get(&slot).copied())
        };

        match cached {
            Some(true) => self.get_element(element_ref).await,
            Some(false) => Ok(None),
            None => {
                let result = self
                    .element_index
                    .get_slot_element_by_ref(slot, element_ref)
                    .await?;

                let mut slot_cache = self.slot_cache.lock().unwrap_or_else(|e| e.into_inner());
                match slot_cache.get_mut(element_ref) {
                    Some(slot_elements) => {
                        slot_elements.insert(slot, result.is_some());
                    }
                    None => {
                        let mut slot_set = HashMap::new();
                        slot_set.insert(slot, result.is_some());
                        slot_cache.put(element_ref.clone(), slot_set);
                    }
                }

                Ok(result)
            }
        }
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let key = (inbound_ref.clone(), slot);
        let cached_elements = {
            let mut inbound_cache = self.inbound_cache.lock().unwrap_or_else(|e| e.into_inner());
            inbound_cache.get(&key).cloned()
        };
        match cached_elements {
            Some(elements) => {
                let element_cache = self.element_cache.clone();
                let element_index = self.element_index.clone();
                let stream = stream! {
                    for element_ref in elements {
                        match get_element_internal(element_index.clone(), element_cache.clone(), &element_ref).await? {
                            Some(element) => yield Ok(element),
                            None => continue,
                        }
                    }
                };
                Ok(Box::pin(stream))
            }
            None => {
                let cache_source = self.inbound_cache.clone();
                let element_index = self.element_index.clone();
                let inbound_ref = inbound_ref.clone();
                let stream = stream! {
                    let mut element_stream = element_index.get_slot_elements_by_inbound(slot, &inbound_ref).await?;
                    let mut elements = Vec::new();
                    while let Some(element) = element_stream.next().await {
                        match element {
                            Ok(element) => {
                                elements.push(element.get_reference().clone());
                                yield Ok(element);
                            },
                            Err(err) => {
                                yield Err(err);
                            }
                        };
                    }

                    cache_source
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .put((inbound_ref, slot), elements);
                };
                Ok(Box::pin(stream))
            }
        }
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let key = (outbound_ref.clone(), slot);
        let cached_elements = {
            let mut outbound_cache = self
                .outbound_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            outbound_cache.get(&key).cloned()
        };
        match cached_elements {
            Some(elements) => {
                let element_cache = self.element_cache.clone();
                let element_index = self.element_index.clone();
                let stream = stream! {
                    for element_ref in elements {
                        match get_element_internal(element_index.clone(), element_cache.clone(), &element_ref).await? {
                            Some(element) => yield Ok(element),
                            None => continue,
                        }
                    }
                };
                Ok(Box::pin(stream))
            }
            None => {
                let cache_source = self.outbound_cache.clone();
                let element_index = self.element_index.clone();
                let outbound_ref = outbound_ref.clone();
                let stream = stream! {
                    let mut element_stream = element_index.get_slot_elements_by_outbound(slot, &outbound_ref).await?;
                    let mut elements = Vec::new();
                    while let Some(element) = element_stream.next().await {
                        match element {
                            Ok(element) => {
                                elements.push(element.get_reference().clone());
                                yield Ok(element);
                            },
                            Err(err) => {
                                yield Err(err);
                            }
                        };
                    }

                    cache_source
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .put((outbound_ref, slot), elements);
                };
                Ok(Box::pin(stream))
            }
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.element_index.clear().await?;
        self.purge_cache();
        Ok(())
    }

    async fn set_joins(&self, match_path: &MatchPath, joins: &Vec<Arc<QueryJoin>>) {
        self.element_index.set_joins(match_path, joins).await;
    }
}

async fn get_element_internal(
    element_index: Arc<dyn ElementIndex>,
    cache: Arc<Mutex<SafeLru<ElementReference, Arc<Element>>>>,
    element_ref: &ElementReference,
) -> Result<Option<Arc<Element>>, IndexError> {
    let cached = {
        let mut element_cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        element_cache.get(element_ref).cloned()
    };
    match cached {
        Some(element) => Ok(Some(element)),
        None => {
            let element = element_index.get_element(element_ref).await?;
            match element {
                Some(element) => {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .put(element_ref.clone(), element.clone());
                    Ok(Some(element))
                }
                None => Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::in_memory_index::in_memory_element_index::InMemoryElementIndex;
    use crate::models::{ElementMetadata, ElementPropertyMap, ElementValue};

    fn make_node(id: &str, val: i64) -> Element {
        let mut props = ElementPropertyMap::new();
        props.insert("v", ElementValue::Integer(val));
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("src", id),
                labels: Arc::from(vec![Arc::from("N")]),
                effective_from: 100,
            },
            properties: props,
        }
    }

    #[tokio::test]
    async fn purge_cache_invalidates_cached_entries() {
        let inner = Arc::new(InMemoryElementIndex::new());
        let cached = CachedElementIndex::new(inner.clone(), 16);
        let elem_ref = ElementReference::new("src", "n1");

        let v1 = make_node("n1", 1);
        let v2 = make_node("n1", 2);

        cached.set_element(&v1, &vec![0]).await.unwrap();
        assert_eq!(
            cached.get_element(&elem_ref).await.unwrap().as_deref(),
            Some(&v1)
        );
        assert_eq!(
            cached
                .get_slot_element_by_ref(0, &elem_ref)
                .await
                .unwrap()
                .as_deref(),
            Some(&v1)
        );

        // Mutate inner directly (simulating a rollback in the underlying store):
        // before purge_cache(), the cache still serves v1.
        inner.set_element(&v2, &vec![0]).await.unwrap();
        assert_eq!(
            cached.get_element(&elem_ref).await.unwrap().as_deref(),
            Some(&v1)
        );

        cached.purge_cache();
        assert_eq!(
            cached.get_element(&elem_ref).await.unwrap().as_deref(),
            Some(&v2)
        );
        assert_eq!(
            cached
                .get_slot_element_by_ref(0, &elem_ref)
                .await
                .unwrap()
                .as_deref(),
            Some(&v2)
        );
    }
}
