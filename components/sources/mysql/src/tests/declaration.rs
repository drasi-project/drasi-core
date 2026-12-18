// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kinds' lists, each instance's claims and relations, the fingerprints
//! of the configuration and the refusals, through the checks a host makes.

use super::*;
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ConfigurationRefusal, InstanceClaims, InstanceDeclaration, PortId, Site,
};
use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};

const POSITION: &str =
    r#"{"startFrom": "position", "startBinlogFile": "binlog.000001", "startBinlogPosition": 4}"#;
const POSITIONAL: &str =
    r#"{"tables": ["items"], "tableKeys": [{"table": "items", "keyColumns": ["@0"]}]}"#;

fn factories() -> [(&'static dyn Factory, Mode); 4] {
    [
        (&MySqlChangesFactory, Mode::Changes),
        (
            &MySqlUntrackedTransactionsFactory,
            Mode::UntrackedTransactions,
        ),
        (&MySqlTransactionsFactory, Mode::Transactions),
        (&MySqlPositionalChangesFactory, Mode::PositionalChanges),
    ]
}

/// A valid configuration of `mode` with `extra`.
fn configuration(mode: Mode, extra: Value) -> Value {
    let mut value = unreachable(json!({}));
    let fixed: Value = match mode {
        Mode::Transactions => serde_json::from_str(POSITION).unwrap(),
        Mode::PositionalChanges => serde_json::from_str(POSITIONAL).unwrap(),
        Mode::Changes | Mode::UntrackedTransactions => json!({}),
    };
    for (key, field) in fixed
        .as_object()
        .into_iter()
        .chain(extra.as_object())
        .flatten()
    {
        value[key] = field.clone();
    }
    value
        .as_object_mut()
        .unwrap()
        .retain(|_, field| !field.is_null());
    value
}

/// Declares `configuration` as a host does, with persistent progress bound
/// where the kind has the slot, and the values at `unresolved` given as
/// secret placeholders.
fn declared(
    factory: &dyn Factory,
    configuration: Value,
    unresolved: &[&str],
) -> std::result::Result<InstanceDeclaration, ConfigurationRefusal> {
    let metadata = factory.metadata();
    let request = request(factory, configuration).unwrap();
    let progress = metadata.capabilities.services.source_progress;
    let request = DeclareRequest {
        descriptor: metadata.descriptor(request.id.clone()).unwrap(),
        request,
        bound: progress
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
    match drasi_plugin_sdk::checked_declaration(factory, &metadata, &request)
        .expect("the declaration is within the kind's lists")
    {
        DeclareResponse::Declared(declaration) => Ok(declaration),
        DeclareResponse::Refused(refusal) => Err(refusal),
    }
}

/// The untracked kinds start again where they are configured to in every
/// process and claim nothing; the whole-transaction kind resumes from its
/// subscribers' committed progress, so it provides `persistence` and a
/// restartable output and requires persistent progress. It requires its
/// paired provider and starts after its subscribers only with `startFrom:
/// snapshot`. Each kind's lists are exactly what its instances claim.
#[test]
fn claims_and_relations_follow_the_kind_and_reach_the_lists() {
    let restartable = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(Claim::output(
            Capability::RestartableOutput,
            PortId::output(),
        ))
        .requiring(Claim::slot(Capability::Persistence, "source_progress"));
    for (factory, mode) in factories() {
        let metadata = factory.metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .unwrap();
        let declaration = declared(factory, configuration(mode, json!({})), &[]).unwrap();
        let expected = if mode.tracked() {
            restartable.clone()
        } else {
            InstanceClaims::new()
        };
        let claims = declaration.claims().with_laws();
        assert_eq!(claims, expected.with_laws(), "{mode:?}");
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
        assert!(!declaration.relations.starts_after_subscribers, "{mode:?}");
        assert_eq!(
            declaration.relations.coordination.is_some(),
            mode.tracked(),
            "{mode:?}"
        );
    }
    let snapshot = declared(
        &MySqlTransactionsFactory,
        configuration(
            Mode::Transactions,
            json!({"startFrom": "snapshot", "startBinlogFile": null, "startBinlogPosition": null}),
        ),
        &[],
    )
    .unwrap();
    assert_eq!(snapshot.claims().with_laws(), restartable.with_laws());
    assert!(snapshot.relations.starts_after_subscribers);
    assert!(snapshot.relations.coordination.expect("an offer").required);
}

/// A secret's value, written or as a placeholder, never enters a
/// fingerprint; equal configurations have equal fingerprints.
#[test]
fn secrets_never_change_a_fingerprint() {
    for (factory, mode) in factories() {
        let fingerprints = |password: &str, unresolved: &[&str]| {
            declared(
                factory,
                configuration(mode, json!({"password": password})),
                unresolved,
            )
            .unwrap()
            .fingerprints
        };
        let one = fingerprints("first", &[]);
        assert_eq!(one, fingerprints("first", &[]), "{mode:?}");
        assert_eq!(one, fingerprints("second", &[]), "{mode:?}");
        assert_eq!(
            one,
            fingerprints("${secret:mysql-password}", &["/password"]),
            "{mode:?}"
        );
    }
}

/// The factories' own rules refuse at the setting they are about.
#[test]
fn refusals_name_their_setting() {
    for (factory, mode, extra, field) in [
        (
            &MySqlChangesFactory as &dyn Factory,
            Mode::Changes,
            json!({"startFrom": "snapshot"}),
            "startFrom",
        ),
        (
            &MySqlTransactionsFactory,
            Mode::Transactions,
            json!({"startFrom": "end", "startBinlogFile": null, "startBinlogPosition": null}),
            "startFrom",
        ),
        (
            &MySqlPositionalChangesFactory,
            Mode::PositionalChanges,
            json!({"tableKeys": []}),
            "tableKeys",
        ),
    ] {
        let refusal = declared(factory, configuration(mode, extra.clone()), &[]).unwrap_err();
        assert_eq!(refusal.field.as_deref(), Some(field), "{extra}: {refusal}");
        if mode == Mode::Changes {
            assert!(
                refusal
                    .to_string()
                    .contains("paired coordinated bootstrap provider"),
                "a snapshot start names what provides it: {refusal}"
            );
        }
    }
}

/// The kit's pure scenarios, with the Host services each factory declares
/// bound: the change class of representative fields and the configuration
/// round trip of every factory. The lifecycle scenarios need a server
/// (`tests/conformance.rs`).
#[test]
fn conformance() -> anyhow::Result<()> {
    use drasi_plugin_sdk::contracts::FingerprintChange::{None as Unchanged, Runtime, State};
    use drasi_plugin_sdk::testing::SourceConformance;
    let id = "8b637385-6167-54c4-9589-3dda2fcd1d21";
    for (factory, mode) in factories() {
        let suite = SourceConformance::new(factory, id)?;
        let base = configuration(mode, json!({}));
        suite.change_matrix(
            &base,
            &[
                // A secret's value enters no fingerprint.
                (
                    configuration(mode, json!({"password": "rotated"})),
                    Some(Unchanged),
                ),
                (
                    configuration(mode, json!({"reconnectBudgetMs": 10})),
                    Some(Unchanged),
                ),
                (
                    configuration(mode, json!({"host": "db.internal"})),
                    Some(Runtime),
                ),
                (
                    configuration(mode, json!({"database": "other"})),
                    Some(State),
                ),
                (configuration(mode, json!({"unknown": true})), None),
            ],
        )?;
        suite.configuration_round_trip(&[base])?;
    }
    Ok(())
}

/// The paired kit's scenarios that need no server: the coordinated kind's
/// declaration and its coordinator's rules. Its session and handover run in
/// the container suite.
#[tokio::test]
async fn paired_conformance_without_a_server() -> anyhow::Result<()> {
    use drasi_mysql_common::capture::coordination;
    let paired = drasi_plugin_sdk::PairedBootstrapFactory::new(
        "drasi.bootstrap-provider/mysql-coordinated",
        coordination::protocol(coordination::PROTOCOL_MYSQL_COORDINATED_TRANSACTIONS),
    );
    let pairing = drasi_plugin_sdk::testing::PairedBootstrapConformance::new(
        &paired,
        &MySqlTransactionsFactory,
        "8b637385-6167-54c4-9589-3dda2fcd1d21",
    )?;
    let coordinated = configuration(
        Mode::Transactions,
        json!({"startFrom": "snapshot", "startBinlogFile": null, "startBinlogPosition": null}),
    );
    pairing.declaration(&coordinated).await?;
    pairing.coordinator_rules(&coordinated).await
}
