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

//! Response parsing and element extraction.
//!
//! Extracts items from HTTP responses and maps them to Drasi graph elements
//! using the template engine.

use anyhow::{anyhow, Context, Result};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::Arc;

use super::config::{ElementMappingConfig, ElementType, OperationType};
use super::pagination;
use drasi_http_common::template::{BootstrapItemContext, TemplateEngine};

/// Extracts the items array from a response body at the configured items path.
pub(crate) fn extract_items(body: &JsonValue, items_path: &str) -> Result<Vec<JsonValue>> {
    // Use the shared path navigator that supports bracket notation and negative indexes
    let items_value = pagination::navigate_path(body, items_path).ok_or_else(|| {
        anyhow!("Items path '{items_path}' did not resolve to a value in response")
    })?;

    match items_value {
        JsonValue::Array(arr) => Ok(arr.clone()),
        // If it's a single object, wrap it in a vec
        other if other.is_object() => Ok(vec![other.clone()]),
        _ => Err(anyhow!(
            "Items path '{items_path}' did not resolve to an array or object"
        )),
    }
}

/// A mapped change result representing the operation to emit for an item.
pub(crate) enum MappedChange {
    /// Insert or Update — carries the full element.
    Upsert {
        element: Element,
        /// The mapping's operation is `update` rather than `insert`.
        update: bool,
    },
    /// Delete — only metadata (id + labels) is needed.
    Delete { metadata: ElementMetadata },
}

/// Maps a list of items to Drasi graph elements with the configured mappings.
#[cfg(test)]
pub(crate) fn map_items_to_elements(
    items: &[JsonValue],
    mappings: &[ElementMappingConfig],
    source_id: &drasi_plugin_sdk::types::ComponentId,
    engine: &TemplateEngine,
) -> Vec<Result<MappedChange>> {
    mapped_items(items, mappings, source_id, engine).collect()
}

/// Maps one item at a time so bounded snapshot readers can apply backpressure.
pub(crate) fn mapped_items<'a>(
    items: &'a [JsonValue],
    mappings: &'a [ElementMappingConfig],
    source_id: &'a drasi_plugin_sdk::types::ComponentId,
    engine: &'a TemplateEngine,
) -> impl Iterator<Item = Result<MappedChange>> + 'a {
    items.iter().enumerate().flat_map(move |(index, item)| {
        let context = BootstrapItemContext {
            item: item.clone(),
            index,
            source_id: source_id.clone(),
        };

        mappings
            .iter()
            .map(move |mapping| map_single_item(&context, mapping, source_id, engine))
    })
}

/// Maps a single item to a [`MappedChange`].
fn map_single_item(
    context: &BootstrapItemContext,
    mapping: &ElementMappingConfig,
    source_id: &drasi_plugin_sdk::types::ComponentId,
    engine: &TemplateEngine,
) -> Result<MappedChange> {
    let template = &mapping.template;
    let is_delete = mapping.operation == OperationType::Delete;

    // Render ID
    let id = engine
        .render_string(&template.id, context)
        .context("Failed to render element ID template")?;

    if id.is_empty() {
        return Err(anyhow!("Element ID rendered to empty string"));
    }

    // Render labels
    let mut labels = Vec::new();
    for label_template in &template.labels {
        let label = engine
            .render_string(label_template, context)
            .context("Failed to render label template")?;
        if !label.is_empty() {
            labels.push(Arc::from(label.as_str()));
        }
    }

    // For Delete operations, only metadata (id + labels) is needed — skip
    // property and relation endpoint rendering.
    if is_delete {
        let metadata = ElementMetadata {
            reference: ElementReference::new(source_id.as_str(), &id),
            labels: labels.into(),
            effective_from: 0,
        };
        return Ok(MappedChange::Delete { metadata });
    }

    // Render properties
    let properties = if let Some(ref props) = template.properties {
        let rendered = engine
            .render_properties(props, context)
            .context("Failed to render properties")?;
        json_map_to_element_properties(&rendered)?
    } else {
        ElementPropertyMap::new()
    };

    // Create element based on type
    let element = match mapping.element_type {
        ElementType::Node => {
            let metadata = ElementMetadata {
                reference: ElementReference::new(source_id.as_str(), &id),
                labels: labels.into(),
                effective_from: 0,
            };
            Element::Node {
                metadata,
                properties,
            }
        }
        ElementType::Relation => {
            let from_id = template
                .from
                .as_ref()
                .ok_or_else(|| anyhow!("Relation mapping requires 'from' template"))?;
            let to_id = template
                .to
                .as_ref()
                .ok_or_else(|| anyhow!("Relation mapping requires 'to' template"))?;

            let from_rendered = engine
                .render_string(from_id, context)
                .context("Failed to render 'from' template")?;
            let to_rendered = engine
                .render_string(to_id, context)
                .context("Failed to render 'to' template")?;

            let metadata = ElementMetadata {
                reference: ElementReference::new(source_id.as_str(), &id),
                labels: labels.into(),
                effective_from: 0,
            };

            Element::Relation {
                metadata,
                properties,
                in_node: ElementReference::new(source_id.as_str(), &from_rendered),
                out_node: ElementReference::new(source_id.as_str(), &to_rendered),
            }
        }
    };

    Ok(MappedChange::Upsert {
        element,
        update: mapping.operation == OperationType::Update,
    })
}

/// Converts a `HashMap<String, JsonValue>` to an `ElementPropertyMap` with the
/// shared converter (`ElementValue::from_external_json`): large unsigned
/// integers stay exact, and a value it cannot convert is an error rather than
/// a silently dropped property.
fn json_map_to_element_properties(map: &HashMap<String, JsonValue>) -> Result<ElementPropertyMap> {
    let mut props = ElementPropertyMap::new();
    for (key, value) in map {
        let value = ElementValue::from_external_json(value)
            .map_err(|_| anyhow!("property '{key}' is not a representable value"))?;
        props.insert(key.as_str(), value);
    }
    Ok(props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_extract_items_top_level_array() {
        let body = json!([{"id": "1"}, {"id": "2"}]);
        let items = extract_items(&body, "$").unwrap();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn test_extract_items_nested_path() {
        let body = json!({"data": [{"id": "1"}, {"id": "2"}]});
        let items = extract_items(&body, "$.data").unwrap();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn test_extract_items_deep_nested() {
        let body = json!({"response": {"results": [{"id": "1"}]}});
        let items = extract_items(&body, "$.response.results").unwrap();
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn test_map_items_to_nodes() {
        let items = vec![
            json!({"id": "1", "name": "Alice"}),
            json!({"id": "2", "name": "Bob"}),
        ];

        let mappings = vec![ElementMappingConfig {
            element_type: ElementType::Node,
            operation: Default::default(),
            template: super::super::config::ElementTemplate {
                id: "{{item.id}}".to_string(),
                labels: vec!["User".to_string()],
                properties: Some(json!({"name": "{{item.name}}"})),
                from: None,
                to: None,
            },
        }];

        let engine = TemplateEngine::new();
        let results = map_items_to_elements(
            &items,
            &mappings,
            &drasi_plugin_sdk::types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            &engine,
        );
        assert_eq!(results.len(), 2);

        let mapped = results[0].as_ref().unwrap();
        match mapped {
            MappedChange::Upsert { element, .. } => match element {
                Element::Node { metadata, .. } => {
                    assert_eq!(&*metadata.reference.element_id, "1");
                    assert_eq!(metadata.labels.len(), 1);
                    assert_eq!(&*metadata.labels[0], "User");
                }
                _ => panic!("Expected Node"),
            },
            _ => panic!("Expected Upsert"),
        }
    }

    #[test]
    fn mapped_properties_keep_large_unsigned_integers_exact() {
        let items = vec![json!({"id": "1", "big": u64::MAX})];
        let mappings = vec![ElementMappingConfig {
            element_type: ElementType::Node,
            operation: Default::default(),
            template: super::super::config::ElementTemplate {
                id: "{{item.id}}".to_string(),
                labels: vec!["Counter".to_string()],
                properties: Some(json!({"big": "{{item.big}}"})),
                from: None,
                to: None,
            },
        }];
        let results = map_items_to_elements(
            &items,
            &mappings,
            &drasi_plugin_sdk::types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            &TemplateEngine::new(),
        );
        let Ok(MappedChange::Upsert { element, .. }) = &results[0] else {
            panic!("upsert");
        };
        assert_eq!(
            element.properties().get("big"),
            Some(&ElementValue::from(&json!(u64::MAX)))
        );
    }

    #[test]
    fn test_map_items_to_relations() {
        let items = vec![json!({"id": "r1", "from": "n1", "to": "n2", "type": "KNOWS"})];

        let mappings = vec![ElementMappingConfig {
            element_type: ElementType::Relation,
            operation: Default::default(),
            template: super::super::config::ElementTemplate {
                id: "{{item.id}}".to_string(),
                labels: vec!["{{item.type}}".to_string()],
                properties: None,
                from: Some("{{item.from}}".to_string()),
                to: Some("{{item.to}}".to_string()),
            },
        }];

        let engine = TemplateEngine::new();
        let results = map_items_to_elements(
            &items,
            &mappings,
            &drasi_plugin_sdk::types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            &engine,
        );
        assert_eq!(results.len(), 1);

        let mapped = results[0].as_ref().unwrap();
        match mapped {
            MappedChange::Upsert { element, .. } => match element {
                Element::Relation {
                    metadata,
                    in_node,
                    out_node,
                    ..
                } => {
                    assert_eq!(&*metadata.reference.element_id, "r1");
                    assert_eq!(&*in_node.element_id, "n1");
                    assert_eq!(&*out_node.element_id, "n2");
                }
                _ => panic!("Expected Relation"),
            },
            _ => panic!("Expected Upsert"),
        }
    }
}

/// One XML document reaches templates as the same value whether it arrives
/// as a webhook body or a bootstrap response.
#[cfg(test)]
mod parity_tests {
    use drasi_http_common::content::{parse_content, ContentType};
    use drasi_http_common::template::{BootstrapItemContext, TemplateEngine, WebhookContext};
    use drasi_plugin_sdk::types::ComponentId;
    use serde_json::json;
    use std::collections::HashMap;

    const XML: &str = r#"<orders><order id="7"><sku>A&amp;B</sku><qty>3</qty></order><order id="8"><sku>C</sku><qty>1</qty></order></orders>"#;

    fn source_id() -> ComponentId {
        ComponentId::try_new("00000000-0000-0000-0000-00000000001d").expect("fixture UUID")
    }

    #[test]
    fn one_xml_document_renders_identically_on_both_paths() {
        let engine = TemplateEngine::new();
        let document = parse_content(XML.as_bytes(), ContentType::Xml).expect("valid XML");
        // The bootstrap reader extracts the items at `order`.
        let items = super::extract_items(&document, "order").expect("items");
        assert_eq!(items.len(), 2);
        for (index, item) in items.iter().enumerate() {
            let bootstrap = BootstrapItemContext {
                item: item.clone(),
                index,
                source_id: source_id(),
            };
            let webhook = WebhookContext {
                payload: document["order"][index].clone(),
                route: HashMap::new(),
                query: HashMap::new(),
                headers: HashMap::new(),
                method: "POST".into(),
                path: "/hooks".into(),
                source_id: source_id(),
            };
            for (bootstrap_template, webhook_template) in [
                ("{{item.@id}}", "{{payload.@id}}"),
                ("{{item.sku}}", "{{payload.sku}}"),
                ("{{item.qty}}", "{{payload.qty}}"),
                (
                    r#"order-{{lookup item "@id"}}"#,
                    r#"order-{{lookup payload "@id"}}"#,
                ),
                ("{{lowercase item.sku}}", "{{lowercase payload.sku}}"),
            ] {
                assert_eq!(
                    engine
                        .render_value(bootstrap_template, &bootstrap)
                        .expect("bootstrap"),
                    engine
                        .render_value(webhook_template, &webhook)
                        .expect("webhook"),
                    "{bootstrap_template}"
                );
            }
        }
        // Element text is a plain string, never quick-xml's {"$text": ...}.
        assert_eq!(items[0]["sku"], json!("A&B"));
        assert_eq!(items[0]["qty"], json!("3"));
        assert_eq!(items[0]["@id"], json!("7"));
    }
}
