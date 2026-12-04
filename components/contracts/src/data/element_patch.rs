// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Property-level update of a graph [`Element`].
//!
//! An [`ElementPatch`] carries the metadata and relation endpoints of the new
//! element version together with the properties to set and the names of the
//! properties to remove. Properties that are named in neither place stay
//! unchanged. The helper performs no I/O and makes no completeness or snapshot
//! claim. Change ordering, timestamp admission, transactions, publication and
//! source or query runtime policy belong to the caller.

use std::collections::BTreeSet;

use drasi_core_types::models::{Element, ElementPropertyMap, ElementReference};
use serde::{Deserialize, Serialize};

use crate::data::element_image::{ElementImage, ElementImageError};
use crate::wire::binary_codec::{
    decode_bounded_messagepack, encode_bounded_messagepack, BinaryEnvelopeCodecError,
};

/// Whether an element is a node or a relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementPatchKind {
    /// A graph node.
    Node,
    /// A directed relation.
    Relation,
}

impl ElementPatchKind {
    fn of_image(image: &ElementImage) -> Self {
        match image {
            ElementImage::Node { .. } => Self::Node,
            ElementImage::Relation { .. } => Self::Relation,
        }
    }

    fn of_element(element: &Element) -> Self {
        match element {
            Element::Node { .. } => Self::Node,
            Element::Relation { .. } => Self::Relation,
        }
    }
}

impl std::fmt::Display for ElementPatchKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Node => "node",
            Self::Relation => "relation",
        })
    }
}

/// Failure to build, encode, decode or apply an [`ElementPatch`].
#[derive(Debug, thiserror::Error)]
pub enum ElementPatchError {
    /// The patch image holds an invalid or unrepresentable property.
    #[error("element patch image is invalid: {0}")]
    Image(#[from] ElementImageError),
    /// A property is both set and removed.
    #[error("element patch for {element} both sets and removes property {property:?}")]
    ConflictingProperty {
        /// Element the patch targets.
        element: ElementReference,
        /// Name of the property named in both places.
        property: String,
    },
    /// The patch targets a different element than the base.
    #[error("element patch for {patch} cannot be applied to base element {base}")]
    ReferenceMismatch {
        /// Reference of the supplied base element.
        base: ElementReference,
        /// Reference the patch targets.
        patch: ElementReference,
    },
    /// The patch and the base are not the same kind of element.
    #[error("element patch for {element} is a {patch} but the base element is a {base}")]
    KindMismatch {
        /// Element the patch targets.
        element: ElementReference,
        /// Kind of the supplied base element.
        base: ElementPatchKind,
        /// Kind of the patch.
        patch: ElementPatchKind,
    },
    /// The MessagePack frame is malformed, truncated, oversized or has trailing data.
    #[error(transparent)]
    Codec(#[from] BinaryEnvelopeCodecError),
}

/// Property-level update of one node or relation.
///
/// The image carries the new metadata and relation endpoints exactly as a
/// `SourceChange::Update`-style element would. Its property map is a **patch**,
/// not the full record: every entry is a property to set, and absence means
/// "unchanged". Setting a property to `Null` stores `Null`; it does not remove
/// the property. Removal is expressed only by the separate removal set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementPatch {
    image: ElementImage,
    remove: BTreeSet<String>,
}

impl ElementPatch {
    /// Builds a validated patch from the image of properties to set and the
    /// names of properties to remove.
    pub fn try_new(
        image: ElementImage,
        remove: BTreeSet<String>,
    ) -> Result<Self, ElementPatchError> {
        let patch = Self { image, remove };
        patch.validate()?;
        Ok(patch)
    }

    /// Builds a patch from a normal update element: every property of the
    /// element is set and nothing is removed.
    #[cfg(test)]
    pub(crate) fn from_update_element(element: &Element) -> Result<Self, ElementPatchError> {
        Self::try_new(ElementImage::try_from(element)?, BTreeSet::new())
    }

    /// Returns the new metadata and relation endpoints, with the properties to set.
    ///
    /// The property map of this image is a patch, not the full record.
    pub fn image(&self) -> &ElementImage {
        &self.image
    }

    /// Names of the properties to remove.
    pub fn removed_properties(&self) -> &BTreeSet<String> {
        &self.remove
    }

    /// Returns the reference of the targeted element.
    pub fn reference(&self) -> &ElementReference {
        &self.image.metadata().reference
    }

    /// Checks that every set value is valid and no property is both set and removed.
    pub fn validate(&self) -> Result<(), ElementPatchError> {
        self.image.validate()?;
        let set = self.image.properties();
        if let Some(property) = self.remove.iter().find(|name| set.contains_key(*name)) {
            return Err(ElementPatchError::ConflictingProperty {
                element: self.reference().clone(),
                property: property.clone(),
            });
        }
        Ok(())
    }

    /// Encodes as one named MessagePack value of at most `limit` bytes.
    ///
    /// The patch is validated first, so an invalid patch is never written.
    pub fn encode(&self, limit: usize) -> Result<Vec<u8>, ElementPatchError> {
        self.validate()?;
        Ok(encode_bounded_messagepack(self, limit)?)
    }

    /// Decodes one patch of at most `limit` bytes.
    ///
    /// Truncated input, trailing bytes, invalid property values and a property
    /// that is both set and removed are rejected.
    pub fn decode(bytes: &[u8], limit: usize) -> Result<Self, ElementPatchError> {
        let patch: Self = decode_bounded_messagepack(bytes, limit)?;
        patch.validate()?;
        Ok(patch)
    }

    /// Produces the element after the patch.
    ///
    /// With a base, the base must be the same element reference and kind. The
    /// result keeps the base properties except those removed, then sets the
    /// patch properties; metadata and relation endpoints come from the patch.
    ///
    /// Without a base, the result is the element built from the properties to
    /// set; removing a property that is absent is a no-op. Neither case claims
    /// that the result is a complete record.
    pub fn apply_to(&self, base: Option<&Element>) -> Result<Element, ElementPatchError> {
        self.validate()?;
        let patch = Element::try_from(&self.image)?;
        let Some(base) = base else {
            return Ok(patch);
        };

        if base.reference() != self.reference() {
            return Err(ElementPatchError::ReferenceMismatch {
                base: base.reference().clone(),
                patch: self.reference().clone(),
            });
        }
        let base_kind = ElementPatchKind::of_element(base);
        let patch_kind = ElementPatchKind::of_image(&self.image);
        if base_kind != patch_kind {
            return Err(ElementPatchError::KindMismatch {
                element: self.reference().clone(),
                base: base_kind,
                patch: patch_kind,
            });
        }

        let mut properties = ElementPropertyMap::new();
        for (name, value) in base
            .properties()
            .map_iter(|name, value| (name.clone(), value.clone()))
        {
            if !self.remove.contains(&*name) {
                properties.insert(&name, value);
            }
        }
        for (name, value) in patch
            .properties()
            .map_iter(|name, value| (name.clone(), value.clone()))
        {
            properties.insert(&name, value);
        }

        Ok(match patch {
            Element::Node { metadata, .. } => Element::Node {
                metadata,
                properties,
            },
            Element::Relation {
                metadata,
                in_node,
                out_node,
                ..
            } => Element::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            },
        })
    }
}

#[cfg(test)]
mod tests;
