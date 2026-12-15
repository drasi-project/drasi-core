// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Field-by-field update planning for components.
//!
//! A component classifies every configuration field by the weakest boundary
//! at which a change can be applied safely; the planner takes the strongest
//! boundary any changed field requires.

use crate::{
    lifecycle::{ApplyError, Assessment, UpdateBoundary},
    wire::{ApplyUpdateRequest, UpdateRequest},
};
use drasi_contracts::{ComponentUpdateData, ComponentUpdatePlan};

/// Accumulates the strongest boundary required by the changed fields.
#[derive(Debug, Default)]
pub struct BoundaryPlanner {
    required: Option<UpdateBoundary>,
    changed: Vec<&'static str>,
}

impl BoundaryPlanner {
    /// Records `field` as requiring `boundary` when `changed` is true.
    pub fn field(&mut self, field: &'static str, changed: bool, boundary: UpdateBoundary) {
        if changed {
            self.changed.push(field);
            self.required = Some(
                self.required
                    .map_or(boundary, |current| current.max(boundary)),
            );
        }
    }

    /// Names of the changed fields, in classification order.
    pub fn changed(&self) -> &[&'static str] {
        &self.changed
    }

    /// Returns the assessment for the recorded changes, preserving data. An empty
    /// change set is applied in place.
    pub fn assessment(&self) -> Assessment {
        Assessment::supported(
            self.required.unwrap_or(UpdateBoundary::Pause),
            ComponentUpdateData::Preserve,
        )
    }
}

/// Rejects requests that change the component identity, implementation or
/// configuration version; those are different components, not updates.
pub fn ensure_same_component(request: &UpdateRequest) -> anyhow::Result<()> {
    anyhow::ensure!(
        request.current.id == request.proposed.id
            && request.current.implementation == request.proposed.implementation
            && request.current.configuration_version == request.proposed.configuration_version,
        "updates cannot change component identity, implementation or configuration version"
    );
    Ok(())
}

/// Parses the current and proposed configurations of `request` with `parse`,
/// after checking that it updates the same component.
pub fn configurations<T>(
    request: &UpdateRequest,
    parse: impl Fn(&serde_json::Value) -> anyhow::Result<T>,
) -> anyhow::Result<(T, T)> {
    use anyhow::Context as _;
    ensure_same_component(request)?;
    Ok((
        parse(&request.current.configuration).context("current configuration")?,
        parse(&request.proposed.configuration).context("proposed configuration")?,
    ))
}

/// Returns whether the update changes the component's incoming graph edges. A binding
/// change replaces the component: live input rebinding is a host decision,
/// never an in-place configuration update.
pub fn inputs_changed(request: &UpdateRequest) -> bool {
    request.current.inputs != request.proposed.inputs
}

/// Confirms, before `apply` changes anything, that an accepted update still
/// holds. `unchanged` says the update's current configuration is still the
/// component's own; only then is `assess` asked for a fresh assessment of
/// `update.request`, which must still produce the accepted `update.plan`.
/// `subject` names the configuration in the refusal ("source", "reaction",
/// ...). Returns the fresh assessment.
pub fn confirm_update(
    update: &ApplyUpdateRequest,
    subject: &str,
    unchanged: bool,
    assess: impl FnOnce() -> Result<Assessment, ApplyError>,
) -> Result<Assessment, ApplyError> {
    if !unchanged {
        return Err(ApplyError::refused(format!(
            "the {subject} configuration changed after the update was assessed"
        )));
    }
    let assessment = assess()?;
    let Some(plan) = assessment.plan() else {
        return Err(ApplyError::refused("the update is not supported"));
    };
    if plan != update.plan {
        return Err(ApplyError::Refused {
            now_requires: Some(plan.mode.into()),
            reason: "the update now requires a different boundary".into(),
        });
    }
    Ok(assessment)
}

/// Refuses an update applied at a boundary weaker than its plan requires, and
/// a plan that requires Replace, which is never applied to an instance.
pub fn ensure_plan_boundary(
    plan: &ComponentUpdatePlan,
    boundary: UpdateBoundary,
) -> Result<(), ApplyError> {
    let required = UpdateBoundary::from(plan.mode);
    if required == UpdateBoundary::Replace || boundary < required {
        return Err(ApplyError::Refused {
            now_requires: Some(plan.mode.into()),
            reason: format!("the update requires the {required:?} boundary"),
        });
    }
    Ok(())
}

/// The boundary an instance update is applied at. A Replace constructs a new
/// instance instead, so it never reaches `apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceBoundary {
    /// Applied inside a completed Pause.
    Pause,
    /// Applied after Stop.
    Stop,
}

/// Checks the component's lifecycle state against `boundary`: an in-place
/// update needs a completed pause (`paused` while `running`), a restart update
/// a stopped component (not `running`), and Replace is refused. `component`
/// names the stopped component in the refusal ("source", "reaction", ...).
pub fn instance_boundary(
    boundary: UpdateBoundary,
    component: &str,
    running: bool,
    paused: bool,
) -> Result<InstanceBoundary, ApplyError> {
    match boundary {
        UpdateBoundary::Pause if running && !paused => Err(ApplyError::refused(
            "in-place updates require a completed pause",
        )),
        UpdateBoundary::Pause => Ok(InstanceBoundary::Pause),
        UpdateBoundary::Stop if running => Err(ApplyError::refused(format!(
            "restart updates require a stopped {component}"
        ))),
        UpdateBoundary::Stop => Ok(InstanceBoundary::Stop),
        UpdateBoundary::Replace => Err(ApplyError::refused("Replace is not an instance update")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strongest_changed_boundary_wins() {
        let mut planner = BoundaryPlanner::default();
        planner.field("a", true, UpdateBoundary::Pause);
        planner.field("b", false, UpdateBoundary::Replace);
        planner.field("c", true, UpdateBoundary::Stop);
        assert_eq!(planner.changed(), ["a", "c"]);
        assert_eq!(
            planner.assessment(),
            Assessment::supported(UpdateBoundary::Stop, ComponentUpdateData::Preserve)
        );
        assert_eq!(
            BoundaryPlanner::default().assessment(),
            Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve)
        );
    }

    fn accepted(boundary: UpdateBoundary) -> ApplyUpdateRequest {
        let side = crate::wire::CreateRequest {
            id: drasi_contracts::ComponentId::try_new("00000000-0000-0000-0000-000000000001")
                .unwrap(),
            implementation: drasi_contracts::ImplementationIdentity::try_new(
                "test.source/update",
                "1",
            )
            .unwrap(),
            configuration_version: 1,
            configuration: serde_json::json!({}),
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        };
        ApplyUpdateRequest {
            operation_id: "apply".into(),
            request: UpdateRequest {
                current: side.clone(),
                proposed: side,
            },
            plan: Assessment::supported(boundary, ComponentUpdateData::Preserve)
                .plan()
                .unwrap(),
            live_facts: None,
        }
    }

    fn refusal(
        result: Result<impl std::fmt::Debug, ApplyError>,
    ) -> (Option<UpdateBoundary>, String) {
        match result.unwrap_err() {
            ApplyError::Refused {
                now_requires,
                reason,
            } => (now_requires, reason),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_stale_update_is_refused_before_it_is_assessed_again() {
        let update = accepted(UpdateBoundary::Pause);
        let fresh = || {
            Ok(Assessment::supported(
                UpdateBoundary::Pause,
                ComponentUpdateData::Preserve,
            ))
        };
        assert!(confirm_update(&update, "source", true, fresh).is_ok());
        assert_eq!(
            refusal(confirm_update(&update, "source", false, || panic!(
                "not assessed"
            ))),
            (
                None,
                "the source configuration changed after the update was assessed".into()
            )
        );
        assert_eq!(
            refusal(confirm_update(&update, "source", true, || Ok(
                Assessment::unsupported("no")
            ))),
            (None, "the update is not supported".into())
        );
        let stop = || {
            Ok(Assessment::supported(
                UpdateBoundary::Stop,
                ComponentUpdateData::Preserve,
            ))
        };
        assert_eq!(
            refusal(confirm_update(&update, "source", true, stop)),
            (
                Some(UpdateBoundary::Stop),
                "the update now requires a different boundary".into()
            )
        );
    }

    #[test]
    fn an_instance_update_needs_its_boundary_and_lifecycle_state() {
        let stop = accepted(UpdateBoundary::Stop).plan;
        assert!(ensure_plan_boundary(&stop, UpdateBoundary::Stop).is_ok());
        assert_eq!(
            refusal(ensure_plan_boundary(&stop, UpdateBoundary::Pause)),
            (
                Some(UpdateBoundary::Stop),
                "the update requires the Stop boundary".into()
            )
        );
        let replace = accepted(UpdateBoundary::Replace).plan;
        assert_eq!(
            refusal(ensure_plan_boundary(&replace, UpdateBoundary::Replace)).0,
            Some(UpdateBoundary::Replace)
        );

        assert_eq!(
            instance_boundary(UpdateBoundary::Pause, "source", true, true).unwrap(),
            InstanceBoundary::Pause
        );
        assert_eq!(
            instance_boundary(UpdateBoundary::Stop, "source", false, false).unwrap(),
            InstanceBoundary::Stop
        );
        assert_eq!(
            refusal(instance_boundary(
                UpdateBoundary::Pause,
                "source",
                true,
                false
            ))
            .1,
            "in-place updates require a completed pause"
        );
        assert_eq!(
            refusal(instance_boundary(
                UpdateBoundary::Stop,
                "source",
                true,
                true
            ))
            .1,
            "restart updates require a stopped source"
        );
        assert_eq!(
            refusal(instance_boundary(
                UpdateBoundary::Replace,
                "source",
                false,
                false
            ))
            .1,
            "Replace is not an instance update"
        );
    }
}
