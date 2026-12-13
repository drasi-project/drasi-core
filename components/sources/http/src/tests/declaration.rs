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
    let metadata = HttpSourceFactory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(&HttpSourceFactory, &id, configuration),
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
    match drasi_plugin_sdk::checked_declaration(&HttpSourceFactory, &metadata, &request)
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
    let metadata = HttpSourceFactory.metadata();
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
        for configuration in [base(9000), webhook_config(9000, Value::Null)] {
            let claims = declared(configuration, bound, &[]).unwrap().claims();
            assert_eq!(claims.with_laws(), expected.with_laws(), "{bound:?}");
        }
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
    let hooks = webhook_config(9000, Value::Null);
    let mut route = hooks.clone();
    route["webhooks"]["routes"][0]["path"] = json!("/other");
    let mut behavior = hooks.clone();
    behavior["webhooks"]["errorBehavior"] = json!("reject");
    let mut cors = hooks.clone();
    cors["webhooks"]["cors"] = json!({"allowOrigins": ["https://app.example"]});
    for (from, to, expected) in [
        (&current, current.clone(), FingerprintChange::None),
        (
            &current,
            with(current.clone(), json!({"authToken": TOKEN})),
            FingerprintChange::None,
        ),
        (
            &current,
            with(current.clone(), json!({"allowUnauthenticated": true})),
            FingerprintChange::None,
        ),
        (
            &current,
            with(
                current.clone(),
                json!({"rateLimitPerSecond": 3, "rateLimitBurst": 5}),
            ),
            FingerprintChange::None,
        ),
        (
            &current,
            with(current.clone(), json!({"maxBatchSize": 7})),
            FingerprintChange::None,
        ),
        (&hooks, route, FingerprintChange::None),
        (&hooks, behavior, FingerprintChange::None),
        (
            &current,
            with(current.clone(), json!({"port": 9001})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"host": "127.0.0.2"})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"timeoutMs": 5000})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"ingressCapacity": 8})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"maxMessageBytes": 1024})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"maxConnections": 7})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"headerReadTimeoutMs": 7})),
            FingerprintChange::Runtime,
        ),
        (
            &current,
            with(current.clone(), json!({"adaptive": {}})),
            FingerprintChange::Runtime,
        ),
        (&current, hooks.clone(), FingerprintChange::Runtime),
        (&hooks, cors, FingerprintChange::Runtime),
        (
            &current,
            with(current.clone(), json!({"stream": "other"})),
            FingerprintChange::None,
        ),
    ] {
        assert_eq!(
            fingerprints(to.clone()).change_from(&fingerprints(from.clone())),
            expected,
            "{from} -> {to}"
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
        with_token("${secret:http-source-token}"),
        &[],
        &["/authToken"],
    )
    .unwrap()
    .fingerprints;
    assert_eq!(one, other);
    assert_eq!(one, placeholder);
    let route = |token: &str| webhook_config(9000, json!({"bearer": {"token": token}}));
    assert_eq!(
        declared(route("first"), &[], &[]).unwrap().fingerprints,
        declared(route("second"), &[], &[]).unwrap().fingerprints
    );
}

/// The factory's own rules refuse at the setting they are about.
#[test]
fn refusals_name_their_setting() {
    let unauthenticated_route = with(
        webhook_config(9000, Value::Null),
        json!({"host": "0.0.0.0", "authToken": TOKEN}),
    );
    for (configuration, bound, field) in [
        (
            with(base(9000), json!({"host": "0.0.0.0"})),
            &[][..],
            "host",
        ),
        (
            with(base(9000), json!({"host": "localhost"})),
            &[][..],
            "host",
        ),
        (
            with(base(9000), json!({"maxBatchSize": 0})),
            &[][..],
            "maxBatchSize",
        ),
        (
            with(base(9000), json!({"timeoutMs": 0})),
            &[][..],
            "timeoutMs",
        ),
        (
            unauthenticated_route.clone(),
            &[][..],
            "webhooks.routes[0].auth",
        ),
        // Durable admission also exposes the token-protected admission
        // routes, which then need the token.
        (
            with(
                webhook_config(9000, json!({"bearer": {"token": "t"}})),
                json!({"host": "0.0.0.0"}),
            ),
            &[("admission", true)][..],
            "host",
        ),
    ] {
        let refusal = declared(configuration.clone(), bound, &[]).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}
