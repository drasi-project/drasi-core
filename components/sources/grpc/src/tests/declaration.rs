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
    let metadata = GrpcSourceFactory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(&GrpcSourceFactory, &id, configuration),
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
    match drasi_plugin_sdk::checked_declaration(&GrpcSourceFactory, &metadata, &request)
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
    let metadata = GrpcSourceFactory.metadata();
    metadata
        .kind_capabilities
        .validate(&metadata.kind_sites())
        .unwrap();
    let lists = metadata.kind_capabilities.with_laws();
    let declarations: Vec<InstanceClaims> = [
        declared(base(9000), &[], &[]),
        declared(base(9000), &[("admission", true)], &[]),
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

/// Without admission the output carries a new volatile identity per
/// construction; a persistent admission journal gives it a durable identity
/// with replay (so it is restartable); a volatile journal a volatile one.
#[test]
fn claims_follow_the_admission_binding() {
    let volatile = InstanceClaims::new().providing(out(VOLATILE));
    let durable = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(out(DURABLE))
        .providing(out(Capability::Replay));
    for (bound, expected) in [
        (&[][..], &volatile),
        (&[("admission", false)][..], &volatile),
        (&[("admission", true)][..], &durable),
    ] {
        let claims = declared(base(9000), bound, &[]).unwrap().claims();
        assert_eq!(claims.with_laws(), expected.with_laws(), "{bound:?}");
    }
    assert!(declared(base(9000), &[("admission", true)], &[])
        .unwrap()
        .claims()
        .provides(
            Capability::RestartableOutput,
            &Site::Output(PortId::output())
        ));
}

/// Each field's class follows the boundary its update is planned at:
/// in-place fields change neither fingerprint, restart fields only the
/// runtime fingerprint; no field invalidates state.
#[test]
fn fingerprints_follow_the_change_class_of_each_field() {
    let fingerprints = |configuration: Value| {
        declared(configuration, &[], &[])
            .unwrap()
            .fingerprints
            .unwrap()
    };
    let current = base(9000);
    for (to, expected) in [
        (json!({}), FingerprintChange::None),
        (json!({"authToken": TOKEN}), FingerprintChange::None),
        (
            json!({"allowUnauthenticated": true}),
            FingerprintChange::None,
        ),
        (
            json!({"rateLimitPerSecond": 3, "rateLimitBurst": 5}),
            FingerprintChange::None,
        ),
        (json!({"streamIdleTimeoutMs": 7}), FingerprintChange::None),
        (json!({"port": 9001}), FingerprintChange::Runtime),
        (json!({"host": "127.0.0.2"}), FingerprintChange::Runtime),
        (json!({"timeoutMs": 5000}), FingerprintChange::Runtime),
        (json!({"ingressCapacity": 8}), FingerprintChange::Runtime),
        (json!({"maxMessageBytes": 1024}), FingerprintChange::Runtime),
        (json!({"maxConnections": 7}), FingerprintChange::Runtime),
        (
            json!({"headerReadTimeoutMs": 7}),
            FingerprintChange::Runtime,
        ),
        (
            json!({"maxConcurrentStreams": 7}),
            FingerprintChange::Runtime,
        ),
        (json!({"stream": "other"}), FingerprintChange::None),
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
    let with_token = |token: &str| with(base(9000), json!({"authToken": token}));
    let one = declared(with_token(TOKEN), &[], &[]).unwrap().fingerprints;
    let other = declared(with_token("another-token-of-16-or-more"), &[], &[])
        .unwrap()
        .fingerprints;
    let placeholder = declared(
        with_token("${secret:grpc-source-token}"),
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
        (json!({"host": "localhost"}), "host"),
        (json!({"maxConcurrentStreams": 0}), "maxConcurrentStreams"),
        (json!({"streamIdleTimeoutMs": 0}), "streamIdleTimeoutMs"),
        (json!({"ingressCapacity": 0}), "ingressCapacity"),
        (json!({"authToken": "short"}), "authToken"),
    ] {
        let configuration = with(base(9000), configuration);
        let refusal = declared(configuration.clone(), &[], &[]).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}
