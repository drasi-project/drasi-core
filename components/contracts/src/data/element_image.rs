// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Canonical, lossless data image of a graph [`Element`].
//!
//! An [`ElementImage`] carries the element's metadata, relation endpoints and
//! every property as a [`DataValue`] produced by the shared `core-types` codec.
//! Conversions never evaluate expressions, infer metadata or substitute
//! defaults: a property that cannot be represented is reported by name.

use std::collections::BTreeMap;

use drasi_core_types::{
    data_value::{DataValue, DataValueError},
    evaluation::variable_value::VariableValue,
    models::{
        ConversionError, Element, ElementMetadata, ElementPropertyMap, ElementReference,
        ElementValue,
    },
};
use serde::{Deserialize, Serialize};

use crate::wire::binary_codec::{
    decode_bounded_messagepack, encode_bounded_messagepack, BinaryEnvelopeCodecError,
};

/// Failure to convert, encode or decode an [`ElementImage`].
#[derive(Debug, thiserror::Error)]
pub enum ElementImageError {
    /// A property of the source element has no data form.
    #[error("element property {property:?} cannot be encoded: {source}")]
    EncodeProperty {
        /// Name of the offending property.
        property: String,
        /// Reason the value cannot be encoded.
        #[source]
        source: DataValueError,
    },
    /// A property of the image is not a valid data value.
    #[error("element image property {property:?} is not a valid data value: {source}")]
    InvalidProperty {
        /// Name of the offending property.
        property: String,
        /// Reason the value is invalid.
        #[source]
        source: DataValueError,
    },
    /// A valid property value has no element property representation.
    #[error("element image property {property:?} cannot be stored as an element property")]
    UnrepresentableProperty {
        /// Name of the offending property.
        property: String,
        #[source]
        source: ConversionError,
    },
    /// The MessagePack frame is malformed, truncated, oversized or has trailing data.
    #[error(transparent)]
    Codec(#[from] BinaryEnvelopeCodecError),
}

/// Lossless data form of a node or relation.
///
/// Property names, labels, identity, effective time and relation direction
/// are kept exactly as stored on the [`Element`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ElementImage {
    /// A graph node.
    Node {
        /// Identity, labels and effective time.
        metadata: ElementMetadata,
        /// Every property, keyed by name.
        properties: BTreeMap<String, DataValue>,
    },
    /// A directed relation.
    Relation {
        /// Identity, labels and effective time.
        metadata: ElementMetadata,
        /// Start node: `(in_node)-[relation]->(out_node)`.
        in_node: ElementReference,
        /// End node: `(in_node)-[relation]->(out_node)`.
        out_node: ElementReference,
        /// Every property, keyed by name.
        properties: BTreeMap<String, DataValue>,
    },
}

impl ElementImage {
    /// Returns the element's identity, labels and effective time.
    pub fn metadata(&self) -> &ElementMetadata {
        match self {
            Self::Node { metadata, .. } | Self::Relation { metadata, .. } => metadata,
        }
    }

    /// Properties keyed by name.
    pub fn properties(&self) -> &BTreeMap<String, DataValue> {
        match self {
            Self::Node { properties, .. } | Self::Relation { properties, .. } => properties,
        }
    }

    /// Checks that every property is a valid data value.
    pub fn validate(&self) -> Result<(), ElementImageError> {
        for (property, value) in self.properties() {
            value
                .clone()
                .decode()
                .map_err(|source| ElementImageError::InvalidProperty {
                    property: property.clone(),
                    source,
                })?;
        }
        Ok(())
    }

    /// Encodes as one named MessagePack value of at most `limit` bytes.
    ///
    /// The image is validated first, so an invalid value is never written.
    pub fn encode(&self, limit: usize) -> Result<Vec<u8>, ElementImageError> {
        self.validate()?;
        Ok(encode_bounded_messagepack(self, limit)?)
    }

    /// Decodes one image of at most `limit` bytes.
    ///
    /// Collection lengths are checked against the remaining input before any
    /// allocation. Truncated input, trailing bytes and invalid property values
    /// are rejected.
    pub fn decode(bytes: &[u8], limit: usize) -> Result<Self, ElementImageError> {
        let image: Self = decode_bounded_messagepack(bytes, limit)?;
        image.validate()?;
        Ok(image)
    }
}

impl TryFrom<&Element> for ElementImage {
    type Error = ElementImageError;

    fn try_from(element: &Element) -> Result<Self, Self::Error> {
        Ok(match element {
            Element::Node {
                metadata,
                properties,
            } => Self::Node {
                metadata: metadata.clone(),
                properties: encode_properties(properties)?,
            },
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => Self::Relation {
                metadata: metadata.clone(),
                in_node: in_node.clone(),
                out_node: out_node.clone(),
                properties: encode_properties(properties)?,
            },
        })
    }
}

impl TryFrom<Element> for ElementImage {
    type Error = ElementImageError;

    fn try_from(element: Element) -> Result<Self, Self::Error> {
        Self::try_from(&element)
    }
}

impl TryFrom<ElementImage> for Element {
    type Error = ElementImageError;

    fn try_from(image: ElementImage) -> Result<Self, Self::Error> {
        Ok(match image {
            ElementImage::Node {
                metadata,
                properties,
            } => Element::Node {
                metadata,
                properties: decode_properties(properties)?,
            },
            ElementImage::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => Element::Relation {
                metadata,
                in_node,
                out_node,
                properties: decode_properties(properties)?,
            },
        })
    }
}

impl TryFrom<&ElementImage> for Element {
    type Error = ElementImageError;

    fn try_from(image: &ElementImage) -> Result<Self, Self::Error> {
        Self::try_from(image.clone())
    }
}

fn encode_properties(
    properties: &ElementPropertyMap,
) -> Result<BTreeMap<String, DataValue>, ElementImageError> {
    properties
        .map_iter(|name, value| (name.to_string(), VariableValue::from(value)))
        .map(|(property, value)| match DataValue::encode(&value) {
            Ok(value) => Ok((property, value)),
            Err(source) => Err(ElementImageError::EncodeProperty { property, source }),
        })
        .collect()
}

fn decode_properties(
    properties: BTreeMap<String, DataValue>,
) -> Result<ElementPropertyMap, ElementImageError> {
    let mut decoded = ElementPropertyMap::new();
    for (property, value) in properties {
        let value = match value.decode() {
            Ok(value) => value,
            Err(source) => return Err(ElementImageError::InvalidProperty { property, source }),
        };
        let value: ElementValue = match (&value).try_into() {
            Ok(value) => value,
            Err(source) => {
                return Err(ElementImageError::UnrepresentableProperty { property, source })
            }
        };
        decoded.insert(&property, value);
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests;
