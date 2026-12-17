// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{digest::canonical, ContinuousPolicyFactory};
use anyhow::Context;
use drasi_plugin_sdk::contracts::{
    BootstrapCompletion, BootstrapWatermark, ComponentId, ComponentUpdateData, OutputCursor,
    OutputReadError, SnapshotProvider, StreamId,
};
use drasi_plugin_sdk::types::models::{ElementMetadata, ElementPropertyMap, ElementValue};
use drasi_plugin_sdk::{
    __host::ExportedPlugin,
    lifecycle::{DisposeReason, StateIntent, StopMode},
    testing::{contexts, update_request},
    Factory,
};
use serde_json::{json, Value};

const ID: &str = "8f0d5d3c-4a8e-4f7e-9d43-3b0f0e3f2a11";

const PLACEMENT: &str = r#"package gpu.placement
import rego.v1

region_allowed if input.cluster.region in input.policy.allowed_regions
region_allowed if input.policy.allowed_regions == ["*"]

reasons contains "region-not-permitted" if not region_allowed
reasons contains "purpose-not-permitted" if not input.workload.purpose in input.policy.allowed_purposes
reasons contains "classification-not-permitted" if not input.data_profile.classification in input.policy.allowed_classifications
reasons contains "customer-mismatch" if input.data_profile.customer_id != input.policy.customer_id

default allow := false
allow if count(reasons) == 0

decision := {"allow": allow, "reasons": sort(reasons)}
"#;

/// The demo's context validation and Allow/Deny/Unknown mapping, as a
/// second module over the unchanged placement module.
const ELIGIBILITY: &str = r#"package gpu.eligibility
import rego.v1

valid_context if {
    input.data_profile.classification in data.valid_classifications
    input.data_profile.revision > 0
    input.data_profile.authority_ref != ""
    input.workload.purpose in data.valid_purposes
}

default result := {"authorization": "Unknown", "reasons": ["invalid-policy-context"]}

result := {"authorization": "Allow", "reasons": []} if {
    valid_context
    data.gpu.placement.decision.allow
}

result := {"authorization": "Deny", "reasons": data.gpu.placement.decision.reasons} if {
    valid_context
    not data.gpu.placement.decision.allow
}
"#;

fn base(extra: Value) -> Value {
    let mut value = json!({
        "stream": "policy/out",
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := input.n > data.limit\n"}],
        "data": {"limit": 10},
        "query": "data.t.big",
        "labels": ["Item"],
        "outputProperties": {"big": "$decision", "n": "$input.n"},
        "input": {"n": "$properties.n"},
    });
    let (Value::Object(base), Value::Object(extra)) = (&mut value, extra) else {
        unreachable!()
    };
    base.extend(extra);
    value
}

fn create(configuration: Value) -> Result<ContinuousPolicy> {
    ContinuousPolicy::new(
        ContinuousPolicyFactory
            .metadata()
            .descriptor(ComponentId::try_new(ID)?)?,
        configuration,
        None,
    )
}

async fn start(configuration: Value) -> Result<ContinuousPolicy> {
    let mut policy = create(configuration)?;
    policy.initialize(&contexts::initialize()).await?;
    policy.start(&mut contexts::start()).await?;
    Ok(policy)
}

fn node(id: &str, label: &str, time: u64, properties: Value) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: vec![Arc::from(label)].into(),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(properties),
    }
}

fn item(id: &str, time: u64, n: i64) -> Element {
    node(id, "Item", time, json!({"n": n}))
}

fn insert(element: Element) -> SourceChange {
    SourceChange::Insert { element }
}

fn deletion(id: &str, time: u64) -> SourceChange {
    SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([]),
            effective_from: time,
        },
    }
}

fn input(changes: &[SourceChange], sequence: u64) -> Result<InputEnvelope> {
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_changes(
            changes,
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?,
    })
}

fn decode(
    mut outputs: Vec<OutputEnvelope>,
    policy: &ContinuousPolicy,
) -> Result<Vec<SourceChange>> {
    assert_eq!(outputs.len(), 1);
    let output = outputs.pop().context("missing output")?;
    assert_eq!(output.port.as_str(), "out");
    let progress = GraphProducerProgress::from_envelope(&output.envelope)?
        .context("missing policy progress")?;
    assert_eq!(progress.sequence(), output.envelope.system().sequence());
    assert_eq!(progress.sequence(), policy.sequence);
    assert_eq!(progress.identity().component_id().as_str(), ID);
    Ok(GraphChangeCodec::decode_changes(&output.envelope)?)
}

async fn emit(
    policy: &mut ContinuousPolicy,
    changes: &[SourceChange],
) -> Result<Vec<SourceChange>> {
    let envelope = input(changes, policy.sequence + 1)?;
    let outputs = policy.transform(envelope).await?;
    decode(outputs, policy)
}

fn property(element: &Element, name: &str) -> Value {
    Value::from(element.get_property(name))
}

fn element(change: &SourceChange) -> &Element {
    match change {
        SourceChange::Insert { element } | SourceChange::Replace { element } => element,
        other => panic!("expected an element change, got {other:?}"),
    }
}

fn reader(policy: &ContinuousPolicy) -> Result<Arc<dyn SnapshotProvider>> {
    policy
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|readers| readers.snapshot())
        .cloned()
        .context("missing snapshot reader")
}

async fn snapshot_rows(policy: &ContinuousPolicy) -> Result<HashMap<ElementReference, Element>> {
    let snapshot = reader(policy)?.snapshot().await?;
    assert_eq!(snapshot.cursor().sequence(), policy.sequence);
    snapshot
        .records()
        .values()
        .map(|record| {
            let element = Element::try_from(GraphChangeCodec::decode_element(record)?)?;
            Ok((element.reference().clone(), element))
        })
        .collect()
}

async fn apply(
    policy: &mut ContinuousPolicy,
    current: Value,
    proposed: Value,
) -> Result<(), ApplyError> {
    let request = update_request(
        &ContinuousPolicyFactory,
        &ComponentId::try_new(ID).expect("id"),
        current,
        proposed,
    );
    let assessment = PluginManagement::assess(policy, &request)?;
    let update = ApplyUpdateRequest {
        operation_id: "op".into(),
        request,
        plan: assessment.plan().context("plan")?,
        live_facts: None,
    };
    policy
        .management()
        .context("management")?
        .apply(&contexts::apply(UpdateBoundary::Pause), &update)
        .await
}

async fn drain(policy: &mut ContinuousPolicy) -> Result<Vec<SourceChange>> {
    let mut changes = Vec::new();
    while policy.has_pending_emissions() {
        let outputs = policy.continue_transform().await?;
        changes.extend(decode(outputs, policy)?);
    }
    Ok(changes)
}

#[test]
fn plugin_exports_and_constructs_through_the_factory() -> Result<()> {
    ExportedPlugin::new(crate::plugin()?)?;
    let metadata = ContinuousPolicyFactory.metadata();
    assert_eq!(
        &*metadata.implementation.name,
        "drasi.continuous-model/policy"
    );
    drasi_plugin_sdk::config::ensure_camel_case(&metadata.configuration)?;
    assert!(metadata.capabilities.management && metadata.capabilities.continuations);
    let request = drasi_plugin_sdk::testing::create_request(
        &ContinuousPolicyFactory,
        &ComponentId::try_new(ID)?,
        base(json!({})),
    );
    ContinuousPolicyFactory.create(
        &request,
        drasi_plugin_sdk::ControlSender::default(),
        drasi_plugin_sdk::ServiceBindings::none(),
    )?;
    let mut invalid = request.clone();
    invalid.configuration = base(json!({"query": "data.t.missing"}));
    assert!(ContinuousPolicyFactory
        .create(
            &invalid,
            drasi_plugin_sdk::ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none()
        )
        .is_err());
    Ok(())
}

#[test]
fn configuration_is_validated_up_front_and_normalized() -> Result<()> {
    for invalid in [
        base(json!({"unknown": 1})),
        base(json!({"modules": []})),
        base(
            json!({"modules": [{"name": "a", "source": "package a"}, {"name": "a", "source": "package b"}]}),
        ),
        base(json!({"modules": [{"name": "t.rego", "source": "package t\nbig := {"}]})),
        base(json!({"modules": [{"name": "t.rego", "source": "package t\nbig { true }"}]})),
        base(json!({"query": "data.t.missing"})),
        base(json!({"query": "t.big"})),
        base(json!({"regoVersion": "v2"})),
        base(json!({"onError": "ignore"})),
        base(json!({"timeoutMs": 0})),
        base(json!({"timeoutMs": 60001})),
        base(json!({"input": "$nope"})),
        base(json!({"outputProperties": {"x": "$"}})),
        base(json!({"outputProperties": {"x": "$properties.n"}})),
        base(json!({"outputProperties": {"policy_status": "$status"}})),
        base(json!({"outputLabel": ""})),
        base(json!({"labels": [""]})),
        base(json!({"maxPolicyBytes": 8})),
        base(json!({"maxDataBytes": 4})),
        base(json!({"modules": "package t"})),
        // The snake_case keys were renamed; the old ones are refused.
        base(json!({"rego_version": "v1"})),
        base(json!({"timeout_check_interval": 64})),
    ] {
        assert!(create(invalid.clone()).is_err(), "{invalid}");
    }
    let rego_v0 = base(json!({
        "regoVersion": "v0",
        "modules": [{"name": "t.rego", "source": "package t\nbig { input.n > data.limit }"}],
    }));
    create(rego_v0)?;

    let policy = create(json!({
        "stream": "policy/out",
        "modules": [{"name": "t.rego", "source": PLACEMENT}],
        "query": "data.gpu.placement.decision",
    }))?;
    let normalized = policy.configuration()?;
    assert_eq!(normalized["input"], json!("$properties"));
    assert_eq!(normalized["outputLabel"], json!("PolicyDecision"));
    assert_eq!(
        normalized["outputProperties"],
        json!({"decision": "$decision"})
    );
    assert_eq!(normalized["onError"], json!("emit"));
    assert_eq!(normalized["regoVersion"], json!("v1"));
    assert_eq!(normalized["timeoutMs"], json!(100));
    assert_eq!(create(normalized.clone())?.configuration()?, normalized);
    Ok(())
}

#[tokio::test]
async fn decisions_follow_inserts_patches_replaces_and_deletes() -> Result<()> {
    let mut policy = start(base(json!({}))).await?;
    let changes = emit(
        &mut policy,
        &[insert(item("a", 1, 5)), insert(item("b", 1, 20))],
    )
    .await?;
    assert_eq!(changes.len(), 2);
    let a = element(&changes[0]);
    assert!(matches!(changes[0], SourceChange::Insert { .. }));
    assert_eq!(a.reference(), &ElementReference::new("source", "a"));
    assert_eq!(&*a.metadata().labels, &[Arc::from("PolicyDecision")]);
    assert_eq!(a.effective_from(), 1);
    assert_eq!(property(a, "big"), json!(false));
    assert_eq!(property(a, "n"), json!(5));
    assert_eq!(property(a, "policy_status"), json!("decided"));
    assert_eq!(property(a, "policy_error"), Value::Null);
    let fingerprint = crate::digest::sha256_hex(canonical(&json!({"n": 5})).as_bytes());
    assert_eq!(property(a, "policy_input_fingerprint"), json!(fingerprint));
    let hash = property(a, "policy_hash");
    assert!(hash
        .as_str()
        .is_some_and(|hash| hash.starts_with("sha256:")));
    assert_eq!(property(element(&changes[1]), "big"), json!(true));
    assert_eq!(property(element(&changes[1]), "policy_hash"), hash);

    // An unrelated property change leaves the decision unchanged: nothing is emitted.
    let unchanged = emit(
        &mut policy,
        &[SourceChange::update(node(
            "a",
            "Item",
            2,
            json!({"other": 1}),
        ))],
    )
    .await?;
    assert!(unchanged.is_empty());
    assert_eq!(
        policy.inputs[&ElementReference::new("source", "a")].get_property("other"),
        &ElementValue::Integer(1)
    );

    // A patch that changes the decision replaces it.
    let changes = emit(
        &mut policy,
        &[SourceChange::update(node("a", "Item", 3, json!({"n": 11})))],
    )
    .await?;
    assert!(matches!(changes[..], [SourceChange::Replace { .. }]));
    assert_eq!(property(element(&changes[0]), "big"), json!(true));
    assert_eq!(element(&changes[0]).effective_from(), 3);

    // Removing the input property makes the input selector omit `n`, so the rule is undefined.
    let changes = emit(
        &mut policy,
        &[SourceChange::update_with_removals(
            node("a", "Item", 4, json!({})),
            ["n".into()].into(),
        )?],
    )
    .await?;
    let undefined = element(&changes[0]);
    assert_eq!(property(undefined, "policy_status"), json!("undefined"));
    assert_eq!(property(undefined, "big"), Value::Null);
    assert_eq!(property(undefined, "n"), Value::Null);

    // Relabelling out of the filter retracts; deleting an unknown element is ignored.
    let changes = emit(
        &mut policy,
        &[
            SourceChange::Replace {
                element: node("a", "Other", 5, json!({"n": 1})),
            },
            deletion("unknown", 5),
        ],
    )
    .await?;
    let SourceChange::Delete { metadata } = &changes[..].first().context("delete")? else {
        panic!("expected a delete, got {changes:?}");
    };
    assert_eq!(changes.len(), 1);
    assert_eq!(metadata.reference, ElementReference::new("source", "a"));
    assert_eq!(metadata.effective_from, 5);
    assert!(!policy
        .inputs
        .contains_key(&ElementReference::new("source", "a")));

    // Elements outside the filter are never retained or evaluated.
    assert!(emit(
        &mut policy,
        &[insert(node("c", "Other", 6, json!({"n": 50})))]
    )
    .await?
    .is_empty());
    assert!(emit(
        &mut policy,
        &[SourceChange::update(node("c", "Other", 7, json!({"n": 1})))]
    )
    .await?
    .is_empty());

    // Several changes to one element in a batch net to one change.
    let changes = emit(
        &mut policy,
        &[
            insert(item("d", 8, 1)),
            SourceChange::update(node("d", "Item", 8, json!({"n": 99}))),
            deletion("b", 8),
        ],
    )
    .await?;
    assert_eq!(changes.len(), 2);
    assert_eq!(property(element(&changes[0]), "big"), json!(true));
    assert!(
        matches!(&changes[1], SourceChange::Delete { metadata } if metadata.reference.element_id.as_ref() == "b")
    );
    let rows = snapshot_rows(&policy).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        property(&rows[&ElementReference::new("source", "d")], "big"),
        json!(true)
    );
    Ok(())
}

#[tokio::test]
async fn element_documents_copy_properties_and_relations() -> Result<()> {
    let mut policy = start(base(json!({
        "labels": [],
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := input\n"}],
        "input": "$",
        "outputLabel": "Echo",
        "outputProperties": {"kind": "$decision.kind", "out": "$element.out_node.id", "status": "$status", "literal": "$$decision"},
        "copyInputProperties": true,
        "provenance": false,
    })))
    .await?;
    let relation = Element::Relation {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", "r"),
            labels: vec![Arc::from("LINKS")].into(),
            effective_from: 1,
        },
        in_node: ElementReference::new("source", "x"),
        out_node: ElementReference::new("source", "y"),
        properties: ElementPropertyMap::from(json!({"w": 2, "policy_status": "forged"})),
    };
    let changes = emit(&mut policy, &[insert(relation)]).await?;
    let decision = element(&changes[0]);
    assert!(matches!(decision, Element::Node { .. }));
    assert_eq!(property(decision, "kind"), json!("relation"));
    assert_eq!(property(decision, "out"), json!("y"));
    assert_eq!(property(decision, "status"), json!("decided"));
    assert_eq!(property(decision, "literal"), json!("$decision"));
    assert_eq!(property(decision, "w"), json!(2));
    assert_eq!(property(decision, "policy_status"), json!("decided"));
    assert_eq!(property(decision, "policy_hash"), Value::Null);
    Ok(())
}

#[tokio::test]
async fn evaluation_errors_emit_or_fail_as_configured() -> Result<()> {
    let failing = json!({
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := 10 / input.n\n"}],
        "strictBuiltinErrors": true,
        "outputProperties": {"big": "$decision", "error": "$error"},
    });
    let mut emitting = start(base(failing.clone())).await?;
    let changes = emit(
        &mut emitting,
        &[insert(item("a", 1, 0)), insert(item("b", 1, 5))],
    )
    .await?;
    let error = element(&changes[0]);
    assert_eq!(property(error, "policy_status"), json!("error"));
    assert!(property(error, "policy_error")
        .as_str()
        .is_some_and(|m| !m.is_empty()));
    assert_eq!(property(error, "error"), property(error, "policy_error"));
    assert_eq!(property(element(&changes[1]), "big"), json!(2));

    let mut config = failing;
    config["onError"] = json!("fail");
    let mut strict = start(base(config)).await?;
    assert!(strict
        .transform(input(
            &[insert(item("b", 1, 5)), insert(item("a", 1, 0))],
            1
        )?)
        .await
        .is_err());
    assert!(strict.inputs.is_empty() && strict.published.is_empty() && strict.sequence == 0);
    let changes = emit(&mut strict, &[insert(item("b", 1, 5))]).await?;
    assert_eq!(property(element(&changes[0]), "big"), json!(2));
    Ok(())
}

#[tokio::test]
async fn limits_bound_inputs_decisions_time_and_retention() -> Result<()> {
    let mut limited = start(base(json!({
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := input\n"}],
        "input": "$properties",
        "maxInputBytes": 16,
        "maxRetainedInputs": 2,
    })))
    .await?;
    let changes = emit(
        &mut limited,
        &[insert(node(
            "a",
            "Item",
            1,
            json!({"n": "a long string value"}),
        ))],
    )
    .await?;
    assert!(property(element(&changes[0]), "policy_error")
        .as_str()
        .is_some_and(|m| m.contains("maxInputBytes")));
    emit(&mut limited, &[insert(item("b", 1, 1))]).await?;
    assert!(limited
        .transform(input(&[insert(item("c", 1, 1))], 3)?)
        .await
        .is_err());
    // Replacing a retained element does not grow retention.
    emit(
        &mut limited,
        &[
            insert(item("b", 2, 2)),
            deletion("a", 2),
            insert(item("c", 2, 1)),
        ],
    )
    .await?;

    let mut slow = start(base(json!({
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := count([x | some x in numbers.range(1, 100000000)])\n"}],
        "timeoutMs": 5,
        "timeoutCheckInstructions": 1,
    })))
    .await?;
    let changes = emit(&mut slow, &[insert(item("a", 1, 1))]).await?;
    assert_eq!(
        property(element(&changes[0]), "policy_status"),
        json!("error")
    );
    Ok(())
}

#[tokio::test]
async fn lifecycle_gates_input_and_erase_retires_state() -> Result<()> {
    let mut policy = create(base(json!({})))?;
    assert!(policy
        .transform(input(&[insert(item("a", 1, 1))], 1)?)
        .await
        .is_err());
    assert!(matches!(
        reader(&policy)?.snapshot().await,
        Err(OutputReadError::NotReady(_))
    ));
    policy.initialize(&contexts::initialize()).await?;
    policy.start(&mut contexts::start()).await?;
    assert!(policy.start(&mut contexts::start()).await.is_err());
    assert!(policy.transform(input(&[], 1)?).await.is_ok());
    let mut control = input(&[], 2)?;
    control.port = PortId::try_new("other")?;
    assert!(policy.transform(control).await.is_err());
    emit(&mut policy, &[insert(item("a", 1, 50))]).await?;
    policy.pause(&contexts::pause()).await?;
    assert!(policy
        .transform(input(&[insert(item("b", 1, 1))], 3)?)
        .await
        .is_err());
    policy.resume(&contexts::resume()).await?;
    emit(&mut policy, &[insert(item("b", 1, 1))]).await?;
    assert!(policy
        .dispose(&contexts::dispose(
            DisposeReason::Removal,
            StateIntent::Erase,
            1
        )?)
        .await
        .is_err());
    policy.stop(&contexts::stop(StopMode::Drain)).await?;
    // Stop preserves state for a later start.
    policy.start(&mut contexts::start()).await?;
    assert_eq!(snapshot_rows(&policy).await?.len(), 2);
    policy.stop(&contexts::stop(StopMode::Abort)).await?;
    policy
        .dispose(&contexts::dispose(
            DisposeReason::Removal,
            StateIntent::Erase,
            1,
        )?)
        .await?;
    policy
        .dispose(&contexts::dispose(
            DisposeReason::Removal,
            StateIntent::Erase,
            2,
        )?)
        .await?;
    assert!(policy.inputs.is_empty() && policy.published.is_empty());
    assert!(matches!(
        reader(&policy)?.snapshot().await,
        Err(OutputReadError::Retired)
    ));
    assert!(policy.start(&mut contexts::start()).await.is_err());
    Ok(())
}

#[test]
fn assessment_classifies_changes() -> Result<()> {
    let id = ComponentId::try_new(ID)?;
    let assess = |proposed: Value| {
        super::assess(&update_request(
            &ContinuousPolicyFactory,
            &id,
            base(json!({})),
            proposed,
        ))
    };
    let boundary = |assessment: Assessment| assessment.plan().map(|plan| plan.mode);
    let pause = boundary(Assessment::supported(
        UpdateBoundary::Pause,
        ComponentUpdateData::Preserve,
    ));
    let replace = boundary(Assessment::supported(
        UpdateBoundary::Replace,
        ComponentUpdateData::Preserve,
    ));
    assert_eq!(boundary(assess(base(json!({})))?), pause);
    for in_place in [
        json!({"data": {"limit": 1}}),
        json!({"modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := input.n > 1\n"}]}),
        json!({"outputLabel": "X"}),
        json!({"onError": "fail"}),
        json!({"timeoutMs": 7}),
        json!({"input": {"n": "$properties.m"}}),
    ] {
        assert_eq!(
            boundary(assess(base(in_place.clone()))?),
            pause,
            "{in_place}"
        );
    }
    for replaced in [
        json!({"stream": "policy/other"}),
        json!({"labels": ["Other"]}),
        json!({"bootstrap": true}),
    ] {
        assert_eq!(
            boundary(assess(base(replaced.clone()))?),
            replace,
            "{replaced}"
        );
    }
    assert!(assess(base(json!({"query": "data.t.none"}))).is_err());
    let mut other = update_request(
        &ContinuousPolicyFactory,
        &id,
        base(json!({})),
        base(json!({})),
    );
    other.proposed.id = ComponentId::try_new("0a6f6a51-2b3e-4f26-8c4f-0e8b7c0e7d11")?;
    assert!(super::assess(&other).is_err());
    Ok(())
}

#[tokio::test]
async fn managed_updates_reevaluate_and_continue_with_changed_decisions_only() -> Result<()> {
    let current = base(json!({"provenance": false}));
    let mut policy = start(current.clone()).await?;
    emit(
        &mut policy,
        &[
            insert(item("a", 1, 5)),
            insert(item("b", 2, 50)),
            insert(item("c", 3, 15)),
        ],
    )
    .await?;

    // Updates require a completed pause.
    let proposed = base(json!({"provenance": false, "data": {"limit": 20}}));
    assert!(matches!(
        apply(&mut policy, current.clone(), proposed.clone()).await,
        Err(ApplyError::Refused { .. })
    ));
    policy.pause(&contexts::pause()).await?;
    // A stale current configuration is refused.
    assert!(apply(
        &mut policy,
        base(json!({"provenance": false, "data": {"limit": 1}})),
        proposed.clone()
    )
    .await
    .is_err());
    apply(&mut policy, current, proposed.clone()).await?;
    assert_eq!(
        policy.configuration()?,
        PolicyConfig::parse(proposed.clone()).map(|c| serde_json::to_value(&c))??
    );
    assert!(
        !policy.has_pending_emissions(),
        "nothing is emitted while paused"
    );
    policy.resume(&contexts::resume()).await?;
    let changes = drain(&mut policy).await?;
    // Only `c` (15 > 20 is now false) changed.
    assert_eq!(changes.len(), 1);
    let c = element(&changes[0]);
    assert!(matches!(changes[0], SourceChange::Replace { .. }));
    assert_eq!(c.reference(), &ElementReference::new("source", "c"));
    assert_eq!(property(c, "big"), json!(false));
    assert_eq!(c.effective_from(), 3);
    assert_eq!(
        property(
            &snapshot_rows(&policy).await?[&ElementReference::new("source", "c")],
            "big"
        ),
        json!(false)
    );

    // An input that touches a pending row supersedes the re-evaluation.
    policy.pause(&contexts::pause()).await?;
    let relabelled =
        base(json!({"provenance": false, "data": {"limit": 20}, "outputLabel": "Big"}));
    apply(&mut policy, proposed, relabelled.clone()).await?;
    assert_eq!(policy.pending.len(), 3);
    policy.resume(&contexts::resume()).await?;
    let changes = emit(&mut policy, &[insert(item("a", 4, 5))]).await?;
    assert_eq!(
        &*element(&changes[0]).metadata().labels,
        &[Arc::from("Big")]
    );
    assert_eq!(policy.pending.len(), 2);
    let changes = drain(&mut policy).await?;
    assert_eq!(changes.len(), 2);
    assert!(changes
        .iter()
        .all(|change| element(change).effective_from() == 4));

    // A failing re-evaluation under onError: fail leaves the continuous model unchanged.
    policy.pause(&contexts::pause()).await?;
    let failing = base(json!({
        "provenance": false, "data": {"limit": 20}, "outputLabel": "Big", "onError": "fail",
        "strictBuiltinErrors": true,
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := 1 / (input.n - 5)\n"}],
    }));
    assert!(matches!(
        apply(&mut policy, relabelled.clone(), failing).await,
        Err(ApplyError::Failed(_))
    ));
    assert_eq!(
        policy.configuration()?,
        PolicyConfig::parse(relabelled.clone()).map(|c| serde_json::to_value(&c))??
    );
    assert!(policy.pending.is_empty());

    // Lowering retention below the live count needs a new instance.
    let request = update_request(
        &ContinuousPolicyFactory,
        &ComponentId::try_new(ID)?,
        relabelled.clone(),
        base(
            json!({"provenance": false, "data": {"limit": 20}, "outputLabel": "Big", "maxRetainedInputs": 1}),
        ),
    );
    assert_eq!(
        PluginManagement::assess(&policy, &request)?
            .plan()
            .map(|plan| plan.mode),
        Assessment::supported(UpdateBoundary::Replace, ComponentUpdateData::Preserve)
            .plan()
            .map(|plan| plan.mode)
    );
    Ok(())
}

#[tokio::test]
async fn provenance_hash_changes_with_the_policy() -> Result<()> {
    let current = base(json!({}));
    let mut policy = start(current.clone()).await?;
    let changes = emit(&mut policy, &[insert(item("a", 1, 5))]).await?;
    let before = property(element(&changes[0]), "policy_hash");
    policy.pause(&contexts::pause()).await?;
    apply(&mut policy, current, base(json!({"data": {"limit": 11}}))).await?;
    policy.resume(&contexts::resume()).await?;
    let changes = drain(&mut policy).await?;
    assert_eq!(changes.len(), 1);
    let after = property(element(&changes[0]), "policy_hash");
    assert_ne!(before, after);
    assert_eq!(property(element(&changes[0]), "big"), json!(false));
    Ok(())
}

fn customer_eu() -> Value {
    json!({
        "policy_id": "customer-eu", "name": "Customer EU", "customer_id": "customer-eu",
        "allowed_regions": ["northeurope", "westeurope"],
        "allowed_purposes": ["customer-support"],
        "allowed_classifications": ["restricted"],
        "authority_ref": "contract://customer-eu/2026", "revision": 1
    })
}

fn demo_open() -> Value {
    json!({
        "policy_id": "demo-open", "name": "Demo open", "customer_id": "demo",
        "allowed_regions": ["*"], "allowed_purposes": ["demo"],
        "allowed_classifications": ["synthetic"],
        "authority_ref": "policy://demo-open", "revision": 1
    })
}

fn profile(customer: &str, classification: &str, policy: &str) -> Value {
    json!({
        "data_profile_id": format!("{customer}-{classification}"), "customer_id": customer,
        "classification": classification, "policy_id": policy,
        "authority_ref": format!("profile://{customer}"), "revision": 1
    })
}

fn cluster(id: &str, region: &str) -> Value {
    json!({"cluster_id": id, "name": id, "region": region, "revision": 1})
}

/// One workload/cluster pair row, as an upstream continuous query returns it.
fn pair(workload: &str, purpose: &str, profile: Value, policy: Value, cluster: Value) -> Element {
    let id = format!(
        "{workload}/{}",
        cluster["cluster_id"].as_str().expect("cluster id")
    );
    node(
        &id,
        "PlacementPair",
        1,
        json!({
            "workload_id": workload,
            "data_profile_id": profile["data_profile_id"],
            "purpose": purpose,
            "data_profile": profile,
            "policy": policy,
            "cluster": cluster,
        }),
    )
}

fn placement_input() -> Value {
    json!({
        "workload": {
            "workload_id": "$properties.workload_id",
            "data_profile_id": "$properties.data_profile_id",
            "purpose": "$properties.purpose"
        },
        "data_profile": "$properties.data_profile",
        "policy": "$properties.policy",
        "cluster": "$properties.cluster"
    })
}

fn placement_pairs() -> Vec<SourceChange> {
    let eu = profile("customer-eu", "restricted", "customer-eu");
    let demo = profile("demo", "synthetic", "demo-open");
    vec![
        insert(pair(
            "w-eu",
            "customer-support",
            eu.clone(),
            customer_eu(),
            cluster("eu-primary", "westeurope"),
        )),
        insert(pair(
            "w-eu",
            "customer-support",
            eu.clone(),
            customer_eu(),
            cluster("eu-recovery", "northeurope"),
        )),
        insert(pair(
            "w-eu",
            "customer-support",
            eu.clone(),
            customer_eu(),
            cluster("us-spare", "eastus"),
        )),
        insert(pair(
            "w-eu-demo",
            "demo",
            eu,
            customer_eu(),
            cluster("eu-primary", "westeurope"),
        )),
        insert(pair(
            "w-mixed",
            "customer-support",
            profile("demo", "synthetic", "customer-eu"),
            customer_eu(),
            cluster("eu-primary", "westeurope"),
        )),
        insert(pair(
            "w-demo",
            "demo",
            demo,
            demo_open(),
            cluster("us-spare", "eastus"),
        )),
    ]
}

fn by_id(changes: &[SourceChange]) -> HashMap<String, Element> {
    changes
        .iter()
        .map(|change| {
            let element = element(change).clone();
            (element.reference().element_id.to_string(), element)
        })
        .collect()
}

/// gpu-cluster-lab's placement.rego, unchanged, driven purely by configuration.
#[tokio::test]
async fn gpu_lab_placement_policy_runs_from_configuration() -> Result<()> {
    let mut policy = start(json!({
        "stream": "placement-eligibility",
        "modules": [{"name": "placement.rego", "source": PLACEMENT}],
        "query": "data.gpu.placement.decision",
        "labels": ["PlacementPair"],
        "input": placement_input(),
        "outputLabel": "PlacementEligibility",
        "outputProperties": {
            "workload_id": "$input.workload.workload_id",
            "cluster_id": "$input.cluster.cluster_id",
            "region": "$input.cluster.region",
            "allowed": "$decision.allow",
            "reasons": "$decision.reasons"
        },
        "timeoutMs": 50,
        "timeoutCheckInstructions": 64,
        "onError": "emit"
    }))
    .await?;
    let decisions = by_id(&emit(&mut policy, &placement_pairs()).await?);
    let expect = |id: &str, allowed: bool, reasons: Value| {
        let decision = &decisions[id];
        assert_eq!(
            &*decision.metadata().labels,
            &[Arc::from("PlacementEligibility")],
            "{id}"
        );
        assert_eq!(property(decision, "allowed"), json!(allowed), "{id}");
        assert_eq!(property(decision, "reasons"), reasons, "{id}");
        assert_eq!(
            property(decision, "policy_status"),
            json!("decided"),
            "{id}"
        );
    };
    expect("w-eu/eu-primary", true, json!([]));
    expect("w-eu/eu-recovery", true, json!([]));
    expect("w-eu/us-spare", false, json!(["region-not-permitted"]));
    expect(
        "w-eu-demo/eu-primary",
        false,
        json!(["purpose-not-permitted"]),
    );
    expect(
        "w-mixed/eu-primary",
        false,
        json!(["classification-not-permitted", "customer-mismatch"]),
    );
    expect("w-demo/us-spare", true, json!([]));
    assert_eq!(
        property(&decisions["w-eu/us-spare"], "cluster_id"),
        json!("us-spare")
    );
    assert_eq!(
        property(&decisions["w-eu/us-spare"], "workload_id"),
        json!("w-eu")
    );

    // A policy edit arriving through the upstream rows re-decides only that pair.
    let mut widened = customer_eu();
    widened["allowed_regions"] = json!(["eastus", "northeurope", "westeurope"]);
    widened["revision"] = json!(2);
    let changes = emit(
        &mut policy,
        &[SourceChange::update(node(
            "w-eu/us-spare",
            "PlacementPair",
            2,
            json!({"policy": widened}),
        ))],
    )
    .await?;
    assert_eq!(changes.len(), 1);
    assert_eq!(property(element(&changes[0]), "allowed"), json!(true));
    assert_eq!(property(element(&changes[0]), "reasons"), json!([]));
    Ok(())
}

/// The demo's Allow/Deny/Unknown authorization, context validation and a
/// managed policy-data update that re-emits only the affected decisions.
#[tokio::test]
async fn gpu_lab_eligibility_with_managed_policy_updates() -> Result<()> {
    let configuration = |purposes: Value| {
        json!({
            "stream": "placement-eligibility",
            "modules": [
                {"name": "placement.rego", "source": PLACEMENT},
                {"name": "eligibility.rego", "source": ELIGIBILITY}
            ],
            "data": {"valid_classifications": ["restricted", "synthetic"], "valid_purposes": purposes},
            "query": "data.gpu.eligibility.result",
            "labels": ["PlacementPair"],
            "input": placement_input(),
            "outputLabel": "PlacementEligibility",
            "outputProperties": {
                "workload_id": "$input.workload.workload_id",
                "cluster_id": "$input.cluster.cluster_id",
                "authorization": "$decision.authorization",
                "reasons": "$decision.reasons"
            },
            "provenance": false,
            "timeoutMs": 50
        })
    };
    let current = configuration(json!(["customer-support", "demo"]));
    let mut policy = start(current.clone()).await?;
    let mut pairs = placement_pairs();
    pairs.push(insert(pair(
        "w-training",
        "training",
        profile("demo", "synthetic", "demo-open"),
        demo_open(),
        cluster("us-spare", "eastus"),
    )));
    let decisions = by_id(&emit(&mut policy, &pairs).await?);
    let authorization = |decisions: &HashMap<String, Element>, id: &str| {
        (
            property(&decisions[id], "authorization"),
            property(&decisions[id], "reasons"),
        )
    };
    assert_eq!(
        authorization(&decisions, "w-eu/eu-primary"),
        (json!("Allow"), json!([]))
    );
    assert_eq!(
        authorization(&decisions, "w-eu/us-spare"),
        (json!("Deny"), json!(["region-not-permitted"]))
    );
    assert_eq!(
        authorization(&decisions, "w-demo/us-spare"),
        (json!("Allow"), json!([]))
    );
    assert_eq!(
        authorization(&decisions, "w-training/us-spare"),
        (json!("Unknown"), json!(["invalid-policy-context"]))
    );

    policy.pause(&contexts::pause()).await?;
    apply(
        &mut policy,
        current,
        configuration(json!(["customer-support", "demo", "training"])),
    )
    .await?;
    policy.resume(&contexts::resume()).await?;
    let changes = drain(&mut policy).await?;
    assert_eq!(changes.len(), 1);
    let decisions = by_id(&changes);
    assert_eq!(
        authorization(&decisions, "w-training/us-spare"),
        (json!("Deny"), json!(["purpose-not-permitted"]))
    );
    Ok(())
}

#[test]
fn the_policy_declares_a_volatile_output_with_its_current_decisions() {
    use drasi_plugin_sdk::contracts::{Capability, Claim, IdentityGrade};
    use drasi_plugin_sdk::testing::{claim_sets, KindDeclarations};
    let declarations = KindDeclarations::new(&ContinuousPolicyFactory);
    assert_eq!(
        claim_sets(&declarations.declare(base(json!({})), &[])),
        (
            [
                Claim::output(
                    Capability::OutputIdentity(IdentityGrade::Volatile),
                    PortId::output()
                ),
                Claim::output(Capability::StartingState, PortId::output()),
            ]
            .into(),
            Default::default()
        )
    );
    // The derived `bootstrap` setting asks for the inputs' current state.
    for (extra, expected) in [(json!({}), false), (json!({"bootstrap": true}), true)] {
        assert_eq!(
            declarations
                .declare(base(extra), &[])
                .relations
                .upstream_initial_state,
            Some(expected)
        );
    }
}

/// The producer of `source/out` and the cut of a starting state read from
/// it at `sequence`.
fn cut(sequence: u64) -> Result<(GraphProducerIdentity, BoundedBootstrapCuts)> {
    let producer = GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        ComponentId::try_new("30361edc-3edd-4da2-87a6-f229a3ac9baf")?,
        StreamId::try_new("source/out")?,
        1,
    )?;
    let watermark =
        BootstrapWatermark::from_output(&OutputCursor::try_new(producer.clone(), sequence)?);
    let cuts = BoundedBootstrapCuts::try_from(BootstrapCompletion {
        watermarks: vec![watermark],
        state: None,
    })?;
    Ok((producer, cuts))
}

/// A live input that `producer` numbered `sequence`.
fn produced(
    changes: &[SourceChange],
    producer: &GraphProducerIdentity,
    sequence: u64,
) -> Result<InputEnvelope> {
    let mut input = input(changes, sequence)?;
    GraphProducerProgress::annotate(&mut input.envelope, producer, sequence)?;
    Ok(input)
}

fn big(rows: &HashMap<ElementReference, Element>) -> Vec<(Value, Value)> {
    let mut rows = rows
        .values()
        .map(|row| (property(row, "n"), property(row, "big")))
        .collect::<Vec<_>>();
    rows.sort_by_key(|(n, _)| n.as_i64());
    rows
}

#[tokio::test]
async fn a_starting_state_is_evaluated_before_live_input() -> Result<()> {
    let mut policy = start(base(json!({"bootstrap": true}))).await?;
    let status = policy.bootstrap_status()?;
    assert!(status.configured && !status.complete && !status.reset_allowed);
    // Nothing is transformed before the starting state has arrived.
    assert!(policy
        .transform(input(&[insert(item("a", 1, 50))], 1)?)
        .await
        .is_err());
    policy
        .bootstrap(input(
            &[
                insert(item("a", 1, 50)),
                insert(node("x", "Other", 1, json!({"n": 99}))),
            ],
            1,
        )?)
        .await?;
    policy
        .bootstrap(input(&[insert(item("b", 2, 5))], 2)?)
        .await?;
    assert!(policy.published.is_empty());
    let (producer, cuts) = cut(4)?;
    policy.bootstrap_completed(cuts).await?;
    assert!(policy.bootstrap_status()?.complete);
    assert!(policy.bootstrap(input(&[], 3)?).await.is_err());
    // The decisions are the output's starting state: nothing is emitted.
    assert_eq!(policy.sequence, 0);
    assert!(!policy.has_pending_emissions());
    assert!(policy.continue_transform().await?.is_empty());
    assert_eq!(
        big(&snapshot_rows(&policy).await?),
        [(json!(5), json!(false)), (json!(50), json!(true))]
    );
    // Input the starting state already holds emits nothing and moves no
    // position.
    assert!(policy
        .transform(produced(&[insert(item("b", 2, 70))], &producer, 4)?)
        .await?
        .is_empty());
    assert_eq!(policy.sequence, 0);
    // Later input is evaluated against the loaded state.
    let outputs = policy
        .transform(produced(&[insert(item("b", 3, 60))], &producer, 5)?)
        .await?;
    let changes = decode(outputs, &policy)?;
    assert!(matches!(changes.as_slice(), [SourceChange::Replace { .. }]));
    assert_eq!(property(element(&changes[0]), "big"), json!(true));
    assert_eq!(policy.sequence, 1);
    // A producer other than the one the state was read from cannot continue it.
    let (other, _) = cut(0)?;
    let other = GraphProducerIdentity::volatile(
        "instance".into(),
        "graph".into(),
        other.component_id().clone(),
        StreamId::try_new("source/out")?,
        2,
    )?;
    assert!(policy
        .transform(produced(&[insert(item("c", 4, 1))], &other, 6)?)
        .await
        .is_err());
    assert_eq!(policy.sequence, 1);
    Ok(())
}

#[tokio::test]
async fn a_restart_emits_only_the_decisions_that_changed_while_stopped() -> Result<()> {
    let mut policy = start(base(json!({"bootstrap": true}))).await?;
    policy
        .bootstrap(input(
            &[
                insert(item("a", 1, 50)),
                insert(item("b", 1, 5)),
                insert(item("c", 1, 7)),
            ],
            1,
        )?)
        .await?;
    let (producer, cuts) = cut(1)?;
    policy.bootstrap_completed(cuts).await?;
    let outputs = policy
        .transform(produced(&[insert(item("d", 2, 70))], &producer, 2)?)
        .await?;
    assert_eq!(decode(outputs, &policy)?.len(), 1);
    policy.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(!policy.bootstrap_status()?.complete);

    // The state loaded at this start replaces the retained inputs.
    policy.start(&mut contexts::start()).await?;
    assert!(policy.inputs.is_empty());
    assert_eq!(policy.published.len(), 4);
    policy
        .bootstrap(input(
            &[
                insert(item("a", 3, 50)),
                insert(item("b", 3, 80)),
                insert(item("e", 3, 1)),
            ],
            3,
        )?)
        .await?;
    policy.bootstrap_completed(cut(9)?.1).await?;
    assert_eq!(policy.sequence, 1);
    assert!(policy.has_pending_emissions());
    let changes = drain(&mut policy).await?;
    assert_eq!(policy.sequence, 2);
    let (mut inserted, mut replaced, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
    for change in &changes {
        match change {
            SourceChange::Insert { element } => inserted.push(property(element, "n")),
            SourceChange::Replace { element } => replaced.push(property(element, "n")),
            SourceChange::Delete { metadata } => {
                deleted.push(metadata.reference.element_id.to_string());
            }
            other => panic!("unexpected change {other:?}"),
        }
    }
    deleted.sort();
    assert_eq!(inserted, [json!(1)]);
    assert_eq!(replaced, [json!(80)]);
    assert_eq!(deleted.len(), 2);
    assert_eq!(
        big(&snapshot_rows(&policy).await?),
        [
            (json!(1), json!(false)),
            (json!(50), json!(true)),
            (json!(80), json!(true))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_starting_state_publishes_nothing() -> Result<()> {
    let mut policy = start(base(json!({
        "bootstrap": true,
        "modules": [{"name": "t.rego", "source": "package t\nimport rego.v1\nbig := 10 / input.n\n"}],
        "strictBuiltinErrors": true,
        "onError": "fail",
        "maxRetainedInputs": 2,
    })))
    .await?;
    // More records than the component may retain fail the load.
    assert!(policy
        .bootstrap(input(
            &[
                insert(item("a", 1, 1)),
                insert(item("b", 1, 2)),
                insert(item("c", 1, 3)),
            ],
            1,
        )?)
        .await
        .is_err());
    assert!(policy.inputs.is_empty());
    policy
        .bootstrap(input(
            &[insert(item("a", 1, 0)), insert(item("b", 1, 5))],
            1,
        )?)
        .await?;
    // A record whose evaluation fails fails the start under `onError: fail`.
    assert!(policy.bootstrap_completed(cut(1)?.1).await.is_err());
    assert!(policy.published.is_empty() && !policy.bootstrap_status()?.complete);
    assert!(snapshot_rows(&policy).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn without_a_starting_state_a_restart_keeps_the_retained_inputs() -> Result<()> {
    let mut policy = start(base(json!({}))).await?;
    let status = policy.bootstrap_status()?;
    assert!(!status.configured && status.complete);
    // The graph completes the start without loading anything.
    policy
        .bootstrap_completed(BoundedBootstrapCuts::default())
        .await?;
    emit(&mut policy, &[insert(item("a", 1, 50))]).await?;
    policy.stop(&contexts::stop(StopMode::Drain)).await?;
    policy.start(&mut contexts::start()).await?;
    policy
        .bootstrap_completed(BoundedBootstrapCuts::default())
        .await?;
    assert_eq!(policy.inputs.len(), 1);
    assert!(!policy.has_pending_emissions());
    let changes = emit(&mut policy, &[insert(item("a", 2, 3))]).await?;
    assert!(matches!(changes.as_slice(), [SourceChange::Replace { .. }]));
    Ok(())
}

#[test]
fn only_the_label_filter_is_a_state_change_of_the_policy() {
    use drasi_plugin_sdk::contracts::FingerprintChange;
    use drasi_plugin_sdk::testing::KindDeclarations;
    let declarations = KindDeclarations::new(&ContinuousPolicyFactory);
    for (extra, expected) in [
        (
            json!({"labels": ["Item", "Other"]}),
            FingerprintChange::State,
        ),
        (
            json!({"modules": [{"name": "t.rego",
                                "source": "package t\nimport rego.v1\nbig := input.n >= data.limit\n"}]}),
            FingerprintChange::None,
        ),
        (json!({"data": {"limit": 20}}), FingerprintChange::None),
        (json!({"outputLabel": "Verdict"}), FingerprintChange::None),
        (json!({"timeoutMs": 50}), FingerprintChange::None),
        (json!({"maxRetainedInputs": 5}), FingerprintChange::None),
        (json!({"stream": "other/out"}), FingerprintChange::None),
    ] {
        assert_eq!(
            declarations.change(base(json!({})), base(extra.clone()), &[]),
            expected,
            "{extra}"
        );
    }
}

#[test]
fn each_policy_refusal_lands_at_its_setting() {
    use drasi_plugin_sdk::testing::KindDeclarations;
    let declarations = KindDeclarations::new(&ContinuousPolicyFactory);
    for (extra, field) in [
        (json!({"modules": []}), "modules"),
        (
            json!({"modules": [{"name": "t.rego", "source": "package t\n"},
                               {"name": "t.rego", "source": "package u\n"}]}),
            "modules[1]",
        ),
        (
            json!({"modules": [{"name": "t.rego", "source": "package t\nbig := {"}]}),
            "modules[0]",
        ),
        (json!({"query": "t.big"}), "query"),
        (json!({"query": "data.t.missing"}), "query"),
        (json!({"labels": [""]}), "labels"),
        (json!({"outputLabel": ""}), "outputLabel"),
        (
            json!({"outputProperties": {"policy_hash": "$decision"}}),
            "outputProperties",
        ),
        (json!({"input": {"n": "$nowhere.n"}}), "input"),
        (json!({"maxDataBytes": 2}), "data"),
    ] {
        assert_eq!(
            declarations
                .refusal(base(extra.clone()), &[])
                .field
                .as_deref(),
            Some(field),
            "{extra}"
        );
    }
}

struct Probe;

impl drasi_plugin_sdk::testing::ModelProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        input(
            &[insert(item(&format!("k{sequence}"), sequence, 50))],
            sequence,
        )
    }
    fn check_outputs(&self, sequence: u64, outputs: &[OutputEnvelope]) -> Result<()> {
        let [output] = outputs else {
            anyhow::bail!("one output per input");
        };
        let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
        anyhow::ensure!(
            matches!(&changes[..], [SourceChange::Insert { element }]
                if element.reference().element_id.as_ref() == format!("k{sequence}")
                    && property(element, "big") == json!(true)),
            "the output carries the new element's decision: {changes:?}"
        );
        Ok(())
    }
}

async fn conformance() -> Result<()> {
    use drasi_plugin_sdk::contracts::FingerprintChange;
    let suite = drasi_plugin_sdk::testing::ContinuousModelConformance::new(
        &ContinuousPolicyFactory,
        ID,
        Vec::new(),
    )?;
    let configuration = base(json!({}));
    suite.lifecycle(configuration.clone(), &Probe).await?;
    suite.cancelled_start(configuration.clone(), &Probe).await?;
    suite.unknown_port(configuration.clone(), &Probe).await?;
    suite.dispose_matrix(configuration.clone()).await?;
    suite.erase(configuration.clone()).await?;
    suite.configuration_round_trip(&[
        configuration.clone(),
        base(json!({"outputLabel": "Verdict", "timeoutMs": 50})),
    ])?;
    suite.change_matrix(
        &configuration,
        &[
            (
                base(json!({"labels": ["Item", "Other"]})),
                Some(FingerprintChange::State),
            ),
            (
                base(json!({"data": {"limit": 20}})),
                Some(FingerprintChange::None),
            ),
            (base(json!({"query": "data.t.missing"})), None),
        ],
    )?;
    suite
        .apply(configuration, base(json!({"data": {"limit": 1}})), &Probe)
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}
