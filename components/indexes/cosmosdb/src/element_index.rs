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

//! Cosmos DB implementation of [`ElementIndex`] and [`ElementArchiveIndex`].
//!
//! All documents for a query live in partition `pk = query_id`:
//! - `docType = "element"`      (`id = el:{hash128}`)                 — element payload + slot affinity bitset
//! - `docType = "slot_in"`      (`id = si:{slot}:{target}:{rel}`)     — inbound relation adjacency edge
//! - `docType = "slot_out"`     (`id = so:{slot}:{target}:{rel}`)     — outbound relation adjacency edge
//! - `docType = "partial_join"` (`id = pj:{join_key}:{elem}`)         — source-join inverted entry
//! - `docType = "archive"`      (`id = ar:{elem}:{ts:020}`)           — historical element version

use std::collections::HashMap;
use std::sync::Arc;

use async_recursion::async_recursion;
use async_trait::async_trait;
use azure_data_cosmos::Query;
use bit_set::BitSet;
use drasi_core::{
    interface::{ElementIndex, ElementStream, IndexError},
    models::{Element, ElementReference, QueryJoin, QueryJoinKey},
    path_solver::match_path::MatchPath,
};
use prost::Message;
use tokio::sync::RwLock;

use crate::document::{decode_b64, doc_type, encode_b64, CosmosDoc, DocBody};
use crate::keys::{
    archive_doc_id, element_doc_id, hash_element_ref, hash_partial_join_key,
    hash_stored_element_ref, partial_join_doc_id, slot_in_doc_id, slot_out_doc_id, u64_sort_key,
};
use crate::session_state::{CosmosSessionState, DeletePersistence};
use crate::storage_models::{
    StoredElement, StoredElementContainer, StoredElementMetadata, StoredElementReference,
    StoredRelation, StoredValue, StoredValueMap,
};

mod archive_index;

#[allow(clippy::type_complexity)]
pub struct CosmosElementIndex {
    query_id: Arc<str>,
    join_spec_by_label: Arc<RwLock<HashMap<String, Vec<(Arc<QueryJoin>, Vec<usize>)>>>>,
    archive_enabled: bool,
    session_state: Arc<CosmosSessionState>,
}

impl CosmosElementIndex {
    pub fn new(
        query_id: &str,
        archive_enabled: bool,
        session_state: Arc<CosmosSessionState>,
    ) -> Self {
        Self {
            query_id: Arc::from(query_id),
            join_spec_by_label: Arc::new(RwLock::new(HashMap::new())),
            archive_enabled,
            session_state,
        }
    }

    fn decode_element_b64(encoded: &str) -> Result<StoredElement, IndexError> {
        let bytes = decode_b64(encoded)?;
        let container =
            StoredElementContainer::decode(bytes.as_slice()).map_err(IndexError::other)?;
        container.element.ok_or(IndexError::CorruptedData)
    }

    fn decode_slots_b64(encoded: &str) -> Result<BitSet, IndexError> {
        let bytes = decode_b64(encoded)?;
        Ok(BitSet::from_bytes(bytes.as_slice()))
    }

    async fn read_element_and_slots(
        &self,
        elem_key: &str,
    ) -> Result<Option<(StoredElement, BitSet)>, IndexError> {
        let doc_id = element_doc_id(elem_key);
        let Some(doc) = self.session_state.read_with_buffer(&doc_id).await? else {
            return Ok(None);
        };
        match doc.body {
            DocBody::Element { data, slots, .. } => {
                let stored = Self::decode_element_b64(&data)?;
                let bitset = Self::decode_slots_b64(&slots)?;
                Ok(Some((stored, bitset)))
            }
            _ => Err(IndexError::CorruptedData),
        }
    }

    async fn get_partial_join_members(
        &self,
        join_key: &str,
    ) -> Result<Vec<StoredElementReference>, IndexError> {
        let query = Query::from("SELECT * FROM c WHERE c.docType = @dt AND c.joinKey = @jk")
            .with_parameter("@dt", doc_type::PARTIAL_JOIN)
            .map_err(IndexError::other)?
            .with_parameter("@jk", join_key)
            .map_err(IndexError::other)?;

        let jk_owned = join_key.to_string();
        let docs = self
            .session_state
            .query_docs_with_buffer(query, |doc| {
                matches!(&doc.body, DocBody::PartialJoin { join_key, .. } if join_key == &jk_owned)
            })
            .await?;

        let mut refs = Vec::with_capacity(docs.len());
        for doc in docs {
            if let DocBody::PartialJoin {
                elem_source_id,
                elem_element_id,
                ..
            } = doc.body
            {
                refs.push(StoredElementReference {
                    source_id: elem_source_id,
                    element_id: elem_element_id,
                });
            }
        }
        Ok(refs)
    }

    async fn update_source_joins(
        &self,
        new_element: &StoredElement,
        old_element: Option<&StoredElement>,
    ) -> Result<(), IndexError> {
        let StoredElement::Node(n) = new_element else {
            return Ok(());
        };

        let join_spec_by_label = self.join_spec_by_label.read().await;
        if join_spec_by_label.is_empty() {
            return Ok(());
        }

        let elem_ref = &n.metadata.reference;
        let elem_key = hash_stored_element_ref(elem_ref);

        for (label, joins) in join_spec_by_label.iter() {
            if !n.metadata.labels.contains(label) {
                continue;
            }

            for (qj, slots) in joins {
                for qjk in &qj.keys {
                    if qjk.label != *label {
                        continue;
                    }

                    let old_value = match old_element {
                        Some(StoredElement::Node(old)) => old.properties.get(&qjk.property),
                        _ => None,
                    };

                    match n.properties.get(&qjk.property) {
                        Some(new_value) => {
                            if old_value == Some(new_value) {
                                continue;
                            }

                            let join_key =
                                hash_partial_join_key(&qj.id, new_value, &qjk.label, &qjk.property);
                            let pj_id = partial_join_doc_id(&join_key, &elem_key);

                            let already_present =
                                self.session_state.read_with_buffer(&pj_id).await?.is_some();

                            if !already_present {
                                let pj_doc = CosmosDoc::new(
                                    pj_id,
                                    self.query_id.as_ref(),
                                    DocBody::PartialJoin {
                                        join_key,
                                        elem_source_id: elem_ref.source_id.clone(),
                                        elem_element_id: elem_ref.element_id.clone(),
                                    },
                                );
                                self.session_state.with_active_buffer_required(|buf| {
                                    buf.upsert(pj_doc);
                                })?;

                                if let Some(prev_val) = old_value {
                                    self.delete_source_join(elem_ref, qj, qjk, prev_val).await?;
                                }

                                for qjk2 in &qj.keys {
                                    if qjk == qjk2 {
                                        continue;
                                    }

                                    let other_join_key = hash_partial_join_key(
                                        &qj.id,
                                        new_value,
                                        &qjk2.label,
                                        &qjk2.property,
                                    );
                                    let others =
                                        self.get_partial_join_members(&other_join_key).await?;

                                    for other in others {
                                        let in_out = StoredElement::Relation(StoredRelation {
                                            metadata: StoredElementMetadata {
                                                reference: get_join_virtual_ref(elem_ref, &other),
                                                labels: vec![qj.id.clone()],
                                                effective_from: n.metadata.effective_from,
                                            },
                                            in_node: elem_ref.clone(),
                                            out_node: other.clone(),
                                            properties: StoredValueMap::new(),
                                        });

                                        let out_in = StoredElement::Relation(StoredRelation {
                                            metadata: StoredElementMetadata {
                                                reference: get_join_virtual_ref(&other, elem_ref),
                                                labels: vec![qj.id.clone()],
                                                effective_from: n.metadata.effective_from,
                                            },
                                            in_node: other.clone(),
                                            out_node: elem_ref.clone(),
                                            properties: StoredValueMap::new(),
                                        });

                                        self.set_element_internal(in_out, slots).await?;
                                        self.set_element_internal(out_in, slots).await?;
                                    }
                                }
                            }
                        }
                        None => {
                            if let Some(prev_val) = old_value {
                                self.delete_source_join(elem_ref, qj, qjk, prev_val).await?;
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    async fn delete_source_joins(&self, old_element: &StoredElement) -> Result<(), IndexError> {
        let StoredElement::Node(n) = old_element else {
            return Ok(());
        };

        let join_spec_by_label = self.join_spec_by_label.read().await;
        if join_spec_by_label.is_empty() {
            return Ok(());
        }

        for (label, joins) in join_spec_by_label.iter() {
            if !n.metadata.labels.contains(label) {
                continue;
            }

            for (qj, _slots) in joins {
                for qjk in &qj.keys {
                    if qjk.label != *label {
                        continue;
                    }

                    if let Some(value) = n.properties.get(&qjk.property) {
                        self.delete_source_join(old_element.get_reference(), qj, qjk, value)
                            .await?;
                    }
                }
            }
        }

        Ok(())
    }

    async fn delete_source_join(
        &self,
        old_element: &StoredElementReference,
        query_join: &QueryJoin,
        join_key: &QueryJoinKey,
        value: &StoredValue,
    ) -> Result<(), IndexError> {
        let elem_key = hash_stored_element_ref(old_element);
        let pj_hash =
            hash_partial_join_key(&query_join.id, value, &join_key.label, &join_key.property);
        let pj_id = partial_join_doc_id(&pj_hash, &elem_key);

        let existed = self.session_state.read_with_buffer(&pj_id).await?.is_some();
        if !existed {
            return Ok(());
        }

        self.session_state.with_active_buffer_required(|buf| {
            buf.delete(pj_id, DeletePersistence::CheckBeforeCommit);
        })?;

        for qjk2 in &query_join.keys {
            if join_key == qjk2 {
                continue;
            }

            let other_join_key =
                hash_partial_join_key(&query_join.id, value, &qjk2.label, &qjk2.property);
            let others = self.get_partial_join_members(&other_join_key).await?;

            for other in others {
                let in_out = get_join_virtual_ref(old_element, &other);
                let out_in = get_join_virtual_ref(&other, old_element);

                self.delete_element_internal(&in_out).await?;
                self.delete_element_internal(&out_in).await?;
            }
        }

        Ok(())
    }

    #[async_recursion]
    async fn set_element_internal(
        &self,
        element: StoredElement,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        let container = StoredElementContainer::new(element);
        let encoded_bytes = container.encode_to_vec();
        let element = container.element.ok_or(IndexError::CorruptedData)?;
        let eref = element.get_reference();
        let elem_key = hash_stored_element_ref(eref);
        let doc_id = element_doc_id(&elem_key);

        // Read prior element + slots (buffer-aware) BEFORE overwriting in buffer.
        let existing = self.read_element_and_slots(&elem_key).await?;
        let (old_element, prev_slots) = match existing {
            Some((el, slots)) => (Some(el), Some(slots)),
            None => (None, None),
        };

        let new_slots = slots_to_bitset(slot_affinity);
        let new_slots_bytes = new_slots.clone().into_bit_vec().to_bytes();
        let encoded_b64 = encode_b64(&encoded_bytes);

        let element_doc = CosmosDoc::new(
            doc_id,
            self.query_id.as_ref(),
            DocBody::Element {
                source_id: eref.source_id.clone(),
                element_id: eref.element_id.clone(),
                data: encoded_b64.clone(),
                slots: encode_b64(&new_slots_bytes),
            },
        );

        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(element_doc);

            if let StoredElement::Relation(rel) = &element {
                let old_rel = match old_element.as_ref() {
                    Some(StoredElement::Relation(r)) => Some(r),
                    _ => None,
                };
                let endpoints_changed = match old_rel {
                    Some(old) => old.in_node != rel.in_node || old.out_node != rel.out_node,
                    None => true,
                };
                let slots_changed = prev_slots.as_ref() != Some(&new_slots);

                if slots_changed || endpoints_changed {
                    if let (Some(old), Some(ref prev)) = (old_rel, &prev_slots) {
                        let old_in_key = hash_stored_element_ref(&old.in_node);
                        let old_out_key = hash_stored_element_ref(&old.out_node);
                        for slot in prev.iter() {
                            buf.delete(
                                slot_in_doc_id(slot, &old_in_key, &elem_key),
                                DeletePersistence::CheckBeforeCommit,
                            );
                            buf.delete(
                                slot_out_doc_id(slot, &old_out_key, &elem_key),
                                DeletePersistence::CheckBeforeCommit,
                            );
                        }
                    }

                    let in_key = hash_stored_element_ref(&rel.in_node);
                    let out_key = hash_stored_element_ref(&rel.out_node);
                    for slot in slot_affinity {
                        let in_doc = CosmosDoc::new(
                            slot_in_doc_id(*slot, &in_key, &elem_key),
                            self.query_id.as_ref(),
                            DocBody::SlotIn {
                                slot: *slot as u64,
                                target_key: in_key.clone(),
                                rel_key: elem_key.clone(),
                                rel_source_id: eref.source_id.clone(),
                                rel_element_id: eref.element_id.clone(),
                            },
                        );
                        let out_doc = CosmosDoc::new(
                            slot_out_doc_id(*slot, &out_key, &elem_key),
                            self.query_id.as_ref(),
                            DocBody::SlotOut {
                                slot: *slot as u64,
                                target_key: out_key.clone(),
                                rel_key: elem_key.clone(),
                                rel_source_id: eref.source_id.clone(),
                                rel_element_id: eref.element_id.clone(),
                            },
                        );
                        buf.upsert(in_doc);
                        buf.upsert(out_doc);
                    }
                }
            }
        })?;

        self.update_source_joins(&element, old_element.as_ref())
            .await?;

        if self.archive_enabled {
            self.insert_archive(element.get_metadata(), &elem_key, encoded_b64)?;
        }

        Ok(())
    }

    #[async_recursion]
    async fn delete_element_internal(
        &self,
        element_ref: &StoredElementReference,
    ) -> Result<(), IndexError> {
        let elem_key = hash_stored_element_ref(element_ref);
        let doc_id = element_doc_id(&elem_key);

        let existing = self.read_element_and_slots(&elem_key).await?;
        let (old_element, prev_slots) = match existing {
            Some((el, slots)) => (Some(el), Some(slots)),
            None => (None, None),
        };

        // If this is a node with slot affinities, find any inbound/outbound adjacency
        // docs targeting this node so they are removed with the node.
        let mut edge_ids_to_delete: Vec<String> = Vec::new();
        if let Some(ref slots) = prev_slots {
            if !slots.is_empty() {
                if let Some(StoredElement::Relation(rel)) = &old_element {
                    let in_key = hash_stored_element_ref(&rel.in_node);
                    let out_key = hash_stored_element_ref(&rel.out_node);
                    for slot in slots.iter() {
                        edge_ids_to_delete.push(slot_in_doc_id(slot, &in_key, &elem_key));
                        edge_ids_to_delete.push(slot_out_doc_id(slot, &out_key, &elem_key));
                    }
                } else {
                    let query = Query::from(
                        "SELECT * FROM c WHERE c.docType IN (@in_dt, @out_dt) AND c.targetKey = @tk",
                    )
                    .with_parameter("@in_dt", doc_type::SLOT_IN)
                    .map_err(IndexError::other)?
                    .with_parameter("@out_dt", doc_type::SLOT_OUT)
                    .map_err(IndexError::other)?
                    .with_parameter("@tk", &elem_key)
                    .map_err(IndexError::other)?;

                    let tk = elem_key.clone();
                    let edge_docs = self
                        .session_state
                        .query_docs_with_buffer(query, |doc| match &doc.body {
                            DocBody::SlotIn {
                                slot, target_key, ..
                            }
                            | DocBody::SlotOut {
                                slot, target_key, ..
                            } => target_key == &tk && slots.contains(*slot as usize),
                            _ => false,
                        })
                        .await?;

                    for edge in edge_docs {
                        match &edge.body {
                            DocBody::SlotIn { slot, .. } | DocBody::SlotOut { slot, .. }
                                if slots.contains(*slot as usize) =>
                            {
                                edge_ids_to_delete.push(edge.id);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        self.session_state.with_active_buffer_required(|buf| {
            buf.delete(doc_id, DeletePersistence::CheckBeforeCommit);
            for edge_id in edge_ids_to_delete {
                buf.delete(edge_id, DeletePersistence::CheckBeforeCommit);
            }
        })?;

        if let Some(old_element) = old_element {
            self.delete_source_joins(&old_element).await?;
        }

        Ok(())
    }

    async fn get_slot_elements_eager(
        &self,
        slot: usize,
        target_ref: &ElementReference,
        is_inbound: bool,
    ) -> Result<Vec<Arc<Element>>, IndexError> {
        let target_key = hash_element_ref(target_ref);
        let dt = if is_inbound {
            doc_type::SLOT_IN
        } else {
            doc_type::SLOT_OUT
        };
        let slot_u64 = slot as u64;

        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.slot = @slot AND c.targetKey = @tk",
        )
        .with_parameter("@dt", dt)
        .map_err(IndexError::other)?
        .with_parameter("@slot", slot_u64)
        .map_err(IndexError::other)?
        .with_parameter("@tk", &target_key)
        .map_err(IndexError::other)?;

        let tk = target_key.clone();
        let edge_docs = self
            .session_state
            .query_docs_with_buffer(query, |doc| match &doc.body {
                DocBody::SlotIn {
                    slot: s,
                    target_key: t,
                    ..
                } if is_inbound => *s == slot_u64 && t == &tk,
                DocBody::SlotOut {
                    slot: s,
                    target_key: t,
                    ..
                } if !is_inbound => *s == slot_u64 && t == &tk,
                _ => false,
            })
            .await?;

        let mut results = Vec::new();
        for edge in edge_docs {
            let rel_key = match &edge.body {
                DocBody::SlotIn { rel_key, .. } | DocBody::SlotOut { rel_key, .. } => {
                    rel_key.clone()
                }
                _ => continue,
            };

            match self.read_element_and_slots(&rel_key).await? {
                Some((stored, _)) => {
                    let element: Element = stored.into();
                    results.push(Arc::new(element));
                }
                None => {
                    log::debug!(
                        "Garbage collecting stale Cosmos adjacency edge: {}",
                        edge.id
                    );
                    let _ = self.session_state.with_active_buffer(|buf| {
                        buf.delete(edge.id, DeletePersistence::CheckBeforeCommit);
                    })?;
                }
            }
        }

        Ok(results)
    }

    fn insert_archive(
        &self,
        metadata: &StoredElementMetadata,
        elem_key: &str,
        encoded_b64: String,
    ) -> Result<(), IndexError> {
        let ar_id = archive_doc_id(elem_key, metadata.effective_from);
        let doc = CosmosDoc::new(
            ar_id,
            self.query_id.as_ref(),
            DocBody::Archive {
                element_key: elem_key.to_string(),
                effective_from: metadata.effective_from,
                effective_from_key: u64_sort_key(metadata.effective_from),
                data: encoded_b64,
            },
        );
        self.session_state.with_active_buffer_required(|buf| {
            buf.upsert(doc);
        })?;
        Ok(())
    }
}

#[async_trait]
impl ElementIndex for CosmosElementIndex {
    #[tracing::instrument(skip_all, err)]
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let elem_key = hash_element_ref(element_ref);
        match self.read_element_and_slots(&elem_key).await? {
            Some((stored, _)) => Ok(Some(Arc::new(stored.into()))),
            None => Ok(None),
        }
    }

    #[tracing::instrument(skip_all, err)]
    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        let stored: StoredElement = element.into();
        self.set_element_internal(stored, slot_affinity).await
    }

    #[tracing::instrument(skip_all, err)]
    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        let stored_ref: StoredElementReference = element_ref.into();
        self.delete_element_internal(&stored_ref).await
    }

    #[tracing::instrument(skip_all, err)]
    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let elem_key = hash_element_ref(element_ref);
        match self.read_element_and_slots(&elem_key).await? {
            Some((stored, slots)) if slots.contains(slot) => Ok(Some(Arc::new(stored.into()))),
            _ => Ok(None),
        }
    }

    #[tracing::instrument(skip_all, err)]
    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let results = self
            .get_slot_elements_eager(slot, inbound_ref, true)
            .await?;
        Ok(Box::pin(futures::stream::iter(results.into_iter().map(Ok))))
    }

    #[tracing::instrument(skip_all, err)]
    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let results = self
            .get_slot_elements_eager(slot, outbound_ref, false)
            .await?;
        Ok(Box::pin(futures::stream::iter(results.into_iter().map(Ok))))
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.session_state
            .clear_doc_types(&[
                doc_type::ELEMENT,
                doc_type::SLOT_IN,
                doc_type::SLOT_OUT,
                doc_type::PARTIAL_JOIN,
            ])
            .await
    }

    async fn set_joins(&self, match_path: &MatchPath, joins: &Vec<Arc<QueryJoin>>) {
        let joins_by_label = extract_join_spec_by_label(match_path, joins);
        let mut join_spec_by_label = self.join_spec_by_label.write().await;
        join_spec_by_label.clone_from(&joins_by_label);
    }
}

fn slots_to_bitset(slots: &Vec<usize>) -> BitSet {
    let mut bs = BitSet::new();
    for slot in slots {
        bs.insert(*slot);
    }
    bs
}

#[allow(clippy::type_complexity)]
fn extract_join_spec_by_label(
    match_path: &MatchPath,
    joins: &Vec<Arc<QueryJoin>>,
) -> HashMap<String, Vec<(Arc<QueryJoin>, Vec<usize>)>> {
    let mut result: HashMap<String, Vec<(Arc<QueryJoin>, Vec<usize>)>> = HashMap::new();

    for join in joins {
        let mut slots = Vec::new();
        for (slot_num, slot) in match_path.slots.iter().enumerate() {
            if slot.spec.labels.contains(&join.id.as_str().into()) {
                slots.push(slot_num);
            }
        }
        if slots.is_empty() {
            continue;
        }

        for jk in &join.keys {
            result
                .entry(jk.label.clone())
                .or_default()
                .push((join.clone(), slots.clone()));
        }
    }

    result
}

fn get_join_virtual_ref(
    ref1: &StoredElementReference,
    ref2: &StoredElementReference,
) -> StoredElementReference {
    let new_id = format!("{}:{}", ref1.element_id, ref2.element_id);
    StoredElementReference {
        source_id: "$join".to_string(),
        element_id: new_id,
    }
}
