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

use std::{collections::HashMap, pin::Pin, sync::Arc};

use async_trait::async_trait;
use futures_core::Stream;
use serde::{Deserialize, Serialize};

use crate::models::{Element, ElementReference, ElementTimestamp, QueryJoin, TimestampRange};

use super::IndexError;

/// One element read from an index, or the index's error.
pub type ElementResult = Result<Arc<Element>, IndexError>;
/// A stream of elements read from an index.
pub type ElementStream = Pin<Box<dyn Stream<Item = ElementResult> + Send>>;

/// A synthetic join and the nonempty match slots in which its relationship is used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexJoin {
    /// The synthetic join.
    pub join: Arc<QueryJoin>,
    /// The match slots that use the join's relation.
    pub slots: Vec<usize>,
}

/// Synthetic joins grouped by the label of their key elements, each with its
/// match slots.
pub type IndexJoinsByLabel = HashMap<String, Vec<(Arc<QueryJoin>, Vec<usize>)>>;

/// Groups configured joins by their source element labels, preserving key order
/// and repeated keys within each label.
pub fn index_joins_by_label(joins: &[IndexJoin]) -> Result<IndexJoinsByLabel, IndexError> {
    let mut result = IndexJoinsByLabel::new();
    for spec in joins {
        if spec.slots.is_empty() {
            return Err(IndexError::other(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "an indexed join must have at least one match slot",
            )));
        }
        for key in &spec.join.keys {
            result
                .entry(key.label.clone())
                .or_default()
                .push((spec.join.clone(), spec.slots.clone()));
        }
    }
    Ok(result)
}

/// The current graph elements a query has matched, by identity and by match
/// slot.
///
/// The namespace and the ID of an element, and the label and the property of a join key,
/// can hold any characters. A store keeps two of them apart also when their parts join
/// to one text.
#[async_trait]
pub trait ElementIndex: Send + Sync {
    /// Returns the current version of an element.
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError>;
    /// Stores an element and the match slots it fills.
    ///
    /// The element takes the place of the one that [`get_element`](Self::get_element)
    /// returns now, in the synthetic joins too: an earlier change of the same session
    /// counts. A synthetic join connects the nodes whose key values are equal, as
    /// [`ElementValue`](crate::models::ElementValue) defines it.
    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError>;
    /// Deletes an element.
    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError>;
    /// Returns an element if it fills `slot`.
    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError>;
    /// Enumerates the current elements matching a slot, including this session's writes.
    /// Disconnected MATCH components require this capability.
    async fn get_slot_elements(&self, _slot: usize) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }
    /// Returns the elements of `slot` connected inbound to `inbound_ref`.
    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError>;
    /// Returns the elements of `slot` connected outbound to `outbound_ref`.
    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError>;
    /// Removes every element, also those that the open session stored. The configured
    /// joins stay, and so does the archive.
    ///
    /// During a session it is a write of the session: the reads that follow find
    /// nothing, and a rollback brings every element back. With no session open it acts
    /// at once.
    async fn clear(&self) -> Result<(), IndexError>;

    /// Configures synthetic joins before evaluation; failures must stop construction.
    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError>;
}

/// Past versions of graph elements, for temporal reads such as `past()`.
///
/// A read gives versions of the element that it asks for only. An element that has no
/// version at a time has none, whatever its neighbours in the store have.
///
/// An element has one version for each time: when it is stored again with the effective
/// time of a version, it takes the place of that version. The last write wins, whether
/// the version is of the open session or of an earlier one.
#[async_trait]
pub trait ElementArchiveIndex: Send + Sync {
    /// Returns the version of an element that was current at `time`: `None` before its
    /// first version.
    async fn get_element_as_at(
        &self,
        element_ref: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Arc<Element>>, IndexError>;
    /// Returns the versions of an element within a time range.
    async fn get_element_versions(
        &self,
        element_ref: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<ElementStream, IndexError>;
    /// Removes every archived version, also those that the open session stored. The
    /// current elements stay. It belongs to the open session as
    /// [`ElementIndex::clear`] does.
    async fn clear(&self) -> Result<(), IndexError>;
}
