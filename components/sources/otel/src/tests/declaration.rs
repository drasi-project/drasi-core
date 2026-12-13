// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, each instance's claims, the fingerprints of the
//! configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentId, ConfigurationRefusal, FingerprintChange, IdentityGrade,
    InstanceClaims, InstanceDeclaration, PortId, Site,
};
use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

/// Declares `configuration` as a host does, with each slot of `bound`
/// bound to resources that provide `persistence` or not, and the values at
/// `unresolved` given as secret placeholders.
fn declared(
    configuration: Value,
    bound: &[(&str, bool)],
    unresolved: &[&str],
) -> std::result::Result<InstanceDeclaration, ConfigurationRefusal> {
    let metadata = OtelSourceFactory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(&OtelSourceFactory, &id, configuration),
        descriptor: metadata.descriptor(id).unwrap(),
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
            .collect(),
        unresolved: unresolved.iter().map(|place| (*place).to_owned()).collect(),
    };
    match drasi_plugin_sdk::checked_declaration(&OtelSourceFactory, &metadata, &request)
        .expect("the declaration is within the kind's lists")
    {
        DeclareResponse::Declared(declaration) => Ok(declaration),
        DeclareResponse::Refused(refusal) => Err(refusal),
    }
}

fn out(capability: Capability) -> Claim {
    Claim::output(capability, PortId::output())
}

#[test]
fn the_lists_pass_the_load_check_and_are_reached() {
    let metadata = OtelSourceFactory.metadata();
    metadata
        .kind_capabilities
        .validate(&metadata.kind_sites())
        .unwrap();
    let lists = metadata.kind_capabilities.with_laws();
    let declarations: Vec<InstanceClaims> = [
        declared(base(), &[], &[]),
        declared(base(), &[("admission", true)], &[]),
    ]
    .into_iter()
    .map(|declaration| declaration.unwrap().claims().with_laws())
    .collect();
    for claim in lists.provides.iter().chain(&lists.may_provide) {
        let claim = match claim.site {
            Site::AnyOutput => out(claim.capability),
            _ => claim.clone(),
        };
        assert!(
            declarations
                .iter()
                .any(|claims| claims.provides.contains(&claim)),
            "no instance provides {claim}"
        );
    }
    // By the laws of the set: data kept at the component (a persistent
    // admission journal) requires stable component IDs, which the instance
    // that keeps it requires.
    let stable = Claim::component(Capability::StableComponentIds);
    assert!(lists.requires.is_empty());
    assert_eq!(lists.may_require, vec![stable.clone()]);
    assert!(declarations
        .iter()
        .any(|claims| claims.requires.contains(&stable)));
}

fn base() -> Value {
    grpc_config(4317)
}

/// Without admission the output carries a new volatile identity per
/// construction; a persistent admission journal gives it a durable identity
/// with replay (so it is restartable), and the projection state commits with
/// the journal; a volatile journal gives a volatile identity. A bound
/// `state` slot claims nothing: without admission the state stays in memory.
#[test]
fn claims_follow_the_admission_binding() {
    let volatile = InstanceClaims::new().providing(out(VOLATILE));
    let durable = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(out(DURABLE))
        .providing(out(Capability::Replay));
    for (bound, expected) in [
        (&[][..], &volatile),
        (&[("state", true)][..], &volatile),
        (&[("admission", false)][..], &volatile),
        (&[("admission", true)][..], &durable),
    ] {
        let claims = declared(base(), bound, &[]).unwrap().claims();
        assert_eq!(claims.with_laws(), expected.with_laws(), "{bound:?}");
    }
    assert!(declared(base(), &[("admission", true)], &[])
        .unwrap()
        .claims()
        .provides(
            Capability::RestartableOutput,
            &Site::Output(PortId::output())
        ));
}

/// Each field's class follows the boundary its update is planned at:
/// projection and access settings change neither fingerprint, listener
/// settings only the runtime fingerprint, and the metric identity, which
/// every stored projection key depends on, the state fingerprint.
#[test]
fn fingerprints_follow_the_change_class_of_each_field() {
    let fingerprints = |configuration: Value| {
        declared(configuration, &[], &[])
            .unwrap()
            .fingerprints
            .unwrap()
    };
    let current = base();
    for (to, expected) in [
        (json!({}), FingerprintChange::None),
        (json!({"authToken": TOKEN}), FingerprintChange::None),
        (
            json!({"allowUnauthenticated": true}),
            FingerprintChange::None,
        ),
        (json!({"rateLimitPerSecond": 3}), FingerprintChange::None),
        (
            json!({"metricAllowlist": ["other"]}),
            FingerprintChange::None,
        ),
        (
            json!({"destinationAttributes": ["peer.service"]}),
            FingerprintChange::None,
        ),
        (json!({"spanKinds": ["SERVER"]}), FingerprintChange::None),
        (json!({"heartbeatMetric": "up"}), FingerprintChange::None),
        (json!({"heartbeatEventName": "up"}), FingerprintChange::None),
        (json!({"logMinSeverity": "WARN"}), FingerprintChange::None),
        (
            json!({"logEventNameAllowlist": ["e"]}),
            FingerprintChange::None,
        ),
        (json!({"logEventTtlMs": 60000}), FingerprintChange::None),
        (json!({"dependencyTtlMs": 60000}), FingerprintChange::None),
        (
            json!({"maxServices": 7, "maxMetrics": 7, "maxDependencies": 7, "maxLogEvents": 7}),
            FingerprintChange::None,
        ),
        (json!({"rejectDerived": false}), FingerprintChange::None),
        (json!({"stream": "other"}), FingerprintChange::None),
        (json!({"host": "127.0.0.2"}), FingerprintChange::Runtime),
        (
            json!({"protocols": ["grpc", "http"]}),
            FingerprintChange::Runtime,
        ),
        (json!({"grpcPort": 4318}), FingerprintChange::Runtime),
        (json!({"httpPort": 4319}), FingerprintChange::Runtime),
        (json!({"timeoutMs": 5000}), FingerprintChange::Runtime),
        (json!({"ingressCapacity": 16}), FingerprintChange::Runtime),
        (json!({"maxMessageBytes": 1024}), FingerprintChange::Runtime),
        (json!({"maxConnections": 7}), FingerprintChange::Runtime),
        (
            json!({"headerReadTimeoutMs": 7}),
            FingerprintChange::Runtime,
        ),
        (
            json!({"metricIdentityAttributes": ["region"]}),
            FingerprintChange::State,
        ),
    ] {
        let proposed = with(current.clone(), to.clone());
        assert_eq!(
            fingerprints(proposed).change_from(&fingerprints(current.clone())),
            expected,
            "{to}"
        );
    }
}

/// A secret's value, written or as a placeholder, never enters a
/// fingerprint.
#[test]
fn secrets_never_change_a_fingerprint() {
    let with_token = |token: &str| with(base(), json!({"authToken": token}));
    let one = declared(with_token(TOKEN), &[], &[]).unwrap().fingerprints;
    let other = declared(with_token("another-token-of-16-or-more"), &[], &[])
        .unwrap()
        .fingerprints;
    let placeholder = declared(
        with_token("${secret:otel-source-token}"),
        &[],
        &["/authToken"],
    )
    .unwrap()
    .fingerprints;
    assert_eq!(one, other);
    assert_eq!(one, placeholder);
}

/// The factory's own rules refuse at the setting they are about.
#[test]
fn refusals_name_their_setting() {
    for (configuration, field) in [
        (json!({"host": "0.0.0.0"}), "host"),
        (json!({"protocols": []}), "protocols"),
        (json!({"protocols": ["grpc", "grpc"]}), "protocols"),
        (
            json!({"protocols": ["http", "grpc"], "grpcPort": 4400, "httpPort": 4400}),
            "grpcPort",
        ),
        (json!({"ingressCapacity": 2}), "ingressCapacity"),
        (json!({"spanKinds": ["CLIENT", "CLIENT"]}), "spanKinds"),
        (json!({"metricAllowlist": [""]}), "metricAllowlist"),
        (json!({"logEventTtlMs": 0}), "logEventTtlMs"),
        (json!({"maxServices": 0}), "maxServices"),
    ] {
        let configuration = with(base(), configuration);
        let refusal = declared(configuration.clone(), &[], &[]).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}
