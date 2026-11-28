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

use std::collections::HashMap;

use drasi_reaction_aws_sqs::{QueryConfig, SqsReactionConfig, TemplateSpec};

#[test]
fn test_config_round_trip_serialization() {
    let mut attrs = HashMap::new();
    attrs.insert("sensor-id".to_string(), "{{after.id}}".to_string());
    let config = SqsReactionConfig {
        queue_url: "https://sqs.us-east-1.amazonaws.com/123/queue".to_string(),
        region: Some("us-east-1".to_string()),
        endpoint_url: Some("http://localhost:9324".to_string()), // DevSkim: ignore DS137138
        fifo_queue: true,
        message_group_id_template: Some("{{query_id}}".to_string()),
        access_key_id: None,
        secret_access_key: None,
        default_template: Some(QueryConfig {
            added: Some(TemplateSpec {
                body: "{\"id\":\"{{after.id}}\"}".to_string(),
                message_attributes: attrs,
            }),
            updated: None,
            deleted: None,
        }),
        routes: HashMap::new(),
    };

    let serialized = serde_json::to_string(&config).expect("serialization should work");
    let deserialized: SqsReactionConfig =
        serde_json::from_str(&serialized).expect("deserialization should work");
    assert_eq!(config, deserialized);
}

#[test]
fn test_template_spec_message_attribute_builder() {
    let template = TemplateSpec::new("{\"event\":\"{{operation}}\"}")
        .with_message_attribute("x-operation", "{{operation}}")
        .with_message_attribute("x-id", "{{after.id}}");

    assert_eq!(
        template.message_attributes.get("x-operation"),
        Some(&"{{operation}}".to_string())
    );
    assert_eq!(
        template.message_attributes.get("x-id"),
        Some(&"{{after.id}}".to_string())
    );
}
