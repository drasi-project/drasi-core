// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every `drasi.test/*` kind's four lists, its declarations for each
//! configuration that changes them, the fingerprints its change marks give,
//! and the settings its refusals name. The migration suites match these
//! claims, so they are exact.

use std::sync::Arc;

use drasi_plugin_sdk::contracts::{
    BoundClaims, Capability, Claim, ComponentId, FingerprintChange, Fingerprints, IdentityGrade,
    InstanceClaims, InstanceDeclaration, KindCapabilities, PortId,
};
use drasi_plugin_sdk::wire::{kind_lists, CreateRequest, DeclareRequest, DeclareResponse};
use drasi_plugin_sdk::{checked_declaration, continuous_model, Factory};
use serde_json::{json, Value};

use super::*;

const ID: &str = "92178c18-6de1-4403-8db3-9c9940289011";
const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

fn factories() -> Vec<Arc<dyn Factory>> {
    vec![
        Arc::new(SequenceSourceFactory),
        Arc::new(ContinuousKeyedTotalFactory),
        Arc::new(ContinuousMapFilterFactory),
        Arc::new(RecorderReactionFactory),
        Arc::new(DeliveryRecorderReactionFactory),
        Arc::new(ResultsViewReactionFactory),
    ]
}

fn factory(kind: &str) -> Arc<dyn Factory> {
    factories()
        .into_iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
        .unwrap()
}

/// Each kind's configuration with every setting written.
fn configuration(kind: &str) -> Value {
    match kind {
        TEST_SEQUENCE_SOURCE_KIND => {
            json!({"stream": "rows", "seed": 7, "keys": 4, "groups": 2, "label": "Row"})
        }
        TEST_KEYED_TOTAL_KIND => json!({
            "stream": "totals", "groupBy": "group", "sum": "value", "scale": 2,
            "label": "Total", "tag": "t",
        }),
        TEST_MAP_FILTER_KIND => json!({
            "stream": "kept", "modulus": 2, "remainder": 1, "scale": 3, "label": "Kept",
        }),
        _ => json!({"note": "n", "journal": "records.jsonl", "onPermanentFailure": "stall"}),
    }
}

/// `bound` names each bound slot and whether its resource provides
/// `persistence`.
fn request(kind: &str, configuration: Value, bound: &[(&str, bool)]) -> DeclareRequest {
    let id = ComponentId::try_new(ID).unwrap();
    let metadata = factory(kind).metadata();
    DeclareRequest {
        descriptor: metadata.descriptor(id.clone()).unwrap(),
        request: CreateRequest {
            id,
            implementation: metadata.implementation,
            configuration_version: metadata.configuration_version,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        },
        bound: bound
            .iter()
            .map(|(slot, persistent)| {
                let claims = if *persistent {
                    vec![Claim::component(Capability::Persistence)]
                } else {
                    Vec::new()
                };
                ((*slot).to_owned(), claims)
            })
            .collect::<BoundClaims>(),
        unresolved: Vec::new(),
    }
}

/// The SDK's checked answer, as the Host receives it.
fn answer(request: &DeclareRequest) -> DeclareResponse {
    let factory = factory(&request.request.implementation.name);
    checked_declaration(factory.as_ref(), &factory.metadata(), request).unwrap()
}

fn declared(request: &DeclareRequest) -> InstanceDeclaration {
    match answer(request) {
        DeclareResponse::Declared(declaration) => declaration,
        DeclareResponse::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn fingerprints(kind: &str, configuration: Value, unresolved: &[&str]) -> Fingerprints {
    let mut request = request(kind, configuration, &[]);
    request.unresolved = unresolved.iter().map(|place| (*place).to_owned()).collect();
    declared(&request).fingerprints.unwrap()
}

fn sorted(mut claims: InstanceClaims) -> InstanceClaims {
    claims.provides.sort();
    claims.requires.sort();
    claims
}

fn out(capability: Capability) -> Claim {
    Claim::output(capability, PortId::output())
}

#[test]
fn the_plugin_definition_is_accepted() -> anyhow::Result<()> {
    plugin()?;
    Ok(())
}

/// The lists each kind declares and publishes when the library loads (with
/// what they imply by the laws of the set), valid for its ports and slots.
#[test]
fn every_kind_publishes_valid_and_exact_lists() {
    // A delivery reaction's progress lives in the resource bound to
    // `delivery`, so the component itself claims no `persistence`.
    let delivery =
        KindCapabilities::new().with_requires(Claim::any_input(Capability::ExactlyOnceDelivery));
    let expected = [
        (TEST_SEQUENCE_SOURCE_KIND, kind_lists::volatile_source()),
        (TEST_KEYED_TOTAL_KIND, continuous_model::kind_capabilities()),
        (
            TEST_MAP_FILTER_KIND,
            kind_lists::volatile_continuous_model(),
        ),
        (TEST_RECORDER_KIND, KindCapabilities::new()),
        (TEST_DELIVERY_RECORDER_KIND, delivery),
        (TEST_RESULTS_VIEW_KIND, KindCapabilities::new()),
    ];
    let definition = plugin().unwrap();
    let published = &definition.metadata().factories;
    assert_eq!(published.len(), expected.len());
    for (kind, lists) in expected {
        let metadata = published
            .iter()
            .find(|metadata| metadata.implementation.name.as_ref() == kind)
            .unwrap_or_else(|| panic!("{kind} is published"));
        assert_eq!(factory(kind).metadata().kind_capabilities, lists, "{kind}");
        assert_eq!(metadata.kind_capabilities, lists.with_laws(), "{kind}");
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .unwrap_or_else(|defect| panic!("{kind}: {defect}"));
    }
}

/// For each configuration that changes what an instance claims: exactly
/// its claims, which the SDK has checked against the kind's lists.
#[test]
fn each_configuration_declares_exactly_its_claims() {
    let persistence = Claim::component(Capability::Persistence);
    let volatile = InstanceClaims::new().providing(out(VOLATILE));
    let durable = InstanceClaims::new()
        .providing(persistence.clone())
        .providing(out(DURABLE))
        .providing(out(Capability::Replay));
    let cases: Vec<(&str, &[(&str, bool)], InstanceClaims)> = vec![
        // A pulled sequence: volatile outputs, `persistence` with its state
        // on a persistent store.
        (TEST_SEQUENCE_SOURCE_KIND, &[], volatile.clone()),
        (
            TEST_SEQUENCE_SOURCE_KIND,
            &[("state", false)],
            volatile.clone(),
        ),
        (
            TEST_SEQUENCE_SOURCE_KIND,
            &[("state", true)],
            volatile.clone().providing(persistence.clone()),
        ),
        // An admitted sequence: its journal's identity; a persistent journal
        // also keeps its state.
        (
            TEST_SEQUENCE_SOURCE_KIND,
            &[("admission", false)],
            volatile.clone(),
        ),
        (
            TEST_SEQUENCE_SOURCE_KIND,
            &[("admission", false), ("state", false)],
            volatile.clone(),
        ),
        (
            TEST_SEQUENCE_SOURCE_KIND,
            &[("admission", true)],
            durable.clone(),
        ),
        (TEST_MAP_FILTER_KIND, &[], volatile.clone()),
        (TEST_RECORDER_KIND, &[], InstanceClaims::new()),
        (
            TEST_DELIVERY_RECORDER_KIND,
            &[("delivery", true)],
            InstanceClaims::new().requiring(Claim::input(
                Capability::ExactlyOnceDelivery,
                PortId::input(),
            )),
        ),
        // A snapshot input takes its producers' contents when they have
        // them; it requires nothing, so a stateless producer's empty
        // starting state is accepted.
        (TEST_RESULTS_VIEW_KIND, &[], InstanceClaims::new()),
    ];
    for (kind, bound, expected) in cases {
        let declaration = declared(&request(kind, configuration(kind), bound));
        assert_eq!(
            sorted(declaration.claims()),
            sorted(expected),
            "{kind} bound to {bound:?}"
        );
    }
}

/// The keyed total is the SDK's stateful continuous model: it declares exactly
/// what the runtime declares for its bound processing resource.
#[test]
fn the_keyed_total_declares_as_the_stateful_runtime() {
    for bound in [
        &[][..],
        &[("processing", false)][..],
        &[("processing", true)][..],
    ] {
        let request = request(
            TEST_KEYED_TOTAL_KIND,
            configuration(TEST_KEYED_TOTAL_KIND),
            bound,
        );
        let mut declaration = declared(&request);
        declaration.fingerprints = None;
        assert_eq!(
            declaration,
            continuous_model::declare(&request).unwrap(),
            "{bound:?}"
        );
    }
    let persistent = declared(&request(
        TEST_KEYED_TOTAL_KIND,
        configuration(TEST_KEYED_TOTAL_KIND),
        &[("processing", true)],
    ));
    assert!(persistent.claims().provides(
        Capability::Persistence,
        &drasi_plugin_sdk::contracts::Site::Component
    ));
}

/// One representative change of each setting moves exactly the fingerprints
/// its change mark names; derived settings move neither.
#[test]
fn each_setting_moves_the_fingerprints_its_mark_names() {
    use FingerprintChange::{None as Neither, Runtime, State};
    let reaction = [
        ("note", json!("other"), Neither),
        ("journal", json!("other.jsonl"), Runtime),
        ("onPermanentFailure", json!("skip"), Runtime),
    ];
    let cases: Vec<(&str, Vec<(&str, Value, FingerprintChange)>)> = vec![
        (
            TEST_SEQUENCE_SOURCE_KIND,
            vec![
                ("stream", json!("other"), Neither),
                ("seed", json!(8), Neither),
                ("label", json!("Other"), Neither),
                ("keys", json!(5), Runtime),
                ("groups", json!(3), Runtime),
            ],
        ),
        (
            TEST_KEYED_TOTAL_KIND,
            vec![
                ("stream", json!("other"), Neither),
                ("label", json!("Other"), Neither),
                ("tag", json!("u"), Runtime),
                ("groupBy", json!("key"), State),
                ("sum", json!("count"), State),
                ("scale", json!(3), State),
            ],
        ),
        (
            TEST_MAP_FILTER_KIND,
            vec![
                ("stream", json!("other"), Neither),
                ("modulus", json!(3), Neither),
                ("remainder", json!(0), Neither),
                ("scale", json!(4), Runtime),
                ("label", json!("Other"), Runtime),
            ],
        ),
        (TEST_RECORDER_KIND, reaction.to_vec()),
        (TEST_DELIVERY_RECORDER_KIND, reaction.to_vec()),
        (TEST_RESULTS_VIEW_KIND, reaction.to_vec()),
    ];
    for (kind, changes) in cases {
        let base = configuration(kind);
        let before = fingerprints(kind, base.clone(), &[]);
        assert_eq!(before.version, 1, "{kind}");
        assert_eq!(fingerprints(kind, base.clone(), &[]), before, "{kind}");
        for (field, value, expected) in changes {
            let mut changed = base.clone();
            changed[field] = value;
            assert_eq!(
                fingerprints(kind, changed, &[]).change_from(&before),
                expected,
                "{kind}.{field}"
            );
        }
    }
    // A value given as a secret placeholder never moves either fingerprint.
    let base = configuration(TEST_RECORDER_KIND);
    let mut changed = base.clone();
    changed["journal"] = json!("elsewhere.jsonl");
    assert_eq!(
        fingerprints(TEST_RECORDER_KIND, changed, &["/journal"]).change_from(&fingerprints(
            TEST_RECORDER_KIND,
            base,
            &["/journal"]
        )),
        Neither
    );
}

#[test]
fn refusals_name_their_setting() {
    let cases = [
        (TEST_SEQUENCE_SOURCE_KIND, "groups", json!(5), "groups"),
        (TEST_SEQUENCE_SOURCE_KIND, "keys", json!(0), "keys"),
        (TEST_SEQUENCE_SOURCE_KIND, "label", json!(""), "label"),
        (TEST_KEYED_TOTAL_KIND, "label", json!(""), "label"),
        (TEST_MAP_FILTER_KIND, "modulus", json!(0), "modulus"),
        (TEST_MAP_FILTER_KIND, "label", json!(""), "label"),
        (TEST_RECORDER_KIND, "journal", json!(""), "journal"),
        (TEST_DELIVERY_RECORDER_KIND, "journal", json!(""), "journal"),
        (TEST_RESULTS_VIEW_KIND, "journal", json!(""), "journal"),
    ];
    for (kind, field, value, refused) in cases {
        let mut configuration = configuration(kind);
        configuration[field] = value;
        match answer(&request(kind, configuration, &[])) {
            DeclareResponse::Refused(refusal) => {
                assert_eq!(refusal.field.as_deref(), Some(refused), "{kind}.{field}")
            }
            DeclareResponse::Declared(_) => panic!("{kind}.{field} must be refused"),
        }
    }
}
