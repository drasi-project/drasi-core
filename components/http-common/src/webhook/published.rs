// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published HTTP camelCase configuration, resolved to runtime mapping
//! types without importing a plugin SDK or a secret resolver.

use super::config::*;
use serde::{Deserialize, Serialize};

pub mod optional {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        config: &Option<WebhookConfig>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        config.serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<WebhookConfig>, D::Error> {
        Option::<WebhookConfig>::deserialize(deserializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Serialize, Deserialize)]
    struct Configuration {
        #[serde(with = "optional")]
        webhooks: Option<WebhookConfig>,
    }
    #[test]
    fn published_form_round_trips_without_internal_field_aliases() {
        let value = serde_json::json!({"webhooks":{"errorBehavior":"reject","routes":[{
            "path":"/events","mappings":[{"elementType":"node","operation":"insert",
                "effectiveFrom":{"value":"{{payload.time}}","format":"unixMillis"},
                "template":{"id":"{{payload.id}}","labels":["Item"]}}]
        }]}});
        let config: Configuration = serde_json::from_value(value.clone()).unwrap();
        let serialized = serde_json::to_value(&config).unwrap();
        assert_eq!(
            serialized["webhooks"]["routes"][0]["mappings"][0]["elementType"],
            "node"
        );
        assert_eq!(
            config.webhooks.as_ref().unwrap().routes[0].mappings[0].element_type,
            ElementType::Node
        );
        for field in ["element_type", "effective_from", "operation_from"] {
            let mut invalid = value.clone();
            invalid["webhooks"]["routes"][0]["mappings"][0][field] = serde_json::json!("invalid");
            assert!(serde_json::from_value::<Configuration>(invalid).is_err());
        }
    }
}
