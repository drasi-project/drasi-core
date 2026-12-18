// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The continuous model standard's crate checks: declaration and metadata,
//! change classes, refusals at their settings, the published schema and its
//! defaults, update planning and application, and output envelopes.

use super::*;
use crate::config::SchedulerConfig;
use drasi_plugin_sdk::__host::ExportedPlugin;
use drasi_plugin_sdk::continuous_model::ContinuousModelUpdates;
use drasi_plugin_sdk::contracts::{
    BootstrapLabels, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan,
    FingerprintChange, PortDirection,
};
use drasi_plugin_sdk::testing::{ContinuousModelConformance, KindDeclarations};
use drasi_plugin_sdk::wire::ApplyUpdateRequest;

#[test]
fn the_scheduler_declares_the_stateful_runtime_and_its_change_classes() -> Result<()> {
    let factory = ContinuousSchedulerFactory;
    let suite = ContinuousModelConformance::new(&factory, ID, Vec::new())?;
    // An in-place update may raise output retention.
    suite.stateful_declaration(&base(), true)?;
    suite.change_matrix(
        &base(),
        &[
            (
                with(json!({"fireLabel": "Tick"})),
                Some(FingerprintChange::State),
            ),
            (
                with(json!({"catchUp": "none"})),
                Some(FingerprintChange::Runtime),
            ),
            (
                with(json!({"maxFiresPerOutput": 10})),
                Some(FingerprintChange::None),
            ),
            (
                json!({"stream": "other/out"}),
                Some(FingerprintChange::None),
            ),
            (with(json!({"catchUp": "sometimes"})), None),
            (with(json!({"defaultTimeZone": "Mars/Olympus_Mons"})), None),
        ],
    )?;
    let declarations = KindDeclarations::new(&factory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    for (setting, value, expected) in [
        ("scheduleLabel", json!("Timer"), FingerprintChange::State),
        ("fireLabel", json!("Tick"), FingerprintChange::State),
        (
            "statusLabel",
            json!("TimerStatus"),
            FingerprintChange::State,
        ),
        ("publishStatus", json!(false), FingerprintChange::State),
        ("carry", json!(["owner"]), FingerprintChange::State),
        (
            "defaultTimeZone",
            json!("Europe/London"),
            FingerprintChange::Runtime,
        ),
        ("catchUp", json!("all"), FingerprintChange::Runtime),
        ("missedAfter", json!("5m"), FingerprintChange::Runtime),
        ("maxCatchUp", json!(5), FingerprintChange::Runtime),
        ("maxFiresPerOutput", json!(10), FingerprintChange::None),
        ("maxSchedules", json!(10), FingerprintChange::None),
        ("stream", json!("other/out"), FingerprintChange::None),
    ] {
        let mut changed = base();
        changed[setting] = value;
        assert_eq!(
            declarations.change(base(), changed, bound),
            expected,
            "{setting}"
        );
    }
    Ok(())
}

/// The scheduler reads only its schedule nodes, so a bootstrap asks each
/// producer for only those; a label no bootstrap request can carry asks for
/// everything.
#[test]
fn a_bootstrap_asks_only_for_the_schedule_label() -> Result<()> {
    let declarations = KindDeclarations::new(&ContinuousSchedulerFactory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    let labels = |configuration: Value| {
        declarations
            .declare(configuration, bound)
            .relations
            .bootstrap_labels
    };
    assert_eq!(
        labels(base()),
        Some(BootstrapLabels::new(["Schedule"], Vec::<String>::new())?)
    );
    assert_eq!(
        labels(with(json!({"scheduleLabel": "Timer"}))),
        Some(BootstrapLabels::new(["Timer"], Vec::<String>::new())?)
    );
    assert_eq!(
        labels(with(json!({"scheduleLabel": "L".repeat(1025)}))),
        None
    );
    Ok(())
}

#[test]
fn each_refusal_lands_at_its_setting() {
    let factory = ContinuousSchedulerFactory;
    let declarations = KindDeclarations::new(&factory);
    let bound: &[(&str, bool)] = &[("processing", true)];
    for (extra, field) in [
        (
            json!({"defaultTimeZone": "Mars/Olympus_Mons"}),
            "defaultTimeZone",
        ),
        (json!({"catchUp": "sometimes"}), "catchUp"),
        (json!({"missedAfter": "soon"}), "missedAfter"),
        (json!({"maxCatchUp": 0}), "maxCatchUp"),
        (json!({"maxFiresPerOutput": 0}), "maxFiresPerOutput"),
        (json!({"maxSchedules": 0}), "maxSchedules"),
        (json!({"scheduleLabel": ""}), "scheduleLabel"),
        (json!({"fireLabel": ""}), "fireLabel"),
        (
            json!({"fireLabel": "Status", "statusLabel": "Status"}),
            "statusLabel",
        ),
        (json!({"carry": ["owner", "owner"]}), "carry[1]"),
        (json!({"carry": ["scheduledFor"]}), "carry[0]"),
        (json!({"carry": [""]}), "carry[0]"),
    ] {
        let configuration = with(extra);
        assert_eq!(
            declarations
                .refusal(configuration.clone(), bound)
                .field
                .as_deref(),
            Some(field),
            "{configuration}"
        );
    }
}

/// Whether the published schema, with its details, accepts `configuration`,
/// as the graph checks it before the scheduler is built.
fn schema_accepts(configuration: &Value) -> bool {
    let metadata = ContinuousSchedulerFactory.metadata();
    let details = ContinuousSchedulerFactory.configuration().details();
    metadata.configuration.validate(configuration).is_ok()
        && details.validate(configuration).is_ok()
}

/// Whether the scheduler can be constructed with `configuration`.
fn constructs(configuration: &Value) -> bool {
    let request = testing::create_request(
        &ContinuousSchedulerFactory,
        &ComponentId::try_new(ID).expect("id"),
        configuration.clone(),
    );
    crate::component::SchedulerLogic::create(&request).is_ok()
}

#[test]
fn the_schema_and_construction_refuse_the_same_closed_values_and_bounds() {
    for extra in [
        json!({"catchUp": "latest"}),
        json!({"catchUp": "all"}),
        json!({"catchUp": "none"}),
        json!({"maxCatchUp": 1}),
        json!({"maxCatchUp": 10_000}),
        json!({"maxFiresPerOutput": 1}),
        json!({"maxFiresPerOutput": 100_000}),
        json!({"maxSchedules": 1}),
        json!({"maxSchedules": 100_000_000}),
        json!({"carry": ["owner", "team"]}),
    ] {
        let configuration = with(extra);
        assert!(schema_accepts(&configuration), "{configuration}");
        assert!(constructs(&configuration), "{configuration}");
    }
    for extra in [
        json!({"catchUp": "sometimes"}),
        json!({"maxCatchUp": 0}),
        json!({"maxCatchUp": 10_001}),
        json!({"maxFiresPerOutput": 0}),
        json!({"maxFiresPerOutput": 100_001}),
        json!({"maxSchedules": 0}),
        json!({"maxSchedules": 100_000_001}),
        json!({"carry": [1]}),
        json!({"carry": "owner"}),
    ] {
        let configuration = with(extra);
        assert!(!schema_accepts(&configuration), "{configuration}");
        assert!(!constructs(&configuration), "{configuration}");
    }
}

#[test]
fn unknown_and_snake_case_keys_are_refused() {
    for extra in [
        json!({"unknown": 1}),
        json!({"max_catch_up": 5}),
        json!({"default_time_zone": "UTC"}),
        json!({"publish_status": false}),
    ] {
        let configuration = with(extra);
        assert!(!schema_accepts(&configuration), "{configuration}");
        assert!(!constructs(&configuration), "{configuration}");
    }
}

#[test]
fn the_scheduler_publishes_camel_case_keys() -> Result<()> {
    drasi_plugin_sdk::config::ensure_camel_case(&crate::config::definition().published())
}

/// The configuration the scheduler runs with, defaults included.
fn normalized(configuration: &Value) -> Result<Value> {
    Ok(serde_json::to_value(SchedulerConfig::parse(
        configuration,
    )?)?)
}

#[test]
fn every_published_default_is_the_default_the_scheduler_runs_with() -> Result<()> {
    let metadata = ContinuousSchedulerFactory.metadata();
    let details = ContinuousSchedulerFactory.configuration().details();
    details.validate_schema(&metadata.configuration)?;
    // The runtime's shared options are accepted and are not scheduler settings.
    let shared = with(json!({"bootstrap": true, "recovery": "autoReset", "outboxCapacity": 3}));
    metadata.configuration.validate(&shared)?;
    assert_eq!(normalized(&shared)?, normalized(&base())?);
    for configuration in [
        base(),
        with(json!({
            "scheduleLabel": "Timer", "fireLabel": "Tick", "statusLabel": "TimerStatus",
            "publishStatus": false, "defaultTimeZone": "Europe/London", "catchUp": "all",
            "missedAfter": "5m", "maxCatchUp": 5, "maxFiresPerOutput": 10,
            "maxSchedules": 10, "carry": ["owner"],
        })),
    ] {
        let exposed = normalized(&configuration)?;
        assert!(
            details.equivalent_with_defaults(&metadata.configuration, &configuration, &exposed)?,
            "{configuration} vs {exposed}"
        );
        assert_eq!(normalized(&exposed)?, exposed);
    }
    Ok(())
}

#[test]
fn the_plugin_exposes_its_kind_and_ports() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let definition = plugin()?;
    assert_eq!(definition.metadata().factories.len(), 1);
    let metadata = ContinuousSchedulerFactory.metadata();
    assert_eq!(metadata.implementation.name.as_ref(), SCHEDULER_KIND);
    let descriptor = metadata.descriptor(ComponentId::try_new(ID)?)?;
    let ports: Vec<(String, PortDirection)> = descriptor
        .ports()
        .iter()
        .map(|port| (port.id().to_string(), port.direction()))
        .collect();
    assert!(ports.contains(&("in".into(), PortDirection::Input)));
    assert!(ports.contains(&("out".into(), PortDirection::Output)));
    let capabilities = &metadata.capabilities;
    assert!(capabilities.wakeups);
    assert!(capabilities.durable_output);
    assert!(capabilities.management);
    // Dispose erases the schedules it retains in the Host's store.
    assert!(capabilities.erases_owned_state);
    // It stamps its own producer identity on its output.
    assert_eq!(
        capabilities.output_progress,
        Some(drasi_plugin_sdk::contracts::OutputProgress::Origin)
    );
    let out = drasi_plugin_sdk::contracts::PortId::output();
    assert_eq!(capabilities.output_snapshots, vec![out.clone()]);
    assert_eq!(capabilities.output_follows, vec![out.clone()]);
    assert_eq!(capabilities.output_replays, vec![out]);
    Ok(())
}

fn update(current: Value, proposed: Value) -> Result<drasi_plugin_sdk::wire::UpdateRequest> {
    Ok(testing::update_request(
        &ContinuousSchedulerFactory,
        &ComponentId::try_new(ID)?,
        current,
        proposed,
    ))
}

#[test]
fn live_settings_change_in_place_and_the_others_reconstruct() -> Result<()> {
    let plan = crate::component::plan(&update(
        base(),
        with(json!({"maxFiresPerOutput": 10, "maxSchedules": 5, "outboxCapacity": 4})),
    )?)?;
    assert_eq!(plan.mode, ComponentUpdateMode::InPlace);
    assert_eq!(plan.data, ComponentUpdateData::Preserve);
    // A runtime setting is answered as a reconstruction; DrasiLib keeps the
    // state for it, because the state's identity covers only state settings.
    for proposed in [
        with(json!({"defaultTimeZone": "Europe/London"})),
        with(json!({"catchUp": "none"})),
        with(json!({"fireLabel": "Tick"})),
    ] {
        let plan = crate::component::plan(&update(base(), proposed.clone())?)?;
        assert_eq!(plan.mode, ComponentUpdateMode::Recreate, "{proposed}");
    }
    assert!(crate::component::plan(&update(base(), json!({"stream": "other/out"}))?).is_err());
    assert!(crate::component::plan(&update(base(), with(json!({"outboxCapacity": 4})))?).is_ok());
    assert!(crate::component::plan(&update(with(json!({"outboxCapacity": 4})), base())?).is_err());
    Ok(())
}

#[tokio::test]
async fn an_in_place_update_applies_new_limits_to_later_fires() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(
        (0..3)
            .map(|index| {
                schedule(
                    &format!("s{index}"),
                    "2026-12-08T08:00:00Z",
                    json!({"cron": "0 9 * * *"}),
                )
            })
            .collect(),
    )
    .await?;
    // An update apply cannot complete leaves the scheduler as it was: the
    // new engine is built before it replaces the running one.
    let unbuildable = update(
        base(),
        with(json!({"maxFiresPerOutput": 1, "outboxCapacity": 0})),
    )?;
    assert!(h
        .logic
        .apply_update(&ApplyUpdateRequest {
            operation_id: "op".into(),
            request: unbuildable,
            plan: ComponentUpdatePlan {
                mode: ComponentUpdateMode::InPlace,
                data: ComponentUpdateData::Preserve,
            },
            live_facts: None,
        })
        .is_err());
    assert_eq!(h.engine().config.max_fires_per_output, 1_000);
    let request = update(base(), with(json!({"maxFiresPerOutput": 1})))?;
    let plan = crate::component::plan(&request)?;
    let capacity = h.logic.apply_update(&ApplyUpdateRequest {
        operation_id: "op".into(),
        request,
        plan,
        live_facts: None,
    })?;
    assert_eq!(capacity.get(), 1);
    assert_eq!(h.engine().config.max_fires_per_output, 1);
    let fires = h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(summary(&fires)[0], "+Fire s0@2026-12-08T09:00:00Z");
    assert_eq!(fires.len(), 2);
    Ok(())
}

#[tokio::test]
async fn outputs_follow_their_input_and_scheduled_outputs_carry_their_time() -> Result<()> {
    let mut h = Harness::new(base())?;
    h.send(vec![schedule(
        "s",
        "2026-12-08T08:00:00Z",
        json!({"cron": "0 9 * * *"}),
    )])
    .await?;
    assert_eq!(h.published, 1);
    // An input that changes nothing publishes nothing.
    h.send(vec![SourceChange::Insert {
        element: node("x", "Other", "2026-12-08T08:00:00Z", json!({})),
    }])
    .await?;
    assert_eq!(h.published, 1);
    h.at(t("2026-12-08T09:00:00Z")).await?;
    assert_eq!(h.published, 2);
    // Output rows take the continuous model's ID as their namespace.
    let rows = [h.rows("Fire"), h.rows("ScheduleStatus")].concat();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| &*row.reference().namespace == ID));
    Ok(())
}
