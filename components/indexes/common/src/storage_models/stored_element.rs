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

use std::sync::Arc;

use drasi_core::models::{Element, ElementMetadata, ElementReference, QueryJoin};

use super::{stored_value::StoredValueError, StoredValueMap};

#[derive(Clone, prost::Message, Hash)]
pub struct StoredElementReference {
    #[prost(string, tag = "1")]
    pub source_id: String,
    #[prost(string, tag = "2")]
    pub element_id: String,
}

#[derive(Clone, prost::Message)]
pub struct StoredElementMetadata {
    #[prost(message, required, tag = "1")]
    pub reference: StoredElementReference,

    #[prost(string, repeated, tag = "2")]
    pub labels: Vec<String>,

    #[prost(uint64, tag = "3")]
    pub effective_from: u64,
}

#[derive(Clone, ::prost::Message)]
pub struct StoredElementContainer {
    #[prost(oneof = "StoredElement", tags = "1, 2")]
    pub element: ::core::option::Option<StoredElement>,
}

impl StoredElementContainer {
    pub fn new(element: StoredElement) -> Self {
        StoredElementContainer {
            element: Some(element),
        }
    }
}

#[derive(Clone, ::prost::Oneof)]
pub enum StoredElement {
    #[prost(message, tag = "1")]
    Node(StoredNode),
    #[prost(message, tag = "2")]
    Relation(StoredRelation),
}

#[derive(Clone, prost::Message)]
pub struct StoredNode {
    #[prost(message, required, tag = "1")]
    pub metadata: StoredElementMetadata,
    #[prost(message, required, tag = "2")]
    pub properties: StoredValueMap,
}

#[derive(Clone, prost::Message)]
pub struct StoredRelation {
    #[prost(message, required, tag = "1")]
    pub metadata: StoredElementMetadata,
    #[prost(message, required, tag = "2")]
    pub properties: StoredValueMap,
    #[prost(message, required, tag = "3")]
    pub in_node: StoredElementReference,
    #[prost(message, required, tag = "4")]
    pub out_node: StoredElementReference,
}

impl StoredElement {
    pub fn get_reference(&self) -> &StoredElementReference {
        match self {
            StoredElement::Node(e) => &e.metadata.reference,
            StoredElement::Relation(e) => &e.metadata.reference,
        }
    }

    pub fn get_effective_from(&self) -> u64 {
        match self {
            StoredElement::Node(e) => e.metadata.effective_from,
            StoredElement::Relation(e) => e.metadata.effective_from,
        }
    }

    pub fn get_metadata(&self) -> &StoredElementMetadata {
        match self {
            StoredElement::Node(e) => &e.metadata,
            StoredElement::Relation(e) => &e.metadata,
        }
    }

    /// The two virtual relations a query join adds between two joined nodes:
    /// `first` to `second`, then `second` to `first`.
    pub fn join_relations(
        join: &QueryJoin,
        first: &StoredElementReference,
        second: &StoredElementReference,
        effective_from: u64,
    ) -> [StoredElement; 2] {
        let relation = |in_node: &StoredElementReference, out_node: &StoredElementReference| {
            StoredElement::Relation(StoredRelation {
                metadata: StoredElementMetadata {
                    reference: StoredElementReference::join_virtual(join, in_node, out_node),
                    labels: vec![join.id.clone()],
                    effective_from,
                },
                in_node: in_node.clone(),
                out_node: out_node.clone(),
                properties: StoredValueMap::new(),
            })
        };
        [relation(first, second), relation(second, first)]
    }
}

impl StoredElementReference {
    /// The reference of the virtual relation a query join creates from
    /// `in_node` to `out_node`.
    pub fn join_virtual(
        join: &QueryJoin,
        in_node: &StoredElementReference,
        out_node: &StoredElementReference,
    ) -> StoredElementReference {
        StoredElementReference {
            source_id: "$join".to_string(),
            element_id: join.relationship_id(
                &in_node.source_id,
                &in_node.element_id,
                &out_node.source_id,
                &out_node.element_id,
            ),
        }
    }
}

impl From<&ElementReference> for StoredElementReference {
    fn from(reference: &ElementReference) -> Self {
        StoredElementReference {
            source_id: reference.namespace.to_string(),
            element_id: reference.element_id.to_string(),
        }
    }
}

impl From<&ElementMetadata> for StoredElementMetadata {
    fn from(metadata: &ElementMetadata) -> Self {
        let r = &metadata.reference;
        StoredElementMetadata {
            reference: r.into(),
            labels: metadata.labels.iter().map(|l| l.to_string()).collect(),
            effective_from: metadata.effective_from,
        }
    }
}

impl TryFrom<&Element> for StoredElement {
    type Error = StoredValueError;

    fn try_from(element: &Element) -> Result<Self, Self::Error> {
        Ok(match element {
            Element::Node {
                metadata,
                properties,
            } => StoredElement::Node(StoredNode {
                metadata: metadata.into(),
                properties: properties.try_into()?,
            }),
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => StoredElement::Relation(StoredRelation {
                metadata: metadata.into(),
                in_node: in_node.into(),
                out_node: out_node.into(),
                properties: properties.try_into()?,
            }),
        })
    }
}

impl From<StoredElementReference> for ElementReference {
    fn from(val: StoredElementReference) -> Self {
        ElementReference {
            namespace: Arc::from(val.source_id),
            element_id: Arc::from(val.element_id),
        }
    }
}

impl From<StoredElementMetadata> for ElementMetadata {
    fn from(val: StoredElementMetadata) -> Self {
        ElementMetadata {
            reference: val.reference.into(),
            labels: val.labels.iter().map(|l| Arc::from(l.as_str())).collect(),
            effective_from: val.effective_from,
        }
    }
}

impl TryFrom<StoredElement> for Element {
    type Error = StoredValueError;

    fn try_from(val: StoredElement) -> Result<Self, Self::Error> {
        Ok(match val {
            StoredElement::Node(e) => Element::Node {
                metadata: e.metadata.into(),
                properties: e.properties.try_into()?,
            },
            StoredElement::Relation(e) => Element::Relation {
                metadata: e.metadata.into(),
                in_node: e.in_node.into(),
                out_node: e.out_node.into(),
                properties: e.properties.try_into()?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::stored_value::{StoredValue, StoredValueContainer};
    use super::*;
    use chrono::NaiveDate;
    use drasi_core::models::{ElementPropertyMap, ElementValue};
    use prost::Message;

    fn metadata(id: &str) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference {
                namespace: Arc::from("source"),
                element_id: Arc::from(id),
            },
            labels: Arc::from([Arc::<str>::from("Label")]),
            effective_from: 42,
        }
    }

    fn rich_properties() -> ElementPropertyMap {
        let mut properties = ElementPropertyMap::new();
        properties.insert(
            "local",
            ElementValue::LocalDateTime(
                NaiveDate::from_ymd_opt(2024, 6, 15)
                    .unwrap()
                    .and_hms_nano_opt(10, 30, 45, 123_456_789)
                    .unwrap(),
            ),
        );
        properties.insert("nested", ElementValue::List(vec![ElementValue::Null]));
        properties
    }

    #[test]
    fn element_roundtrip_through_container_bytes() {
        let elements = [
            Element::Node {
                metadata: metadata("n1"),
                properties: rich_properties(),
            },
            Element::Relation {
                metadata: metadata("r1"),
                in_node: metadata("n1").reference,
                out_node: metadata("n2").reference,
                properties: rich_properties(),
            },
        ];

        for element in elements {
            let container = StoredElementContainer::new(StoredElement::try_from(&element).unwrap());
            let decoded = StoredElementContainer::decode(container.encode_to_vec().as_slice())
                .unwrap()
                .element
                .unwrap();
            assert_eq!(Element::try_from(decoded).unwrap(), element);
        }
    }

    #[test]
    fn corrupt_property_fails_element_conversion() {
        let mut stored = StoredElement::try_from(&Element::Node {
            metadata: metadata("n1"),
            properties: rich_properties(),
        })
        .unwrap();
        let StoredElement::Node(node) = &mut stored else {
            panic!("expected node");
        };
        node.properties.values.insert(
            "bad".to_string(),
            StoredValueContainer {
                value: Some(StoredValue::Typed(vec![0xff; 8])),
            },
        );

        assert!(Element::try_from(stored).is_err());
    }
}
