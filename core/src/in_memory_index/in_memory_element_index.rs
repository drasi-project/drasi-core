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

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::{Hash, Hasher},
    ops::Bound,
    sync::Arc,
};

use crate::hashing::SpookyHasher;
use async_stream::stream;
use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::{
    interface::{
        index_joins_by_label, ElementArchiveIndex, ElementIndex, ElementResult, ElementStream,
        IndexError, IndexJoin, IndexJoinsByLabel,
    },
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementTimestamp,
        ElementValue, QueryJoin, QueryJoinKey, TimestampBound, TimestampRange,
    },
};

#[allow(clippy::type_complexity)]
pub struct InMemoryElementIndex {
    elements: Arc<RwLock<HashMap<ElementReference, Arc<Element>>>>,

    slot_affinity: Arc<RwLock<HashMap<ElementReference, HashSet<usize>>>>,

    element_by_slot: Arc<RwLock<HashSet<(usize, ElementReference)>>>,
    element_by_slot_in: Arc<RwLock<HashMap<(usize, ElementReference), HashSet<ElementReference>>>>,
    element_by_slot_out: Arc<RwLock<HashMap<(usize, ElementReference), HashSet<ElementReference>>>>,

    element_archive: Arc<RwLock<HashMap<ElementReference, ElementArchive>>>,
    archive_enabled: bool,

    join_spec_by_label: Arc<RwLock<IndexJoinsByLabel>>,

    // [(join_label, field_value)] => [QueryJoinKey] => ElementReference[]
    partial_joins:
        Arc<RwLock<HashMap<(String, u64), HashMap<QueryJoinKey, HashSet<ElementReference>>>>>,
}

impl Default for InMemoryElementIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryElementIndex {
    pub fn new() -> Self {
        Self {
            elements: Arc::new(RwLock::new(HashMap::new())),
            slot_affinity: Arc::new(RwLock::new(HashMap::new())),
            element_by_slot: Arc::new(RwLock::new(HashSet::new())),
            element_by_slot_in: Arc::new(RwLock::new(HashMap::new())),
            element_by_slot_out: Arc::new(RwLock::new(HashMap::new())),
            element_archive: Arc::new(RwLock::new(HashMap::new())),
            join_spec_by_label: Arc::new(RwLock::new(HashMap::new())),
            partial_joins: Arc::new(RwLock::new(HashMap::new())),
            archive_enabled: false,
        }
    }

    pub fn enable_archive(&mut self) {
        self.archive_enabled = true;
    }

    async fn clear_slot_affinity(&self, element: &Element) -> Result<(), IndexError> {
        let mut af_guard = self.slot_affinity.write().await;
        // Remove the entry rather than draining it in place, otherwise an empty
        // HashSet is retained for every element that is ever deleted, leaking
        // memory proportional to total element churn. Callers that update a live
        // element (`set_element`) re-insert affinity via `set_slot_affinity`.
        let affinity = match af_guard.remove(element.reference()) {
            Some(affinity) => affinity,
            // No recorded affinity means there is nothing to clear.
            None => return Ok(()),
        };

        match element {
            Element::Node {
                metadata,
                properties: _,
            } => {
                let mut guard = self.element_by_slot.write().await;

                for old_slot in affinity {
                    guard.remove(&(old_slot, metadata.reference.clone()));
                }
            }
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties: _,
            } => {
                let mut in_guard = self.element_by_slot_in.write().await;
                let mut out_guard = self.element_by_slot_out.write().await;

                for old_slot in affinity {
                    let in_key = (old_slot, in_node.clone());
                    if let Some(set) = in_guard.get_mut(&in_key) {
                        set.remove(&metadata.reference);
                        if set.is_empty() {
                            in_guard.remove(&in_key);
                        }
                    }

                    let out_key = (old_slot, out_node.clone());
                    if let Some(set) = out_guard.get_mut(&out_key) {
                        set.remove(&metadata.reference);
                        if set.is_empty() {
                            out_guard.remove(&out_key);
                        }
                    }
                }
            }
        };

        Ok(())
    }

    async fn set_slot_affinity(
        &self,
        element: &Element,
        slots: &Vec<usize>,
    ) -> Result<(), IndexError> {
        let mut af_guard = self.slot_affinity.write().await;
        let affinity = af_guard.entry(element.reference().clone()).or_default();

        match element {
            Element::Node {
                metadata,
                properties: _,
            } => {
                let mut guard = self.element_by_slot.write().await;

                for slot in slots {
                    guard.insert((*slot, metadata.reference.clone()));
                    affinity.insert(*slot);
                }
            }
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties: _,
            } => {
                let mut in_guard = self.element_by_slot_in.write().await;
                let mut out_guard = self.element_by_slot_out.write().await;

                for slot in slots {
                    affinity.insert(*slot);

                    in_guard
                        .entry((*slot, in_node.clone()))
                        .or_default()
                        .insert(metadata.reference.clone());

                    out_guard
                        .entry((*slot, out_node.clone()))
                        .or_default()
                        .insert(metadata.reference.clone());
                }
            }
        };

        Ok(())
    }

    async fn update_source_joins(
        &self,
        old_element: Option<Arc<Element>>,
        new_element: Arc<Element>,
    ) -> Result<(), IndexError> {
        match new_element.as_ref() {
            Element::Node {
                metadata,
                properties,
            } => {
                let join_spec_by_label = self.join_spec_by_label.read().await;
                for (label, joins) in join_spec_by_label.iter() {
                    if !metadata.labels.iter().any(|value| value.as_ref() == label) {
                        continue;
                    }

                    for (qj, slots) in joins {
                        for qjk in &qj.keys {
                            if qjk.label != *label {
                                continue;
                            }

                            match properties.get(&qjk.property) {
                                Some(p) => {
                                    if let Some(old_element) = &old_element {
                                        if let Element::Node {
                                            metadata: _old_metadata,
                                            properties: old_properties,
                                        } = old_element.as_ref()
                                        {
                                            if let Some(old_p) = old_properties.get(&qjk.property) {
                                                if old_p == p {
                                                    continue;
                                                }
                                            }
                                        }
                                    }

                                    let value_hash = get_value_hash(p);
                                    let mut partial_joins_guard = self.partial_joins.write().await;
                                    let partial_joins = partial_joins_guard
                                        .entry((qj.id.clone(), value_hash))
                                        .or_default();

                                    let did_insert = partial_joins
                                        .entry(qjk.clone())
                                        .or_default()
                                        .insert(metadata.reference.clone());

                                    let mut elements_to_set = Vec::new();
                                    let mut values_to_delete = Vec::new();

                                    if did_insert {
                                        //remove old partial joins
                                        if let Some(old_element) = &old_element {
                                            if let Element::Node {
                                                metadata: _old_metadata,
                                                properties: old_properties,
                                            } = old_element.as_ref()
                                            {
                                                if let Some(old_p) =
                                                    old_properties.get(&qjk.property)
                                                {
                                                    values_to_delete.push(old_p);
                                                }
                                            }
                                        }

                                        //find matching counterparts
                                        for qjk2 in &qj.keys {
                                            if qjk == qjk2 {
                                                continue;
                                            }

                                            if let Some(others) = partial_joins.get(qjk2) {
                                                for other in others {
                                                    let in_out = Element::Relation {
                                                        metadata: ElementMetadata {
                                                            reference: get_join_virtual_ref(
                                                                qj,
                                                                new_element.reference(),
                                                                other,
                                                            ),
                                                            labels: Arc::from([Arc::from(
                                                                qj.id.clone(),
                                                            )]),
                                                            effective_from: new_element
                                                                .effective_from(),
                                                        },
                                                        in_node: new_element.reference().clone(),
                                                        out_node: other.clone(),
                                                        properties: ElementPropertyMap::new(),
                                                    };

                                                    let out_in = Element::Relation {
                                                        metadata: ElementMetadata {
                                                            reference: get_join_virtual_ref(
                                                                qj,
                                                                other,
                                                                new_element.reference(),
                                                            ),
                                                            labels: Arc::from([Arc::from(
                                                                qj.id.clone(),
                                                            )]),
                                                            effective_from: new_element
                                                                .effective_from(),
                                                        },
                                                        in_node: other.clone(),
                                                        out_node: new_element.reference().clone(),
                                                        properties: ElementPropertyMap::new(),
                                                    };

                                                    elements_to_set.push((in_out, slots.clone()));
                                                    elements_to_set.push((out_in, slots.clone()));
                                                }
                                            }
                                        }
                                    }

                                    drop(partial_joins_guard);

                                    if let Some(old_element) = &old_element {
                                        for val_to_delete in values_to_delete {
                                            self.delete_source_join(
                                                old_element.reference(),
                                                qj,
                                                qjk,
                                                val_to_delete,
                                            )
                                            .await?;
                                        }
                                    }

                                    for (element, slots) in elements_to_set {
                                        self.set_element(&element, &slots).await?;
                                    }
                                }
                                None => {
                                    // The node no longer has the join property: leave the
                                    // join it had through its old value.
                                    if let Some(old_element) = &old_element {
                                        if let Element::Node {
                                            properties: old_properties,
                                            ..
                                        } = old_element.as_ref()
                                        {
                                            if let Some(old_p) = old_properties.get(&qjk.property) {
                                                self.delete_source_join(
                                                    old_element.reference(),
                                                    qj,
                                                    qjk,
                                                    old_p,
                                                )
                                                .await?;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => return Ok(()),
        }

        Ok(())
    }

    async fn delete_source_joins(&self, old_element: Arc<Element>) -> Result<(), IndexError> {
        match old_element.as_ref() {
            Element::Node {
                metadata,
                properties,
            } => {
                let join_spec_by_label = self.join_spec_by_label.read().await;
                for (label, joins) in join_spec_by_label.iter() {
                    if !metadata.labels.iter().any(|value| value.as_ref() == label) {
                        continue;
                    }

                    for (qj, _slots) in joins {
                        for qjk in &qj.keys {
                            if qjk.label != *label {
                                continue;
                            }

                            match properties.get(&qjk.property) {
                                Some(p) => {
                                    self.delete_source_join(old_element.reference(), qj, qjk, p)
                                        .await?;
                                }
                                None => continue,
                            }
                        }
                    }
                }
            }
            _ => return Ok(()),
        }

        Ok(())
    }

    async fn delete_source_join(
        &self,
        old_element: &ElementReference,
        query_join: &QueryJoin,
        join_key: &QueryJoinKey,
        value: &ElementValue,
    ) -> Result<(), IndexError> {
        let mut elements_to_delete = Vec::new();
        let value_hash = get_value_hash(value);
        let outer_key = (query_join.id.clone(), value_hash);
        let mut partial_joins_guard = self.partial_joins.write().await;

        // Look the entry up rather than inserting it. Using `entry(..).or_default()`
        // on the delete path would create an empty outer container that is never
        // reclaimed, causing unbounded growth for high-cardinality/high-churn joins.
        let Some(partial_joins) = partial_joins_guard.get_mut(&outer_key) else {
            log::warn!(
                "delete_source_join: no partial joins for query_join {} (value_hash {}) - \
                 element {:?} may not have been fully registered",
                query_join.id,
                value_hash,
                old_element
            );
            return Ok(());
        };

        let did_remove = match partial_joins.get_mut(join_key) {
            Some(element_set) => {
                let removed = element_set.remove(old_element);
                // Drop the now-empty set so emptied containers don't accumulate.
                if element_set.is_empty() {
                    partial_joins.remove(join_key);
                }
                removed
            }
            None => {
                log::warn!(
                    "delete_source_join: join_key {:?} not found for element {:?} in query_join {} - \
                     element may not have been fully registered",
                    join_key,
                    old_element,
                    query_join.id
                );
                false
            }
        };

        if did_remove {
            for qjk2 in &query_join.keys {
                if join_key == qjk2 {
                    continue;
                }

                if let Some(others) = partial_joins.get(qjk2) {
                    for other in others {
                        let in_out = get_join_virtual_ref(query_join, old_element, other);
                        let out_in = get_join_virtual_ref(query_join, other, old_element);

                        elements_to_delete.push(in_out);
                        elements_to_delete.push(out_in);
                    }
                }
            }
        }

        // Drop the outer (join_id, value_hash) entry once its inner map is empty.
        let outer_now_empty = partial_joins.is_empty();
        if outer_now_empty {
            partial_joins_guard.remove(&outer_key);
        }

        drop(partial_joins_guard);
        for element_to_delete in elements_to_delete {
            self.delete_element(&element_to_delete).await?;
        }

        Ok(())
    }
}

#[async_trait]
impl ElementIndex for InMemoryElementIndex {
    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        let references: Vec<_> = self
            .slot_affinity
            .read()
            .await
            .iter()
            .filter(|(_, slots)| slots.contains(&slot))
            .map(|(reference, _)| reference.clone())
            .collect();
        let elements = self.elements.read().await;
        let result: Vec<_> = references
            .iter()
            .filter_map(|reference| elements.get(reference).cloned())
            .collect();
        Ok(Box::pin(futures::stream::iter(result.into_iter().map(Ok))))
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let guard = self.element_by_slot.read().await;
        if guard.contains(&(slot, element_ref.clone())) {
            let guard = self.elements.read().await;
            match guard.get(element_ref) {
                None => Ok(None),
                Some(element) => Ok(Some(element.clone())),
            }
        } else {
            Ok(None)
        }
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let guard = self.element_by_slot_in.read().await;
        match guard.get(&(slot, inbound_ref.clone())) {
            None => Ok(Box::pin(tokio_stream::empty::<ElementResult>())),
            Some(element_refs) => {
                let mut result = Vec::new();
                let guard = self.elements.read().await;
                for element_ref in element_refs {
                    match guard.get(element_ref) {
                        None => (),
                        Some(element) => result.push(element.clone()),
                    }
                }

                Ok(element_vec_to_stream(result))
            }
        }
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let guard = self.element_by_slot_out.read().await;
        match guard.get(&(slot, outbound_ref.clone())) {
            None => Ok(Box::pin(tokio_stream::empty::<ElementResult>())),
            Some(element_refs) => {
                let mut result = Vec::new();
                let guard = self.elements.read().await;
                for element_ref in element_refs {
                    match guard.get(element_ref) {
                        None => (),
                        Some(element) => result.push(element.clone()),
                    }
                }
                Ok(element_vec_to_stream(result))
            }
        }
    }

    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let guard = self.elements.read().await;
        match guard.get(element_ref) {
            None => Ok(None),
            Some(element) => Ok(Some(element.clone())),
        }
    }

    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        let mut guard = self.elements.write().await;

        let new_element = Arc::new(element.clone());
        let old_element = guard.insert(element.reference().clone(), new_element.clone());

        drop(guard);

        if let Some(prev) = &old_element {
            self.clear_slot_affinity(prev).await?;
        }
        self.set_slot_affinity(new_element.as_ref(), slot_affinity)
            .await?;
        self.update_source_joins(old_element, new_element.clone())
            .await?;

        if self.archive_enabled {
            let mut guard = self.element_archive.write().await;
            let archive = guard
                .entry(new_element.reference().clone())
                .or_insert_with(ElementArchive::new);

            archive.insert(new_element.clone());
        }

        Ok(())
    }

    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        let mut guard = self.elements.write().await;
        let old_element = guard.remove(element_ref);

        drop(guard);
        if let Some(old_element) = old_element {
            self.clear_slot_affinity(&old_element).await?;
            self.delete_source_joins(old_element).await?;
        }

        Ok(())
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let mut guard = self.elements.write().await;
        guard.clear();

        let mut guard = self.slot_affinity.write().await;
        guard.clear();

        let mut guard = self.element_by_slot.write().await;
        guard.clear();

        let mut guard = self.element_by_slot_in.write().await;
        guard.clear();

        let mut guard = self.element_by_slot_out.write().await;
        guard.clear();

        let mut guard = self.partial_joins.write().await;
        guard.clear();

        Ok(())
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        let joins_by_label = index_joins_by_label(joins)?;
        let mut join_spec_by_label = self.join_spec_by_label.write().await;
        join_spec_by_label.clone_from(&joins_by_label);
        Ok(())
    }
}

#[async_trait]
impl ElementArchiveIndex for InMemoryElementIndex {
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        if !self.archive_enabled {
            return Err(IndexError::ArchiveNotEnabled);
        }

        let guard = self.element_archive.read().await;
        match guard.get(element_ref) {
            None => Ok(None),
            Some(archive) => match archive.get(time) {
                None => Ok(None),
                Some(element) => Ok(Some(element)),
            },
        }
    }

    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError> {
        if !self.archive_enabled {
            return Err(IndexError::ArchiveNotEnabled);
        }

        let from = range.from;
        let to = range.to;
        let guard = self.element_archive.read().await;
        match guard.get(element_ref) {
            None => Ok(Box::pin(tokio_stream::empty::<ElementResult>())),
            Some(archive) => match from {
                TimestampBound::Included(from) => archive.get_range(from, to),
                TimestampBound::StartFromPrevious(from) => {
                    let initial_start = archive.retrieve_previous_start_timestamp(from);
                    archive.get_range(initial_start, to)
                }
            },
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let mut guard = self.element_archive.write().await;
        guard.clear();
        Ok(())
    }
}

struct ElementArchive {
    data: BTreeMap<ElementTimestamp, Arc<Element>>,
}

impl ElementArchive {
    fn new() -> Self {
        ElementArchive {
            data: BTreeMap::new(),
        }
    }

    fn insert(&mut self, element: Arc<Element>) {
        self.data.insert(element.effective_from(), element);
    }

    fn retrieve_previous_start_timestamp(&self, time: ElementTimestamp) -> ElementTimestamp {
        self.data
            .range((Bound::Included(&0), Bound::Included(&time)))
            .map(|x| *x.0)
            .next_back()
            .unwrap_or(0)
    }

    fn get(&self, time: ElementTimestamp) -> Option<Arc<Element>> {
        let mut cur = self.data.range((Bound::Unbounded, Bound::Included(&time)));
        if let Some((_, element)) = cur.next_back() {
            Some(element.clone())
        } else {
            None
        }
    }

    fn get_range(
        &self,
        from: ElementTimestamp,
        to: ElementTimestamp,
    ) -> Result<ElementStream, IndexError> {
        let data: Vec<Arc<Element>> = self
            .data
            .range((Bound::Included(&from), Bound::Included(&to)))
            .map(|x| x.1.clone())
            .collect();

        Ok(element_vec_to_stream(data))
    }
}

fn get_join_virtual_ref(
    join: &QueryJoin,
    ref1: &ElementReference,
    ref2: &ElementReference,
) -> ElementReference {
    let new_id = join.relationship_id(
        &ref1.namespace,
        &ref1.element_id,
        &ref2.namespace,
        &ref2.element_id,
    );
    ElementReference::new("&join", new_id.as_str())
}

fn element_vec_to_stream(elements: Vec<Arc<Element>>) -> ElementStream {
    Box::pin(stream! {
        for e in elements {
            yield Ok(e);
        }
    })
}

fn get_value_hash(value: &ElementValue) -> u64 {
    let mut hasher = SpookyHasher::default();
    value.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests;
