// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! JSON Schema of the forms that are either a scalar or a map, and of the
//! settings that may take a reference.
//!
//! Each is written `if <scalar type> then <scalar schema> else <map
//! schema>`, rather than `anyOf`, so that a problem inside the map form is
//! reported at its own location.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde_json::{json, Map, Value};

use super::*;

fn either(description: &str, scalar_type: &str, scalar: Value, otherwise: Value) -> Schema {
    let mut schema = Map::new();
    schema.insert("description".into(), Value::from(description));
    schema.insert("if".into(), json!({"type": scalar_type}));
    schema.insert("then".into(), scalar);
    schema.insert("else".into(), otherwise);
    Schema::from(schema)
}

/// Text that holds a reference word not escaped as `$${`.
const REFERENCE_PATTERN: &str = r"(^|[^$])\$\{(env-json|env|secret-json|secret|param|definition):";

impl<T: JsonSchema> JsonSchema for Setting<T> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Cow::Owned(format!("Setting_{}", T::schema_name()))
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = Map::new();
        schema.insert(
            "if".into(),
            json!({"type": "string", "pattern": REFERENCE_PATTERN}),
        );
        schema.insert("then".into(), json!({"type": "string"}));
        schema.insert("else".into(), generator.subschema_for::<T>().to_value());
        Schema::from(schema)
    }
}

impl JsonSchema for InputEntry {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("InputEntry")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = json!({"type": "string", "minLength": 1});
        either(
            "A producer, `producer.port`, or an input map.",
            "string",
            scalar,
            generator.subschema_for::<InputSettings>().to_value(),
        )
    }
}

impl JsonSchema for BootstrapEntry {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("BootstrapEntry")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = generator.subschema_for::<BootstrapMode>().to_value();
        either(
            "`inputs`, `none`, or a bootstrap provider.",
            "string",
            scalar,
            generator.subschema_for::<BootstrapProvider>().to_value(),
        )
    }
}

impl JsonSchema for ResultsEntry {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ResultsEntry")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = json!({"type": "boolean"});
        either(
            "`false`, `true` (every default), or results settings.",
            "boolean",
            scalar,
            generator.subschema_for::<ResultsSettings>().to_value(),
        )
    }
}

impl JsonSchema for StorageDefault {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("StorageDefault")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = json!({"type": "string", "minLength": 1});
        either(
            "The store of every role, or one per role section.",
            "string",
            scalar,
            generator.subschema_for::<RoleStorage>().to_value(),
        )
    }
}

impl JsonSchema for Sampling {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Sampling")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = generator.subschema_for::<SamplingName>().to_value();
        either(
            "`always`, `never`, or a fraction of root traces from 0 to 1.",
            "string",
            scalar,
            json!({"type": "number", "minimum": 0, "maximum": 1}),
        )
    }
}

impl JsonSchema for SubscriptionStart {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("SubscriptionStart")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = generator
            .subschema_for::<SubscriptionStartName>()
            .to_value();
        either(
            "`earliest`, `latest`, or `{after: <position>}`.",
            "string",
            scalar,
            generator.subschema_for::<StartAfter>().to_value(),
        )
    }
}

impl JsonSchema for StateTransfer {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("StateTransfer")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = generator.subschema_for::<StateTransferName>().to_value();
        either(
            "`stream`, or `{temporaryFile: {maxFileBytes}}`.",
            "string",
            scalar,
            generator
                .subschema_for::<TemporaryFileTransfer>()
                .to_value(),
        )
    }
}
