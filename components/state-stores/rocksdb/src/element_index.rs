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
    hash::Hash,
    sync::{Arc, RwLock},
};

use crate::IndexDb;
use async_trait::async_trait;
use bit_set::BitSet;
use drasi_contracts::sync::RwLockExt;
use drasi_core::hashing::SpookyHasher;
use drasi_core::{
    interface::{
        index_joins_by_label, ElementIndex, ElementStream, IndexError, IndexJoin, IndexJoinsByLabel,
    },
    models::{Element, ElementReference, QueryJoin, QueryJoinKey},
};
use prost::{bytes::BytesMut, Message};
use rocksdb::{Cache, Options, SliceTransform};
use tokio::task;

use crate::storage_models::{
    StoredElement, StoredElementContainer, StoredElementReference, StoredValue,
};
use crate::{
    index_session::{ComponentRows, IndexSession},
    RocksDbSessionState, RocksIndexOptions,
};

mod archive_index;

/// RocksDB element index store.
///
/// Column families:
///
/// ```text
/// - elements [hash128(len(source_id) + source_id + element_id)] -> StoredElement
/// - slots    [hash128(len(source_id) + source_id + element_id)] -> Slot BitSet
/// - inbound  [hash128(len(in_source_id) + in_source_id + in_element_id) + slot{u16} + hash128(len(source_id) + source_id + element_id)] -> null       {18 byte prefix}
/// - outbound [hash128(len(out_source_id) + out_source_id + out_element_id) + slot{u16} + hash128(len(source_id) + source_id + element_id)] -> null     {18 byte prefix}
/// - partial  [hash128(join_label, field_value, node_label, property) + len(source_id){u64} + source_id + element_id] -> null {16 byte prefix}
/// ```
///
/// In the log of a graph the id of the component (16 bytes) comes before each key
/// and before each prefix.
pub struct RocksDbElementIndex {
    context: Arc<Context>,
}

/// State shared by an element index and its archive index.
pub struct Context {
    db: Arc<IndexDb>,
    join_spec_by_label: RwLock<IndexJoinsByLabel>,
    options: RocksIndexOptions,
    session_state: IndexSession,
}

const ELEMENTS_CF: &str = "elements";
const SLOT_CF: &str = "slots";
const INBOUND_CF: &str = "inbound";
const OUTBOUND_CF: &str = "outbound";
const PARTIAL_CF: &str = "partial";
impl RocksDbElementIndex {
    /// Creates a new RocksDbElementIndex from a shared database handle.
    ///
    /// The database must already have the required column families created.
    /// Use `open_unified_db()` to open a database with all required CFs.
    pub fn new(
        db: Arc<IndexDb>,
        options: RocksIndexOptions,
        session_state: Arc<RocksDbSessionState>,
    ) -> Self {
        Self::in_session(db, options, IndexSession::OwnDatabase(session_state))
    }

    /// Creates the index in the session of its component.
    pub(crate) fn in_session(
        db: Arc<IndexDb>,
        options: RocksIndexOptions,
        session_state: IndexSession,
    ) -> Self {
        RocksDbElementIndex {
            context: Arc::new(Context {
                db,
                join_spec_by_label: RwLock::new(HashMap::new()),
                options,
                session_state,
            }),
        }
    }
}

#[async_trait]
impl ElementIndex for RocksDbElementIndex {
    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        let context = self.context.clone();
        let rows = task::spawn_blocking(move || {
            let slots = crate::column_family(&context.db, SLOT_CF)?;
            context.session_state.read(|txn| {
                let mut rows: Vec<Arc<Element>> = Vec::new();
                for entry in txn.iterator_from_start(&slots) {
                    let (key, affinity) = entry.map_err(IndexError::other)?;
                    if BitSet::from_bytes(&affinity).contains(slot) {
                        let key: ReferenceHash = key
                            .as_ref()
                            .try_into()
                            .map_err(|_| IndexError::CorruptedData)?;
                        if let Some(element) = get_element_internal(context.clone(), &key, txn)? {
                            rows.push(Arc::new(
                                Element::try_from(element).map_err(IndexError::other)?,
                            ));
                        }
                    }
                }
                Ok(rows)
            })
        })
        .await
        .map_err(IndexError::other)??;
        Ok(Box::pin(futures::stream::iter(rows.into_iter().map(Ok))))
    }

    #[tracing::instrument(skip_all)]
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let element_key = hash_element_ref(element_ref);
        let context = self.context.clone();
        let task = task::spawn_blocking(move || {
            context.session_state.read(|txn| {
                let stored = get_element_internal(context.clone(), &element_key, txn)?;
                match stored {
                    Some(stored) => {
                        let element = Element::try_from(stored).map_err(IndexError::other)?;
                        Ok(Some(Arc::new(element)))
                    }
                    None => Ok(None),
                }
            })
        });

        match task.await {
            Ok(result) => result,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(skip_all)]
    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        let stored = StoredElement::try_from(element).map_err(IndexError::other)?;
        let slot_affinity = slot_affinity.clone();
        let context = self.context.clone();
        let task = task::spawn_blocking(move || {
            context
                .session_state
                .change(|txn| set_element_internal(context.clone(), txn, stored, &slot_affinity))
        });

        match task.await {
            Ok(result) => result,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(skip_all)]
    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        let element_key = hash_element_ref(element_ref);
        let context = self.context.clone();
        let task = task::spawn_blocking(move || {
            context
                .session_state
                .change(|txn| delete_element_internal(context.clone(), txn, &element_key))
        });

        match task.await {
            Ok(result) => result,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(skip_all)]
    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let element_key = hash_element_ref(element_ref);
        let context = self.context.clone();
        let task = task::spawn_blocking(move || {
            let slot_cf = crate::column_family(&context.db, SLOT_CF)?;

            context.session_state.read(|txn| {
                let prev_slots = match txn.get_cf(&slot_cf, element_key) {
                    Ok(Some(prev_slots)) => BitSet::from_bytes(&prev_slots),
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(IndexError::other(e)),
                };

                if !prev_slots.contains(slot) {
                    return Ok(None);
                }

                match get_element_internal(context.clone(), &element_key, txn) {
                    Ok(Some(stored)) => {
                        let element = Element::try_from(stored).map_err(IndexError::other)?;
                        Ok(Some(Arc::new(element)))
                    }
                    Ok(None) => Ok(None),
                    Err(e) => Err(e),
                }
            })
        });

        match task.await {
            Ok(result) => result,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(skip_all)]
    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let context = self.context.clone();
        let element_key = hash_element_ref(inbound_ref);

        let task = task::spawn_blocking(move || {
            let inbound_cf = crate::column_family(&context.db, INBOUND_CF)?;
            let prefix = encode_inout_prefix(&element_key, slot);

            context.session_state.read(|txn| {
                let mut results: Vec<Result<Arc<Element>, IndexError>> = Vec::new();
                for item in txn.prefix_iterator_cf(&inbound_cf, prefix) {
                    match item {
                        Ok((key, _)) => {
                            if !key.starts_with(&prefix) {
                                break;
                            }
                            let relation_key = decode_inout_key_relation(&key);
                            match get_element_internal(context.clone(), &relation_key, txn) {
                                Ok(Some(stored)) => {
                                    results.push(
                                        Element::try_from(stored)
                                            .map(Arc::new)
                                            .map_err(IndexError::other),
                                    );
                                }
                                Ok(None) => {
                                    log::debug!(
                                        "Garbage collecting reference of deleted element: {element_key:?}"
                                    );
                                    let _ = txn.delete_cf(&inbound_cf, key);
                                    continue;
                                }
                                Err(e) => results.push(Err(e)),
                            };
                        }
                        Err(e) => results.push(Err(IndexError::other(e))),
                    }
                }
                Ok(results)
            })
        });

        let results = match task.await {
            Ok(result) => result?,
            Err(e) => return Err(IndexError::other(e)),
        };

        Ok(Box::pin(futures::stream::iter(results)))
    }

    #[tracing::instrument(skip_all)]
    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        let context = self.context.clone();
        let element_key = hash_element_ref(outbound_ref);

        let task = task::spawn_blocking(move || {
            let outbound_cf = crate::column_family(&context.db, OUTBOUND_CF)?;
            let prefix = encode_inout_prefix(&element_key, slot);

            context.session_state.read(|txn| {
                let mut results: Vec<Result<Arc<Element>, IndexError>> = Vec::new();
                for item in txn.prefix_iterator_cf(&outbound_cf, prefix) {
                    match item {
                        Ok((key, _)) => {
                            if !key.starts_with(&prefix) {
                                break;
                            }
                            let relation_key = decode_inout_key_relation(&key);
                            match get_element_internal(context.clone(), &relation_key, txn) {
                                Ok(Some(stored)) => {
                                    results.push(
                                        Element::try_from(stored)
                                            .map(Arc::new)
                                            .map_err(IndexError::other),
                                    );
                                }
                                Ok(None) => {
                                    log::debug!(
                                        "Garbage collecting reference of deleted element: {element_key:?}"
                                    );
                                    let _ = txn.delete_cf(&outbound_cf, key);
                                    continue;
                                }
                                Err(e) => results.push(Err(e)),
                            };
                        }
                        Err(e) => results.push(Err(IndexError::other(e))),
                    }
                }
                Ok(results)
            })
        });

        let results = match task.await {
            Ok(result) => result?,
            Err(e) => return Err(IndexError::other(e)),
        };

        Ok(Box::pin(futures::stream::iter(results)))
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let context = self.context.clone();
        let require_session = context.session_state.clears_in_a_session()?;
        let task = task::spawn_blocking(move || {
            context.session_state.clear(
                &[ELEMENTS_CF, SLOT_CF, INBOUND_CF, OUTBOUND_CF, PARTIAL_CF],
                require_session,
            )
        });

        match task.await {
            Ok(v) => v,
            Err(err) => Err(IndexError::other(err)),
        }
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        let joins_by_label = index_joins_by_label(joins)?;
        let mut join_spec_by_label = self
            .context
            .join_spec_by_label
            .write_checked("RocksDB join configuration")
            .map_err(IndexError::other)?;
        join_spec_by_label.clone_from(&joins_by_label);
        Ok(())
    }
}

pub(crate) fn get_partial_cf_options(block_cache: &Cache, component: usize) -> Options {
    let mut partial_opts = crate::cf_options::base_cf_options(block_cache);
    partial_opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(component + 16));
    partial_opts
}

pub(crate) fn get_inout_index_cf_options(block_cache: &Cache, component: usize) -> Options {
    let mut inout_bound_opts = crate::cf_options::base_cf_options(block_cache);
    inout_bound_opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(component + 18));
    inout_bound_opts
}

pub(crate) fn get_elements_cf_options(block_cache: &Cache) -> Options {
    crate::point_lookup::point_lookup_cf_options(block_cache)
}

/// Collects all column family descriptors needed by the element index. `component` is
/// the length of what comes before each key.
pub(crate) fn element_cf_descriptors(
    options: &RocksIndexOptions,
    component: usize,
) -> Vec<rocksdb::ColumnFamilyDescriptor> {
    let block_cache = options.memory_budget().block_cache();
    let mut cfs = vec![
        crate::sizing::descriptor(ELEMENTS_CF, get_elements_cf_options(block_cache), options),
        crate::sizing::descriptor(SLOT_CF, get_elements_cf_options(block_cache), options),
        crate::sizing::descriptor(
            INBOUND_CF,
            get_inout_index_cf_options(block_cache, component),
            options,
        ),
        crate::sizing::descriptor(
            OUTBOUND_CF,
            get_inout_index_cf_options(block_cache, component),
            options,
        ),
        crate::sizing::descriptor(
            PARTIAL_CF,
            get_partial_cf_options(block_cache, component),
            options,
        ),
    ];

    if options.archive_enabled() {
        cfs.push(crate::sizing::descriptor(
            archive_index::ARCHIVE_CF,
            archive_index::get_archive_cf_options(block_cache, component),
            options,
        ));
    }

    cfs
}

fn get_element_internal(
    context: Arc<Context>,
    element_key: &ReferenceHash,
    txn: &ComponentRows<'_>,
) -> Result<Option<StoredElement>, IndexError> {
    let element_cf = crate::column_family(&context.db, ELEMENTS_CF)?;

    let element = match txn.get_cf(&element_cf, element_key) {
        Ok(Some(element)) => element,
        Ok(None) => return Ok(None),
        Err(e) => return Err(IndexError::other(e)),
    };

    match StoredElementContainer::decode(element.as_slice()) {
        Ok(container) => container.element.map(Some).ok_or(IndexError::CorruptedData),
        Err(e) => Err(IndexError::other(e)),
    }
}

fn delete_element_internal(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    element_key: &ReferenceHash,
) -> Result<(), IndexError> {
    let element_cf = crate::column_family(&context.db, ELEMENTS_CF)?;
    let slot_cf = crate::column_family(&context.db, SLOT_CF)?;
    let inbound_cf = crate::column_family(&context.db, INBOUND_CF)?;
    let outbound_cf = crate::column_family(&context.db, OUTBOUND_CF)?;

    let prev_slots = match txn.get_cf(&slot_cf, element_key) {
        Ok(Some(prev_slots)) => Some(BitSet::from_bytes(&prev_slots)),
        Ok(None) => None,
        Err(e) => return Err(IndexError::other(e)),
    };

    match get_element_internal(context.clone(), element_key, txn) {
        Ok(Some(old_element)) => delete_source_joins(context.clone(), txn, &old_element)?,
        Ok(None) => (),
        Err(e) => return Err(IndexError::other(e)),
    }

    match txn.delete_cf(&element_cf, element_key) {
        Ok(_) => log::debug!("Deleted element {element_key:?}"),
        Err(e) => return Err(IndexError::other(e)),
    };

    match txn.delete_cf(&slot_cf, element_key) {
        Ok(_) => log::debug!("Deleted element slots {element_key:?}"),
        Err(e) => return Err(IndexError::other(e)),
    };

    if let Some(prev_slots) = prev_slots {
        for slot in prev_slots.into_iter() {
            let prefix = encode_inout_prefix(element_key, slot);

            for item in txn.prefix_iterator_cf(&inbound_cf, prefix) {
                match item {
                    Ok((key, _)) => {
                        if !key.starts_with(&prefix) {
                            break;
                        }
                        match txn.delete_cf(&inbound_cf, key) {
                            Ok(_) => {
                                log::debug!("Deleted inbound slot index {element_key:?} {slot:?}")
                            }
                            Err(e) => return Err(IndexError::other(e)),
                        };
                    }
                    Err(e) => return Err(IndexError::other(e)),
                }
            }

            for item in txn.prefix_iterator_cf(&outbound_cf, prefix) {
                match item {
                    Ok((key, _)) => {
                        if !key.starts_with(&prefix) {
                            break;
                        }
                        match txn.delete_cf(&outbound_cf, key) {
                            Ok(_) => {
                                log::debug!("Deleted outbound slot index {element_key:?} {slot:?}")
                            }
                            Err(e) => return Err(IndexError::other(e)),
                        };
                    }
                    Err(e) => return Err(IndexError::other(e)),
                }
            }
        }
    }

    Ok(())
}

fn set_element_internal(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    element: StoredElement,
    slot_affinity: &Vec<usize>,
) -> Result<(), IndexError> {
    let eref = element.reference();
    let key_hash = hash_stored_element_ref(eref);
    let element_cf = crate::column_family(&context.db, ELEMENTS_CF)?;
    let slot_cf = crate::column_family(&context.db, SLOT_CF)?;
    let inbound_cf = crate::column_family(&context.db, INBOUND_CF)?;
    let outbound_cf = crate::column_family(&context.db, OUTBOUND_CF)?;

    let prev_slots = match txn.get_cf(&slot_cf, key_hash) {
        Ok(Some(prev_slots)) => Some(BitSet::from_bytes(&prev_slots)),
        Ok(None) => None,
        Err(e) => return Err(IndexError::other(e)),
    };

    let new_slots = slot_affinity.iter().copied().collect::<BitSet>();

    let relation_nodes = match &element {
        StoredElement::Relation(r) => Some((r.in_node.clone(), r.out_node.clone())),
        _ => None,
    };

    let (element, encoded_element) = {
        let mut buf = BytesMut::new();
        let container = StoredElementContainer {
            element: Some(element),
        };
        if let Err(e) = container.encode(&mut buf) {
            return Err(IndexError::other(e));
        }
        (
            match container.element {
                Some(e) => e,
                None => return Err(IndexError::CorruptedData),
            },
            buf.freeze(),
        )
    };

    let old_element = if has_join_label(&context, &element)? {
        get_element_internal(context.clone(), &key_hash, txn)?
    } else {
        None
    };

    match txn.put_cf(&element_cf, key_hash, &encoded_element) {
        Ok(_) => log::debug!("Stored element {key_hash:?}"),
        Err(e) => return Err(IndexError::other(e)),
    };

    match txn.put_cf(
        &slot_cf,
        key_hash,
        new_slots.clone().into_bit_vec().to_bytes(),
    ) {
        Ok(_) => log::debug!("Stored element slots {key_hash:?}"),
        Err(e) => return Err(IndexError::other(e)),
    };

    if let Some((in_node, out_node)) = relation_nodes {
        let mut slots_changed = true;

        if let Some(prev_slots) = prev_slots {
            if prev_slots == new_slots {
                slots_changed = false;
            }

            if slots_changed {
                for slot in prev_slots.into_iter() {
                    let inbound_key = encode_inout_key(&in_node, slot, &key_hash);
                    let outbound_key = encode_inout_key(&out_node, slot, &key_hash);

                    txn.delete_cf(&inbound_cf, inbound_key)
                        .map_err(IndexError::other)?;

                    txn.delete_cf(&outbound_cf, outbound_key)
                        .map_err(IndexError::other)?;
                }
            }
        }

        if slots_changed {
            for slot in slot_affinity {
                let inbound_key = encode_inout_key(&in_node, *slot, &key_hash);
                let outbound_key = encode_inout_key(&out_node, *slot, &key_hash);

                txn.put_cf(&inbound_cf, inbound_key, [])
                    .map_err(IndexError::other)?;

                txn.put_cf(&outbound_cf, outbound_key, [])
                    .map_err(IndexError::other)?;
            }
        }
    }

    update_source_joins(context.clone(), txn, old_element.as_ref(), &element)?;

    if context.options.archive_enabled() {
        archive_index::insert_archive(
            context.clone(),
            txn,
            key_hash,
            &encoded_element,
            element.effective_from(),
        )?;
    }

    Ok(())
}

/// Whether the element is a node with a label that a join reads.
fn has_join_label(context: &Context, element: &StoredElement) -> Result<bool, IndexError> {
    let StoredElement::Node(node) = element else {
        return Ok(false);
    };
    let join_spec_by_label = context
        .join_spec_by_label
        .read_checked("RocksDB join configuration")
        .map_err(IndexError::other)?;
    let mut labels = node.metadata.labels.iter();
    Ok(labels.any(|label| join_spec_by_label.contains_key(label)))
}

/// Moves a node between the joins. `old_element` is what the session had before
/// `new_element`: an earlier change of the same step counts.
fn update_source_joins(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    old_element: Option<&StoredElement>,
    new_element: &StoredElement,
) -> Result<(), IndexError> {
    match new_element {
        StoredElement::Node(n) => {
            let join_spec_by_label = context
                .join_spec_by_label
                .read_checked("RocksDB join configuration")
                .map_err(IndexError::other)?;
            for (label, joins) in join_spec_by_label.iter() {
                if !n.metadata.labels.contains(label) {
                    continue;
                }

                let partial_cf = crate::column_family(&context.db, PARTIAL_CF)?;

                for (qj, slots) in joins {
                    for qjk in &qj.keys {
                        if qjk.label != *label {
                            continue;
                        }

                        match n.properties.get(&qjk.property) {
                            Some(new_value) => {
                                if let Some(StoredElement::Node(old)) = old_element {
                                    if let Some(old_value) = old.properties.get(&qjk.property) {
                                        if old_value == new_value {
                                            continue;
                                        }
                                    }
                                }

                                let pj_prefix = encode_partial_join_prefix(
                                    &qj.id,
                                    new_value,
                                    &qjk.label,
                                    &qjk.property,
                                );
                                let pj_key =
                                    encode_partial_join_key(&pj_prefix, &n.metadata.reference);

                                let did_insert = match txn.get_cf(&partial_cf, &pj_key) {
                                    Ok(Some(_)) => false,
                                    Ok(None) => {
                                        txn.put_cf(&partial_cf, &pj_key, [])
                                            .map_err(IndexError::other)?;
                                        true
                                    }
                                    Err(e) => return Err(IndexError::other(e)),
                                };

                                if did_insert {
                                    //remove old partial joins
                                    if let Some(old_element) = old_element {
                                        if let StoredElement::Node(old) = old_element {
                                            if let Some(old_value) =
                                                old.properties.get(&qjk.property)
                                            {
                                                delete_source_join(
                                                    context.clone(),
                                                    txn,
                                                    old_element.reference(),
                                                    qj,
                                                    qjk,
                                                    old_value,
                                                )?;
                                            }
                                        }
                                    }

                                    let element_reference = n.metadata.reference.clone();

                                    //find matching counterparts
                                    for qjk2 in &qj.keys {
                                        if qjk == qjk2 {
                                            continue;
                                        }

                                        let other_pj_prefix = encode_partial_join_prefix(
                                            &qj.id,
                                            new_value,
                                            &qjk2.label,
                                            &qjk2.property,
                                        );
                                        let others =
                                            txn.prefix_iterator_cf(&partial_cf, other_pj_prefix);

                                        for other in others {
                                            let other = match other {
                                                Ok((k, _)) => {
                                                    if !k.starts_with(&other_pj_prefix) {
                                                        break;
                                                    }
                                                    decode_partial_join_key(&k)?
                                                }
                                                Err(e) => return Err(IndexError::other(e)),
                                            };

                                            for relation in StoredElement::join_relations(
                                                qj,
                                                &element_reference,
                                                &other,
                                                n.metadata.effective_from,
                                            ) {
                                                set_element_internal(
                                                    context.clone(),
                                                    txn,
                                                    relation,
                                                    slots,
                                                )?;
                                            }
                                        }
                                    }
                                }
                            }
                            None => {
                                // The node no longer has the join property: leave the join
                                // it had through its old value.
                                if let Some(StoredElement::Node(old)) = old_element {
                                    if let Some(old_value) = old.properties.get(&qjk.property) {
                                        delete_source_join(
                                            context.clone(),
                                            txn,
                                            &old.metadata.reference,
                                            qj,
                                            qjk,
                                            old_value,
                                        )?;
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

fn delete_source_joins(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    old_element: &StoredElement,
) -> Result<(), IndexError> {
    match old_element {
        StoredElement::Node(n) => {
            let join_spec_by_label = context
                .join_spec_by_label
                .read_checked("RocksDB join configuration")
                .map_err(IndexError::other)?;
            for (label, joins) in join_spec_by_label.iter() {
                if !n.metadata.labels.contains(label) {
                    continue;
                }

                for (qj, _slots) in joins {
                    for qjk in &qj.keys {
                        if qjk.label != *label {
                            continue;
                        }

                        match n.properties.get(&qjk.property) {
                            Some(value) => {
                                delete_source_join(
                                    context.clone(),
                                    txn,
                                    old_element.reference(),
                                    qj,
                                    qjk,
                                    value,
                                )?;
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

fn delete_source_join(
    context: Arc<Context>,
    txn: &ComponentRows<'_>,
    old_element: &StoredElementReference,
    query_join: &QueryJoin,
    join_key: &QueryJoinKey,
    value: &StoredValue,
) -> Result<(), IndexError> {
    let partial_cf = crate::column_family(&context.db, PARTIAL_CF)?;

    let pj_prefix =
        encode_partial_join_prefix(&query_join.id, value, &join_key.label, &join_key.property);
    let pj_key = encode_partial_join_key(&pj_prefix, old_element);

    let did_remove = match txn.get_cf(&partial_cf, &pj_key) {
        Ok(None) => false,
        Ok(Some(_)) => {
            if let Err(err) = txn.delete_cf(&partial_cf, &pj_key) {
                return Err(IndexError::other(err));
            }
            true
        }
        Err(e) => return Err(IndexError::other(e)),
    };

    if did_remove {
        for qjk2 in &query_join.keys {
            if join_key == qjk2 {
                continue;
            }

            let other_pj_prefix =
                encode_partial_join_prefix(&query_join.id, value, &qjk2.label, &qjk2.property);
            let others = txn.prefix_iterator_cf(&partial_cf, other_pj_prefix);

            for other in others {
                let other = match other {
                    Ok((k, _)) => {
                        if !k.starts_with(&other_pj_prefix) {
                            break;
                        }
                        decode_partial_join_key(&k)?
                    }
                    Err(e) => return Err(IndexError::other(e)),
                };

                let in_out = StoredElementReference::join_virtual(query_join, old_element, &other);
                let out_in = StoredElementReference::join_virtual(query_join, &other, old_element);

                delete_element_internal(context.clone(), txn, &hash_stored_element_ref(&in_out))?;
                delete_element_internal(context.clone(), txn, &hash_stored_element_ref(&out_in))?;
            }
        }
    }

    Ok(())
}

/// A 128-bit hash of an element reference, the key prefix of its rows.
pub type ReferenceHash = [u8; 16];

fn hash_element_ref(element_ref: &ElementReference) -> ReferenceHash {
    hash_identity(&element_ref.namespace, &element_ref.element_id)
}

fn hash_stored_element_ref(element_ref: &StoredElementReference) -> ReferenceHash {
    hash_identity(&element_ref.source_id, &element_ref.element_id)
}

/// The length of the first part comes before it, so that two identities never have the
/// same bytes.
fn hash_identity(source_id: &str, element_id: &str) -> ReferenceHash {
    let mut bytes = Vec::with_capacity(8 + source_id.len() + element_id.len());
    bytes.extend_from_slice(&(source_id.len() as u64).to_be_bytes());
    bytes.extend_from_slice(source_id.as_bytes());
    bytes.extend_from_slice(element_id.as_bytes());

    fastmurmur3::hash(bytes.as_slice()).to_be_bytes()
}

fn encode_inout_key(
    element: &StoredElementReference,
    slot: usize,
    relation_key: &ReferenceHash,
) -> [u8; 34] {
    let element = hash_stored_element_ref(element);
    let slot = slot as u16;
    let mut key = [0u8; 34];
    key[0..16].copy_from_slice(&element);
    key[16..18].copy_from_slice(&slot.to_be_bytes());
    key[18..34].copy_from_slice(relation_key);
    key
}

fn encode_inout_prefix(element: &ReferenceHash, slot: usize) -> [u8; 18] {
    let slot = slot as u16;
    let mut key = [0u8; 18];
    key[0..16].copy_from_slice(element);
    key[16..18].copy_from_slice(&slot.to_be_bytes());
    key
}

fn decode_inout_key_relation(key: &[u8]) -> ReferenceHash {
    let mut relation_key = [0u8; 16];
    relation_key.copy_from_slice(&key[18..34]);
    relation_key
}

///hash128(join_label, field_value, node_label, property)
fn encode_partial_join_prefix(
    join_label: &str,
    field_value: &StoredValue,
    label: &str,
    property: &str,
) -> [u8; 16] {
    let mut hash = SpookyHasher::default();
    join_label.hash(&mut hash);
    field_value.hash(&mut hash);
    label.hash(&mut hash);
    property.hash(&mut hash);

    let result = hash.finish128();
    let mut key = [0u8; 16];
    key[0..8].copy_from_slice(&result.0.to_be_bytes());
    key[8..16].copy_from_slice(&result.1.to_be_bytes());
    key
}

fn encode_partial_join_key(prefix: &[u8; 16], element_ref: &StoredElementReference) -> Vec<u8> {
    let source_id = element_ref.source_id.as_bytes();
    let mut data = Vec::with_capacity(64);
    data.extend_from_slice(prefix);
    data.extend_from_slice(&(source_id.len() as u64).to_be_bytes());
    data.extend_from_slice(source_id);
    data.extend_from_slice(element_ref.element_id.as_bytes());
    data
}

fn decode_partial_join_key(key: &[u8]) -> Result<StoredElementReference, IndexError> {
    let parts = key.get(16..).and_then(|rest| {
        let (length, rest) = rest.split_first_chunk::<8>()?;
        rest.split_at_checked(usize::try_from(u64::from_be_bytes(*length)).ok()?)
    });
    let (source_id, element_id) = parts.ok_or(IndexError::CorruptedData)?;
    let text =
        |bytes: &[u8]| String::from_utf8(bytes.to_vec()).map_err(|_| IndexError::CorruptedData);
    Ok(StoredElementReference {
        source_id: text(source_id)?,
        element_id: text(element_id)?,
    })
}
