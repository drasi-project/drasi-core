// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One node, as the data of a component.

use std::sync::Arc;

use drasi_core::{
    interface::IndexSet,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
};

fn node() -> ElementReference {
    ElementReference::new("source", "node")
}

/// Commits the node. Its time tells one write from another.
pub async fn commit_node(indexes: &IndexSet, time: u64) {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: node(),
            labels: Arc::from([]),
            effective_from: time,
        },
        properties: ElementPropertyMap::new(),
    };
    indexes.session_control.begin().await.expect("begin");
    let written = indexes.element_index.set_element(&element, &vec![]).await;
    written.expect("write the node");
    indexes.session_control.commit().await.expect("commit");
}

/// The time of the node that is committed.
pub async fn committed_node(indexes: &IndexSet) -> Option<u64> {
    indexes.session_control.begin().await.expect("begin");
    let found = indexes.element_index.get_element(&node()).await;
    indexes.session_control.rollback().expect("roll back");
    found
        .expect("read the node")
        .map(|node| node.effective_from())
}
