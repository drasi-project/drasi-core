// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The settings of a component that hold secret references.

use super::super::error::Location;
use crate::graph::{self as g, ConfigurationValue};

/// Each secret reference in `component`'s configuration, at the setting
/// that holds it (`<entry>.config.<field>`), with the secret store it names.
pub(super) fn secret_references(
    component: &g::DesiredComponent,
    location: &Location,
) -> Vec<(Location, g::ResourceId)> {
    fn walk(value: &ConfigurationValue, at: Location, found: &mut Vec<(Location, g::ResourceId)>) {
        match value {
            // An environment reference at a secret setting is resolved by
            // the instance's `configuration` resolver, not a secret store.
            ConfigurationValue::Reference {
                resource,
                secret: true,
                ..
            } if resource.as_str() != super::super::CONFIGURATION_RESOURCE => {
                found.push((at, resource.clone()))
            }
            ConfigurationValue::Object(members) => {
                for (name, member) in members {
                    walk(member, at.key(name), found);
                }
            }
            ConfigurationValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(item, at.index(index), found);
                }
            }
            _ => {}
        }
    }
    let g::ComponentConstruction::Factory(specification) = &component.construction else {
        return Vec::new();
    };
    let config = location.key("config");
    let mut found = Vec::new();
    for (name, value) in &specification.configuration {
        walk(value, config.key(name), &mut found);
    }
    found
}
