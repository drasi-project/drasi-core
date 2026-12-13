// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kinds' lists, each instance's claims and relations, the fingerprints
//! of the configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ConfigurationRefusal, InstanceClaims, InstanceDeclaration, PortId, Site,
};
use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};

fn with(extra: Value) -> Value {
    let mut value = json!({"stream": "sqlite/out", "path": "app.db", "tables": ["items"]});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}

/// Declares `configuration` as a host does, with persistent progress bound
/// where the kind has the slot, and the values at `unresolved` given as
/// secret placeholders.
fn declared(
    mode: Mode,
    configuration: Value,
    unresolved: &[&str],
) -> Result<InstanceDeclaration, ConfigurationRefusal> {
    let factory = factory(mode);
    let metadata = factory.metadata();
    let id = ComponentId::try_new(SOURCE_ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(&*factory, &id, configuration),
        descriptor: metadata.descriptor(id).unwrap(),
        bound: mode
            .journal()
            .then(|| {
                (
                    "source_progress".to_owned(),
                    vec![Claim::component(Capability::Persistence)],
                )
            })
            .into_iter()
            .collect(),
        unresolved: unresolved.iter().map(|place| (*place).to_owned()).collect(),
    };
    match drasi_plugin_sdk::checked_declaration(&*factory, &metadata, &request)
        .expect("the declaration is within the kind's lists")
    {
        DeclareResponse::Declared(declaration) => Ok(declaration),
        DeclareResponse::Refused(refusal) => Err(refusal),
    }
}

/// The volatile kinds keep no progress and claim nothing. The journal kind
/// resumes from its subscribers' committed progress, so it provides
/// `persistence` and a restartable output and requires persistent progress,
/// and its journal is bound to its ID, so it requires stable component IDs;
/// it re-reads its journal, and coordinated it requires its paired provider
/// and starts after its subscribers. Each kind's lists are exactly its claims.
#[test]
fn claims_and_relations_follow_the_kind_and_reach_the_lists() {
    let journal = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(Claim::output(
            Capability::RestartableOutput,
            PortId::output(),
        ))
        .requiring(Claim::slot(Capability::Persistence, "source_progress"))
        .requiring(Claim::component(Capability::StableComponentIds));
    for (mode, extra, starts_after_subscribers) in [
        (Mode::Changes, json!({}), false),
        (Mode::Transactions, json!({}), false),
        (Mode::Replay, json!({}), false),
        (Mode::Replay, json!({"coordinatedSnapshot": true}), true),
    ] {
        let metadata = factory(mode).metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .unwrap();
        let declaration = declared(mode, with(extra.clone()), &[]).unwrap();
        let claims = declaration.claims().with_laws();
        let expected = if mode.journal() {
            journal.clone()
        } else {
            InstanceClaims::new()
        };
        assert_eq!(claims, expected.with_laws(), "{mode:?} {extra}");
        let lists = metadata.kind_capabilities.with_laws();
        assert!(lists.may_provide.is_empty() && lists.may_require.is_empty());
        for claim in &lists.provides {
            let claim = match claim.site {
                Site::AnyOutput => Claim::output(claim.capability, PortId::output()),
                _ => claim.clone(),
            };
            assert!(claims.provides.contains(&claim), "{mode:?}: {claim}");
        }
        assert_eq!(claims.requires, lists.requires, "{mode:?}");
        let relations = &declaration.relations;
        assert_eq!(
            relations.starts_after_subscribers, starts_after_subscribers,
            "{mode:?}"
        );
        assert_eq!(relations.rereads, mode.journal(), "{mode:?}");
        assert_eq!(
            relations.coordination.as_ref().map(|offer| offer.required),
            starts_after_subscribers.then_some(true),
            "{mode:?}"
        );
        assert!(relations.element_identity.is_some(), "{mode:?}");
    }
}

/// A secret's value, written or as a placeholder, never enters a
/// fingerprint; equal configurations have equal fingerprints.
#[test]
fn secrets_never_change_a_fingerprint() {
    for mode in [Mode::Changes, Mode::Replay] {
        let fingerprints = |token: &str, unresolved: &[&str]| {
            declared(mode, with(json!({"authToken": token})), unresolved)
                .unwrap()
                .fingerprints
        };
        let one = fingerprints("0123456789abcdef", &[]);
        assert_eq!(one, fingerprints("0123456789abcdef", &[]), "{mode:?}");
        assert_eq!(one, fingerprints("fedcba9876543210", &[]), "{mode:?}");
        assert_eq!(
            one,
            fingerprints("${secret:sqlite-rest-token}", &["/authToken"]),
            "{mode:?}"
        );
    }
}

/// The factories' own rules refuse at the setting they are about.
#[test]
fn refusals_name_their_setting() {
    for (mode, configuration, field) in [
        (Mode::Replay, with(json!({"walMode": true})), "walMode"),
        (
            Mode::Changes,
            with(json!({"restHost": "0.0.0.0"})),
            "restHost",
        ),
        (Mode::Changes, with(json!({"sqlApi": true})), "sqlApi"),
        (Mode::Changes, with(json!({"pageSize": 20_000})), "pageSize"),
        (
            Mode::Changes,
            json!({"stream": "sqlite/out", "tables": ["items"]}),
            "initSql",
        ),
    ] {
        let refusal = declared(mode, configuration.clone(), &[]).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}
