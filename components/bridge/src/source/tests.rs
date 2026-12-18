// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kind's lists, each instance's claims, the fingerprints of the
//! configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentId, ConfigurationRefusal, FingerprintChange, IdentityGrade,
    InstanceClaims, InstanceDeclaration, PortId, Site,
};
use drasi_plugin_sdk::wire::DeclareResponse;
use serde_json::{json, Value};

const ID: &str = "4ea31e22-2f20-57c8-8999-97cd2abc9ed0";

/// A receiver of the instance the SDK's kits construct components in.
fn configuration() -> Value {
    json!({
        "linkId": "link",
        "senderInstance": "left",
        "receiverInstance": drasi_plugin_sdk::testing::host::INSTANCE,
        "senderEndpoint": "f8c0597d-9354-50fc-a539-cb3112cc80ba",
        "receiverEndpoint": ID,
        "stream": "receiver/in",
        "peerStream": "sender/out",
        "delivery": "events",
        "namespace": {"version": 1, "sourcePrefixes": ["sender"]},
        "transport": {"kind": "unix", "dataPath": "bridge/data.sock", "controlPath": "bridge/control.sock"}
    })
}

fn with(extra: Value) -> Value {
    let mut value = configuration();
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}

/// Declares `configuration` as a host does, with each slot of `bound`
/// bound to resources that provide `persistence` or not.
fn declared(
    configuration: Value,
    bound: &[(&str, bool)],
) -> Result<InstanceDeclaration, ConfigurationRefusal> {
    let metadata = BridgeSourceFactory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: CreateRequest {
            id: id.clone(),
            implementation: metadata.implementation.clone(),
            configuration_version: metadata.configuration_version,
            configuration,
            scope: None,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        },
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
        unresolved: Vec::new(),
    };
    match drasi_plugin_sdk::checked_declaration(&BridgeSourceFactory, &metadata, &request)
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
fn the_published_lists_are_valid() {
    let metadata = BridgeSourceFactory.metadata();
    metadata
        .kind_capabilities
        .validate(&metadata.kind_sites())
        .unwrap();
}

/// A volatile link (no admission) publishes under a new volatile identity
/// and serves its subscribers' starting state; a durable link (admission)
/// publishes under its journal's durable identity with replay, requires
/// `persistence` of that journal and serves no starting state. Together
/// they make every claim of the kind's lists.
#[test]
fn claims_follow_the_profile_and_reach_the_lists() {
    let volatile = InstanceClaims::new()
        .providing(out(Capability::OutputIdentity(IdentityGrade::Volatile)))
        .providing(out(Capability::StartingState));
    let durable = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(out(Capability::OutputIdentity(IdentityGrade::Durable)))
        .providing(out(Capability::Replay))
        .requiring(Claim::slot(Capability::Persistence, "admission"));
    let mut all = Vec::new();
    for (bound, expected) in [
        (&[][..], &volatile),
        (&[("admission", false)][..], &durable),
        (&[("admission", true)][..], &durable),
    ] {
        let claims = declared(configuration(), bound)
            .unwrap()
            .claims()
            .with_laws();
        assert_eq!(claims, expected.with_laws(), "{bound:?}");
        all.push(claims);
    }
    let lists = BridgeSourceFactory.metadata().kind_capabilities.with_laws();
    for claim in lists.provides.iter().chain(&lists.may_provide) {
        let claim = match claim.site {
            Site::AnyOutput => out(claim.capability),
            _ => claim.clone(),
        };
        assert!(
            all.iter().any(|claims| claims.provides.contains(&claim)),
            "no instance provides {claim}"
        );
    }
    for claim in lists.requires.iter().chain(&lists.may_require) {
        assert!(
            all.iter().any(|claims| claims.requires.contains(claim)),
            "no instance requires {claim}"
        );
    }
}

/// What the link carries is `state`; how it reaches its peer is `runtime`;
/// derived settings never enter a fingerprint (the kit's change matrix: the
/// source needs its graph scope to be constructed, so the kit's other
/// scenarios run in this crate's `bridge` integration tests).
#[test]
fn fingerprints_follow_the_change_class_of_each_field() -> anyhow::Result<()> {
    let cases: Vec<_> = [
        (json!({}), Some(FingerprintChange::None)),
        (json!({"stream": "receiver/other"}), Some(FingerprintChange::None)),
        // Derived from the instance the source runs in: another is refused.
        (json!({"receiverInstance": "elsewhere"}), None),
        (
            json!({"transport": {"kind": "unix", "dataPath": "other/data.sock", "controlPath": "other/control.sock"}}),
            Some(FingerprintChange::Runtime),
        ),
        (
            json!({"limits": {"timeoutMs": 1000}}),
            Some(FingerprintChange::Runtime),
        ),
        (json!({"linkId": "other"}), Some(FingerprintChange::State)),
        (
            json!({"senderInstance": "other"}),
            Some(FingerprintChange::State),
        ),
        (
            json!({"peerStream": "sender/other"}),
            Some(FingerprintChange::State),
        ),
        (
            json!({"delivery": "completeTransactions"}),
            Some(FingerprintChange::State),
        ),
        (
            json!({"namespace": {"version": 1, "sourcePrefixes": ["other"]}}),
            Some(FingerprintChange::State),
        ),
        (json!({"unknown": true}), None),
    ]
    .into_iter()
    .map(|(to, expected)| (with(to), expected))
    .collect();
    drasi_plugin_sdk::testing::SourceConformance::new(&BridgeSourceFactory, ID)?
        .change_matrix(&configuration(), &cases)
}

/// Each refusal of a link names the setting it refuses.
#[test]
fn refusals_name_their_setting() {
    for (configuration, field) in [
        (
            with(json!({"namespace": {"version": 1, "sourcePrefixes": []}})),
            "namespace.sourcePrefixes",
        ),
        (
            with(json!({"namespace": {"version": 2, "sourcePrefixes": ["sender"]}})),
            "namespace",
        ),
        (with(json!({"linkId": ""})), "linkId"),
        (with(json!({"senderInstance": "a\u{0}b"})), "senderInstance"),
        (
            with(
                json!({"transport": {"kind": "unix", "dataPath": "same.sock", "controlPath": "same.sock"}}),
            ),
            "transport",
        ),
        (with(json!({"limits": {"maxOperations": 0}})), "limits"),
        (
            with(
                json!({"tls": {"kind": "bridgeTls", "version": 1, "role": "server",
                "trustRoots": ["roots.der"], "certificateChain": ["chain.der"],
                "privateKey": "key.der", "peerCertificateSha256": "a".repeat(64)}}),
            ),
            "tls",
        ),
        (
            with(json!({"mappingDirectory": "mappings"})),
            "mappingDirectory",
        ),
    ] {
        let refusal = declared(configuration.clone(), &[]).expect_err("refused");
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}

/// Persistence has one grade, so a link has no `failureScope`.
#[test]
fn failure_scope_is_an_unknown_setting() {
    let refusal = declared(with(json!({"failureScope": "processRestart"})), &[])
        .expect_err("failureScope is refused");
    assert!(
        refusal.to_string().contains("unknown field `failureScope`"),
        "{refusal}"
    );
}
