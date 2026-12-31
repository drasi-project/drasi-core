// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change of the contract as the engine reads it.

use std::sync::Arc;

use drasi_contracts::contract::prelude::*;
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};

/// A change of the record. The IN port is a part of the identity of an item: the
/// same id through two ports is two items.
///
/// A row is a node here. Its label is the one that its sender names, and its id is
/// the key that its sender gives it.
pub(super) fn source_change(
    record: &Record,
    change: &Change,
    time: SourceTime,
) -> Result<SourceChange> {
    let port = record.port();
    let reference = |id: &str| ElementReference::new(port, id);
    let metadata = |labels: Arc<[Arc<str>]>| ElementMetadata {
        reference: reference(change.id()),
        labels,
        effective_from: time.as_millis(),
    };
    let element = match change.item() {
        // The engine finds the item by its id.
        None => {
            return Ok(SourceChange::Delete {
                metadata: metadata(Arc::new([])),
            })
        }
        Some(Item::Node(node)) => Element::Node {
            metadata: metadata(node.labels().map(Arc::from).collect()),
            properties: node.properties().as_ref().clone(),
        },
        Some(Item::Relation(relation)) => Element::Relation {
            metadata: metadata(Arc::new([relation.label().into()])),
            in_node: reference(relation.from_id()),
            out_node: reference(relation.to_id()),
            properties: relation.properties().as_ref().clone(),
        },
        Some(Item::Row(row)) => {
            let label = record.row_label().ok_or_else(|| {
                Error::permanent(format!(
                    "`{port}`: the sender names no label for its rows, so no pattern can \
                     match the row `{}`",
                    row.id()
                ))
            })?;
            Element::Node {
                metadata: metadata(Arc::new([label.into()])),
                properties: row.properties().as_ref().clone(),
            }
        }
    };
    Ok(if change.is_insert() {
        SourceChange::Insert { element }
    } else {
        SourceChange::Replace { element }
    })
}
