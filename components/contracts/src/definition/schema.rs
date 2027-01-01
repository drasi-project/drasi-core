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

/// Writes the names that a setting takes as one list. The refusal of another name then says them
/// all, which it does not when each name has a schema of its own.
pub(super) fn as_one_list(schema: &mut Schema) {
    let Some(Value::Array(names)) = schema.remove("oneOf") else {
        return;
    };
    let names = names.iter().filter_map(|name| name.get("const").cloned());
    schema.insert("enum".into(), names.collect());
    schema.insert("type".into(), "string".into());
}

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
            "The name of a producer, or an input map.",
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

impl JsonSchema for StateStoreDefault {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("StateStoreDefault")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let scalar = json!({"type": "string", "minLength": 1});
        either(
            "The store of every role, or one per role section.",
            "string",
            scalar,
            generator.subschema_for::<StateStoreByRole>().to_value(),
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
