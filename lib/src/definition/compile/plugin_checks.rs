// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The declaration of each component a change adds or updates, asked at
//! apply, preview and seeding (3.10): the factory's own rules that its schema
//! cannot express, and its claims within its kind's lists.

use drasi_contracts::ConfigurationRefusal;

use super::super::{error::Location, DefinitionIssue, RoleSection};
use super::values;
use crate::graph::{
    kind_admits, ComponentConstruction, DeclareContext, DesiredTopology, FactoryRegistry,
};
use crate::management::DesiredInstance;

/// The refusals of the factories of the components `proposed` adds to
/// `current` or changes in it, each asked to declare the component
/// ([`crate::graph::ComponentFactory::declare`]) with its values as resolved
/// now and without building it; one with a reference that cannot be resolved
/// now is checked when it is built. A declaration outside the kind's lists
/// is a defect of the kind, reported at the component's `kind`. Application components are
/// built by the program and have none. Each refusal is at the setting the factory
/// names below the component's `config` (`<section>.<name>.config.<field>`,
/// under `prefix` when one is given), else at its `config`. Secrets are not
/// resolved for the check, so a refusal at a secret setting whose value is
/// a placeholder is ignored.
pub(crate) fn plugin_refusals(
    factories: &FactoryRegistry,
    current: Option<&DesiredTopology>,
    proposed: &DesiredInstance,
    prefix: Option<&str>,
) -> Vec<DefinitionIssue> {
    let mut issues = Vec::new();
    for component in &proposed.topology.components {
        let ComponentConstruction::Factory(specification) = &component.construction else {
            continue;
        };
        if crate::application::kinds::is_application(&specification.implementation) {
            continue;
        }
        let Some(factory) = factories.get(&specification.implementation) else {
            continue;
        };
        let id = component.descriptor.id();
        let inputs = proposed.topology.input_bindings(id).unwrap_or_default();
        let unchanged = current.is_some_and(|current| {
            current.components.iter().any(|before| {
                before.descriptor.id() == id
                    && before.construction == component.construction
                    && (!factory.binds_inputs()
                        || current.input_bindings(id).unwrap_or_default() == inputs)
            })
        });
        if unchanged {
            continue;
        }
        let checked = values::for_check(
            &specification.configuration,
            &factory.descriptor().configuration,
        );
        // A value unknown until the component is built is checked then.
        if checked.incomplete {
            continue;
        }
        // Slots are bound to resources that are not built yet: their claims
        // are not known at this check point.
        let bound = specification
            .dependencies
            .keys()
            .map(|slot| (slot.to_string(), Vec::new()))
            .collect();
        let declared = factory.declare(&DeclareContext {
            specification,
            component_name: Some(&component.name),
            configuration: &checked.values,
            unresolved: &checked.unresolved,
            inputs: &inputs,
            bound: &bound,
        });
        let mut location = Location::root();
        if let Some(prefix) = prefix {
            location = location.key(prefix);
        }
        let entry = location
            .key(RoleSection::of(component.role).key())
            .key(component.name.as_str());
        let refusal = match declared {
            Ok(declaration) => {
                let defect = declaration
                    .validate(&component.descriptor)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| kind_admits(factory.as_ref(), specification, &declaration));
                if let Err(defect) = defect {
                    issues.push(DefinitionIssue::new(
                        entry.key("kind").as_str(),
                        format!("the kind's declaration is defective: {defect:#}"),
                    ));
                }
                continue;
            }
            Err(error) => ConfigurationRefusal::from_error(&error),
        };
        if secret_refused(&refusal, &checked.unresolved) {
            continue;
        }
        let config = entry.key("config");
        issues.push(DefinitionIssue::new(
            match &refusal.field {
                Some(field) => config.key(field),
                None => config,
            }
            .as_str(),
            message(&refusal, &checked.resolved),
        ));
    }
    issues.sort_by(|left, right| left.location.cmp(&right.location));
    issues
}

/// The refusal's message, naming the environment references resolved now
/// in the refused setting (every one, when it names none).
fn message(refusal: &ConfigurationRefusal, resolved: &[values::ResolvedReference]) -> String {
    let top = refusal
        .field
        .as_deref()
        .map(|field| field.split(['.', '[']).next().unwrap_or(field));
    let named: Vec<&str> = resolved
        .iter()
        .filter(|reference| top.is_none_or(|top| reference.field == top))
        .map(|reference| reference.expression.as_str())
        .collect();
    if named.is_empty() {
        refusal.message.clone()
    } else {
        format!(
            "with {} as resolved now: {}",
            named.join(", "),
            refusal.message
        )
    }
}

/// Whether `refusal` is of a secret's placeholder: it names a setting at or
/// inside one of the JSON pointers `unresolved`. A refusal that names no
/// setting is never of one: a rule about a secret names its setting.
fn secret_refused(refusal: &ConfigurationRefusal, unresolved: &[String]) -> bool {
    refusal
        .field
        .as_deref()
        .is_some_and(|field| at_unresolved(field, unresolved))
}

/// Whether `field` (`a.b[0]`) is, or is inside, a value at one of the JSON
/// pointers `unresolved`.
fn at_unresolved(field: &str, unresolved: &[String]) -> bool {
    let pointer: String = field
        .split('.')
        .flat_map(|part| part.split('['))
        .map(|token| {
            format!(
                "/{}",
                crate::management::references::escape(token.trim_end_matches(']'))
            )
        })
        .collect();
    unresolved.iter().any(|place| {
        pointer == *place
            || pointer
                .strip_prefix(place.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_inside_a_secret_placeholder_is_recognized() {
        let unresolved = vec!["/password".to_owned(), "/auth/0/token".to_owned()];
        assert!(at_unresolved("password", &unresolved));
        assert!(at_unresolved("auth[0].token", &unresolved));
        assert!(at_unresolved("auth[0].token.value", &unresolved));
        assert!(!at_unresolved("passwords", &unresolved));
        assert!(!at_unresolved("auth[0]", &unresolved));
        assert!(secret_refused(
            &ConfigurationRefusal::at("password", "must not contain NUL"),
            &unresolved
        ));
        assert!(!secret_refused(
            &ConfigurationRefusal::new("password must not contain NUL"),
            &unresolved
        ));
    }
}
