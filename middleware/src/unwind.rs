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
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use async_trait::async_trait;
use drasi_core_types::{
    interface::{
        ElementIndex, MiddlewareError, MiddlewareSetupError, SourceMiddleware,
        SourceMiddlewareFactory,
    },
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use serde::Deserialize;
use serde_json::Value;

use crate::common::JsonPathExpression;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnwindMapping {
    selector: JsonPathExpression,
    label: String,
    key: Option<JsonPathExpression>,
    relation: Option<String>,
    condition: Option<JsonPathExpression>,
}

impl UnwindMapping {
    fn is_met_by(&self, parent: &Value) -> bool {
        let condition = self.condition.as_ref();
        condition.is_none_or(|condition| condition.execute_one(parent).is_some())
    }

    fn item_id(&self, index: usize, item: &Value) -> String {
        match &self.key {
            Some(key) => match key.execute_one(item) {
                Some(id) => match id.as_str() {
                    Some(id) => id.to_string(),
                    None => index.to_string(),
                },
                None => index.to_string(),
            },
            None => index.to_string(),
        }
    }
}

pub struct Unwind {
    mappings: HashMap<String, Vec<UnwindMapping>>,
}

#[async_trait]
impl SourceMiddleware for Unwind {
    async fn process(
        &self,
        source_change: SourceChange,
        element_index: &dyn ElementIndex,
    ) -> Result<Vec<SourceChange>, MiddlewareError> {
        let metadata = match &source_change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => {
                element.metadata()
            }
            SourceChange::Update { element, .. } => element.metadata(),
            SourceChange::Delete { metadata } => metadata,
            SourceChange::Future { .. } => return Ok(vec![source_change]),
        };

        let mut results = Vec::new();

        // The index holds the parent as last admitted, which is the view dropped
        // children are resolved against. A changed label also visits the old
        // label's mappings, whose children are all gone.
        let old_parent = match &source_change {
            SourceChange::Replace { .. } | SourceChange::Update { .. } => element_index
                .get_element(&metadata.reference)
                .await
                .map_err(MiddlewareError::IndexError)?,
            _ => None,
        };
        let mut labels: Vec<(Arc<str>, bool)> = metadata
            .labels
            .iter()
            .map(|label| (label.clone(), true))
            .collect();
        if let Some(old) = &old_parent {
            labels.extend(
                old.metadata()
                    .labels
                    .iter()
                    .filter(|label| !metadata.labels.contains(label))
                    .map(|label| (label.clone(), false)),
            );
        }

        for (label, in_new_labels) in labels {
            let mappings = match self.mappings.get(&label.to_string()) {
                Some(mapping) => mapping,
                None => continue,
            };

            let (new_element_obj, old_element): (Option<Value>, _) = match &source_change {
                SourceChange::Insert { element } => (Some(element.into()), None),
                SourceChange::Replace { element } => {
                    (in_new_labels.then(|| element.into()), old_parent.clone())
                }
                // An update leaves the properties it omits unchanged, so children
                // are selected from the parent it produces: the old parent merged
                // with the patch. A property it removes selects no children.
                SourceChange::Update {
                    element,
                    removed_properties,
                } => {
                    let new_element_obj = in_new_labels.then(|| match &old_parent {
                        Some(old) => (&merge_update(element, old, removed_properties)).into(),
                        None => element.into(),
                    });
                    (new_element_obj, old_parent.clone())
                }
                SourceChange::Delete { metadata } => {
                    match element_index.get_element(&metadata.reference).await {
                        Ok(Some(element)) => (None, Some(element)),
                        Ok(None) => continue,
                        Err(e) => {
                            return Err(MiddlewareError::IndexError(e));
                        }
                    }
                }
                _ => continue,
            };

            let old_element_obj: Option<Value> = old_element.map(|x| x.as_ref().into());

            for mapping in mappings {
                // The children in the order of the list, and then those that are gone.
                let mut children: Vec<(String, Vec<SourceChange>)> = Vec::new();
                let mut places: HashMap<String, usize> = HashMap::new();

                if let Some(new_obj) = &new_element_obj {
                    // A parent that does not meet the condition has no children, and those
                    // of its earlier form are gone.
                    let selected = if mapping.is_met_by(new_obj) {
                        mapping.selector.execute(new_obj)
                    } else {
                        Vec::new()
                    };

                    let old_items: HashMap<String, Value> = match (&source_change, &old_element_obj)
                    {
                        (SourceChange::Update { .. }, Some(old_obj)) => mapping
                            .selector
                            .execute(old_obj)
                            .into_iter()
                            .enumerate()
                            .map(|(index, obj)| (mapping.item_id(index, &obj), obj))
                            .collect(),
                        _ => HashMap::new(),
                    };

                    for (index, obj) in selected.iter().enumerate() {
                        let mut new_metadata = metadata.clone();

                        let item_id = mapping.item_id(index, obj);

                        let mut item_source_changes = Vec::new();

                        new_metadata.reference.element_id = Arc::from(format_item_id(
                            &mapping.selector.expression,
                            &metadata.reference.element_id,
                            &item_id,
                        ));
                        new_metadata.labels = Arc::from(vec![Arc::from(mapping.label.clone())]);

                        let properties = match obj.as_object() {
                            Some(obj) => obj.into(),
                            None => ElementPropertyMap::new(),
                        };

                        let relation = match &mapping.relation {
                            Some(rel_label) => Some(Element::Relation {
                                metadata: ElementMetadata {
                                    reference: ElementReference::new(
                                        &new_metadata.reference.namespace,
                                        &format_relation_id(&new_metadata.reference.element_id),
                                    ),
                                    labels: Arc::new([Arc::from(rel_label.as_str())]),
                                    effective_from: new_metadata.effective_from,
                                },
                                properties: ElementPropertyMap::new(),
                                out_node: new_metadata.reference.clone(),
                                in_node: metadata.reference.clone(),
                            }),
                            None => None,
                        };

                        match &source_change {
                            SourceChange::Insert { .. } => {
                                item_source_changes.push(SourceChange::Insert {
                                    element: Element::Node {
                                        metadata: new_metadata,
                                        properties,
                                    },
                                });
                                if let Some(rel) = relation {
                                    item_source_changes.push(SourceChange::Insert { element: rel });
                                }
                            }
                            SourceChange::Replace { .. } => {
                                item_source_changes.push(SourceChange::Replace {
                                    element: Element::Node {
                                        metadata: new_metadata,
                                        properties,
                                    },
                                });
                                if let Some(rel) = relation {
                                    item_source_changes
                                        .push(SourceChange::Replace { element: rel });
                                }
                            }
                            SourceChange::Update { .. } => {
                                let removed_properties: BTreeSet<String> = old_items
                                    .get(&item_id)
                                    .and_then(Value::as_object)
                                    .map(|old| {
                                        old.keys()
                                            .filter(|name| !properties.contains_key(name))
                                            .cloned()
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                item_source_changes.push(SourceChange::Update {
                                    element: Element::Node {
                                        metadata: new_metadata,
                                        properties,
                                    },
                                    removed_properties,
                                });
                                if let Some(rel) = relation {
                                    item_source_changes.push(SourceChange::update(rel));
                                }
                            }
                            SourceChange::Delete { .. } => {
                                item_source_changes.push(SourceChange::Delete {
                                    metadata: new_metadata,
                                });
                                if let Some(rel) = relation {
                                    item_source_changes.push(SourceChange::Delete {
                                        metadata: rel.metadata().clone(),
                                    });
                                }
                            }
                            _ => {}
                        }

                        // The last of several entries with one key counts.
                        match places.get(&item_id) {
                            Some(place) => children[*place].1 = item_source_changes,
                            None => {
                                places.insert(item_id.clone(), children.len());
                                children.push((item_id, item_source_changes));
                            }
                        }
                    }
                }

                if let Some(old_obj) = &old_element_obj {
                    if !mapping.is_met_by(old_obj) {
                        continue;
                    }

                    let selected = mapping.selector.execute(old_obj);

                    for (index, obj) in selected.iter().enumerate() {
                        let item_id = mapping.item_id(index, obj);

                        if places.contains_key(&item_id) {
                            continue;
                        }

                        let mut item_source_changes = Vec::new();

                        let child_id = format_item_id(
                            &mapping.selector.expression,
                            &metadata.reference.element_id,
                            &item_id,
                        );

                        item_source_changes.push(SourceChange::Delete {
                            metadata: ElementMetadata {
                                reference: ElementReference::new(
                                    &metadata.reference.namespace,
                                    &child_id,
                                ),
                                labels: Arc::new([Arc::from(mapping.label.clone())]),
                                effective_from: metadata.effective_from,
                            },
                        });

                        if let Some(rel_label) = &mapping.relation {
                            item_source_changes.push(SourceChange::Delete {
                                metadata: ElementMetadata {
                                    reference: ElementReference::new(
                                        &metadata.reference.namespace,
                                        &format_relation_id(&child_id),
                                    ),
                                    labels: Arc::new([Arc::from(rel_label.as_str())]),
                                    effective_from: metadata.effective_from,
                                },
                            });
                        }

                        places.insert(item_id.clone(), children.len());
                        children.push((item_id, item_source_changes));
                    }
                }

                for (_, changes) in children {
                    results.extend(changes);
                }
            }
        }

        results.push(source_change);
        Ok(results)
    }
}

/// Returns the element an update produces: `patch` with the properties of `old`
/// that it omits, except the names in `removed`.
fn merge_update(patch: &Element, old: &Element, removed: &BTreeSet<String>) -> Element {
    let mut merged = patch.clone();
    match &mut merged {
        Element::Node { properties, .. } | Element::Relation { properties, .. } => {
            properties.merge_except(old.properties(), removed);
        }
    }
    merged
}

fn format_item_id(expression: &str, parent_id: &str, item_id: &str) -> String {
    format!("$unwind-{expression}-{parent_id}-{item_id}")
}

fn format_relation_id(child_id: &str) -> String {
    format!("{child_id}$rel")
}

pub struct UnwindFactory {}

impl Default for UnwindFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl UnwindFactory {
    pub fn new() -> Self {
        UnwindFactory {}
    }
}

impl SourceMiddlewareFactory for UnwindFactory {
    fn name(&self) -> String {
        "unwind".to_string()
    }

    fn create(
        &self,
        config: &SourceMiddlewareConfig,
    ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        let cfg = Value::Object(config.config.clone());
        let mappings = match serde_json::from_value(cfg) {
            Ok(mappings) => mappings,
            Err(e) => {
                return Err(MiddlewareSetupError::InvalidConfiguration(format!(
                    "Invalid configuration: {e}"
                )))
            }
        };

        log::info!(
            "Unwind middleware {} mappings loaded: {:#?}",
            config.name,
            mappings
        );

        Ok(Arc::new(Unwind { mappings }))
    }
}
