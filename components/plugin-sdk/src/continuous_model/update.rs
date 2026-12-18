// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The update rules every stateful continuous model shares. An implementation
//! decides only whether its own settings can change in place.

use anyhow::Result;
use drasi_contracts::{ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan};

use crate::wire::{CreateRequest, UpdateRequest};

/// The shared options that select the storage profile and initialization.
/// No update changes them.
const FIXED_OPTIONS: [&str; 3] = ["volatile", "publication", "bootstrap"];

/// The shared options that decide only what happens to retained state that
/// cannot be reused. A change of one rebuilds the continuous model and keeps
/// its state.
pub const RECOVERY_OPTIONS: [&str; 2] = ["recovery", "resetConfiguration"];

fn reconstruction(request: &CreateRequest) -> ComponentUpdatePlan {
    ComponentUpdatePlan {
        mode: ComponentUpdateMode::Recreate,
        data: if request.configuration.get("bootstrap") == Some(&serde_json::Value::Bool(true)) {
            ComponentUpdateData::Rebootstrap
        } else {
            ComponentUpdateData::Reset
        },
    }
}

/// Returns the plan for an update, given whether the implementation can apply its
/// configuration change to the running continuous model (`in_place`). An in-place
/// update keeps the state, so it may only increase output retention; with a
/// changed recovery option ([`RECOVERY_OPTIONS`]) it rebuilds the continuous
/// model and keeps the state. Otherwise the continuous model is reconstructed:
/// it initializes from upstream again when `bootstrap` is configured, and starts
/// empty when it is not.
pub fn update_plan(request: &UpdateRequest, in_place: bool) -> Result<ComponentUpdatePlan> {
    for field in FIXED_OPTIONS {
        anyhow::ensure!(
            request.current.configuration.get(field) == request.proposed.configuration.get(field),
            "updates cannot change the storage profile or bootstrap"
        );
    }
    if !in_place {
        return Ok(reconstruction(&request.proposed));
    }
    anyhow::ensure!(
        super::output_capacity(&request.proposed)? >= super::output_capacity(&request.current)?,
        "retained updates cannot discard history by reducing output retention"
    );
    let recovery = RECOVERY_OPTIONS.iter().any(|field| {
        request.current.configuration.get(field) != request.proposed.configuration.get(field)
    });
    Ok(ComponentUpdatePlan {
        mode: if recovery {
            ComponentUpdateMode::Recreate
        } else {
            ComponentUpdateMode::InPlace
        },
        data: ComponentUpdateData::Preserve,
    })
}

/// Refuses a reconstruction directive whose data policy disagrees with the
/// configured startup: a bootstrap, or an empty start. A recreation that keeps
/// the state (`Preserve`), such as a rebuild that carries a new starting state
/// to its subscribers, is always accepted: it reopens the existing state and
/// starts nothing afresh.
pub fn validate_reconstruction(request: &CreateRequest) -> Result<()> {
    if let Some(directive) = &request.update_directive {
        directive.validate()?;
        anyhow::ensure!(
            directive.plan.data == ComponentUpdateData::Preserve
                || directive.plan.data == reconstruction(request).data,
            "reconstruction must keep the state or match the configured bootstrap or empty startup"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::UpdateDirective;
    use drasi_contracts::ComponentId;
    use serde_json::json;

    fn update(current: serde_json::Value, proposed: serde_json::Value) -> UpdateRequest {
        let mut current = request(current, ComponentUpdateData::Preserve);
        current.update_directive = None;
        let mut proposed_request = current.clone();
        proposed_request.configuration = proposed;
        UpdateRequest {
            current,
            proposed: proposed_request,
        }
    }

    #[test]
    fn a_recovery_option_change_rebuilds_and_keeps_the_state() {
        for (field, value) in [
            ("recovery", json!("autoReset")),
            ("resetConfiguration", json!(true)),
        ] {
            let plan = update_plan(&update(json!({}), json!({ field: value })), true)
                .expect("a recovery option can change");
            assert_eq!(
                plan,
                ComponentUpdatePlan {
                    mode: ComponentUpdateMode::Recreate,
                    data: ComponentUpdateData::Preserve,
                },
                "{field}"
            );
        }
        for field in FIXED_OPTIONS {
            assert!(
                update_plan(&update(json!({}), json!({ field: true })), true).is_err(),
                "{field} is fixed"
            );
        }
    }

    fn request(configuration: serde_json::Value, data: ComponentUpdateData) -> CreateRequest {
        CreateRequest {
            id: ComponentId::try_new("92178c18-6de1-4403-8db3-9c9940289011").unwrap(),
            implementation: crate::metadata::implementation("drasi.continuous-model/test"),
            configuration_version: 1,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: Some(UpdateDirective {
                operation_id: "update-1".into(),
                plan: ComponentUpdatePlan {
                    mode: ComponentUpdateMode::Recreate,
                    data,
                },
            }),
        }
    }

    #[test]
    fn a_recreation_that_keeps_the_state_is_accepted() {
        for configuration in [json!({}), json!({"bootstrap": true})] {
            validate_reconstruction(&request(configuration, ComponentUpdateData::Preserve))
                .expect("a Recreate/Preserve directive is accepted");
        }
    }

    #[test]
    fn a_rebuild_that_disagrees_with_the_startup_is_refused() {
        validate_reconstruction(&request(json!({}), ComponentUpdateData::Reset))
            .expect("an empty start matches Reset");
        validate_reconstruction(&request(
            json!({"bootstrap": true}),
            ComponentUpdateData::Rebootstrap,
        ))
        .expect("a bootstrap matches Rebootstrap");
        assert!(
            validate_reconstruction(&request(json!({}), ComponentUpdateData::Rebootstrap)).is_err()
        );
        assert!(validate_reconstruction(&request(
            json!({"bootstrap": true}),
            ComponentUpdateData::Reset
        ))
        .is_err());
    }
}
