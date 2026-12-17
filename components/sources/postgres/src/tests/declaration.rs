// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kinds' lists, each instance's claims and relations, the fingerprints
//! of the configuration and the refusals, through the checks a host makes.

use super::super::*;
use drasi_plugin_sdk::contracts::{
    ComponentId, ConfigurationRefusal, InstanceClaims, PortId, Site,
};
use drasi_plugin_sdk::wire::DeclareResponse;
use serde_json::{json, Value};

const ID: &str = "0f0b2d4c-6a8e-4b1c-9d3f-5e7a9c1b3d5f";

fn factory(mode: Mode) -> &'static dyn Factory {
    match mode {
        Mode::Transactions => &PostgresTransactionsFactory,
        Mode::Changes => &PostgresChangesFactory,
    }
}

fn base() -> Value {
    json!({"stream": "changes", "database": "app", "user": "drasi", "publication": "pub"})
}

fn with(extra: Value) -> Value {
    let mut value = base();
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}

/// Declares `configuration` as a host does, with the progress slot bound
/// to resources that provide `persistence` (`Some(true)`) or not, and the
/// values at `unresolved` given as secret placeholders.
fn declared(
    mode: Mode,
    configuration: Value,
    progress: Option<bool>,
    unresolved: &[&str],
) -> std::result::Result<InstanceDeclaration, ConfigurationRefusal> {
    let factory = factory(mode);
    let metadata = factory.metadata();
    let id = ComponentId::try_new(ID).unwrap();
    let request = DeclareRequest {
        request: drasi_plugin_sdk::testing::create_request(factory, &id, configuration),
        descriptor: metadata.descriptor(id).unwrap(),
        bound: progress
            .map(|persistent| {
                let claims = if persistent {
                    vec![Claim::component(Capability::Persistence)]
                } else {
                    Vec::new()
                };
                (PROGRESS_DEPENDENCY.to_owned(), claims)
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

fn restartable() -> InstanceClaims {
    InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .providing(Claim::output(
            Capability::RestartableOutput,
            PortId::output(),
        ))
        .requiring(Claim::slot(Capability::Persistence, PROGRESS_DEPENDENCY))
}

fn managed(claims: InstanceClaims) -> InstanceClaims {
    claims.requiring(Claim::component(Capability::StableComponentIds))
}

/// The claims of each configuration that changes them, and its relations:
/// a recoverable source (every whole-commit source; a `persistent` or
/// coordinated row source) provides `persistence` and a restartable output
/// and requires persistent progress; a managed slot requires stable IDs.
/// Together the variants make every claim of each kind's lists.
#[test]
fn claims_and_relations_follow_the_configuration() {
    let external = json!({"slotOwnership": "external", "slotName": "ops"});
    let coordinated = json!({"coordinatedSnapshot": true, "persistent": true});
    for (mode, configuration, progress, claims, starts_after_subscribers, required) in [
        (
            Mode::Transactions,
            json!({}),
            Some(true),
            managed(restartable()),
            false,
            false,
        ),
        (
            Mode::Transactions,
            external.clone(),
            Some(true),
            restartable(),
            false,
            false,
        ),
        (
            Mode::Transactions,
            json!({"coordinatedSnapshot": true}),
            Some(true),
            managed(restartable()),
            true,
            true,
        ),
        (
            Mode::Changes,
            json!({}),
            Some(true),
            managed(InstanceClaims::new()),
            false,
            false,
        ),
        (
            Mode::Changes,
            json!({}),
            Some(false),
            managed(InstanceClaims::new()),
            true,
            false,
        ),
        (
            Mode::Changes,
            json!({}),
            None,
            managed(InstanceClaims::new()),
            true,
            false,
        ),
        (
            Mode::Changes,
            external.clone(),
            Some(true),
            InstanceClaims::new(),
            false,
            false,
        ),
        (
            Mode::Changes,
            json!({"persistent": true}),
            Some(true),
            managed(restartable()),
            false,
            false,
        ),
        (
            Mode::Changes,
            coordinated.clone(),
            Some(true),
            managed(restartable()),
            true,
            true,
        ),
    ] {
        let declaration = declared(mode, with(configuration.clone()), progress, &[]).unwrap();
        let case = format!("{mode:?} {configuration} {progress:?}");
        assert_eq!(
            declaration.claims().with_laws(),
            claims.with_laws(),
            "{case}"
        );
        assert_eq!(
            declaration.relations.starts_after_subscribers, starts_after_subscribers,
            "{case}"
        );
        let offer = declaration.relations.coordination.expect("an offer");
        assert_eq!(offer.required, required, "{case}");
        assert!(offer.catch_up, "{case}");
        assert_eq!(offer.protocol, bootstrap::protocol(mode), "{case}");
    }
    for mode in [Mode::Transactions, Mode::Changes] {
        let metadata = factory(mode).metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .unwrap();
        let all: Vec<InstanceClaims> = [
            with(json!({})),
            with(external.clone()),
            with(coordinated.clone()),
        ]
        .into_iter()
        .filter_map(|configuration| declared(mode, configuration, Some(true), &[]).ok())
        .map(|declaration| declaration.claims().with_laws())
        .collect();
        let lists = metadata.kind_capabilities.with_laws();
        for claim in lists.provides.iter().chain(&lists.may_provide) {
            let claim = match claim.site {
                Site::AnyOutput => Claim::output(claim.capability, PortId::output()),
                _ => claim.clone(),
            };
            assert!(
                all.iter().any(|claims| claims.provides.contains(&claim)),
                "{mode:?}: no instance provides {claim}"
            );
        }
        for claim in lists.requires.iter().chain(&lists.may_require) {
            assert!(
                all.iter().any(|claims| claims.requires.contains(claim)),
                "{mode:?}: no instance requires {claim}"
            );
        }
    }
}

/// A secret's value, written or as a placeholder, never enters a
/// fingerprint; equal configurations have equal fingerprints.
#[test]
fn secrets_never_change_a_fingerprint() {
    for mode in [Mode::Transactions, Mode::Changes] {
        let fingerprints = |password: &str, unresolved: &[&str]| {
            declared(
                mode,
                with(json!({"password": password})),
                Some(true),
                unresolved,
            )
            .unwrap()
            .fingerprints
        };
        let one = fingerprints("first", &[]);
        assert_eq!(one, fingerprints("first", &[]));
        assert_eq!(one, fingerprints("second", &[]));
        assert_eq!(one, fingerprints("${secret:pg-password}", &["/password"]));
        assert_ne!(
            one,
            declared(mode, base(), Some(true), &[])
                .unwrap()
                .fingerprints,
            "adding a password is a runtime change"
        );
    }
}

/// The factory's own rules refuse at the setting they are about.
#[test]
fn refusals_name_their_setting() {
    for (mode, configuration, field) in [
        (
            Mode::Transactions,
            json!({"persistent": true}),
            "persistent",
        ),
        (
            Mode::Transactions,
            json!({"coordinatedSnapshot": true, "slotOwnership": "external", "slotName": "ops"}),
            "slotOwnership",
        ),
        (
            Mode::Transactions,
            json!({"coordinatedSnapshot": true, "startLsn": "0/16B3748"}),
            "startLsn",
        ),
        (
            Mode::Changes,
            json!({"coordinatedSnapshot": true}),
            "persistent",
        ),
    ] {
        let refusal = declared(mode, with(configuration.clone()), Some(true), &[]).unwrap_err();
        assert_eq!(
            refusal.field.as_deref(),
            Some(field),
            "{configuration}: {refusal}"
        );
    }
}

/// The kit's change matrix, through `declare` as the Host plans a change.
#[test]
fn conformance_change_matrix() -> Result<()> {
    use drasi_plugin_sdk::contracts::FingerprintChange::{None as Unchanged, Runtime, State};
    for mode in [Mode::Transactions, Mode::Changes] {
        let password = |extra: Value| {
            let mut value = with(json!({"password": "p"}));
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            value
        };
        drasi_plugin_sdk::testing::SourceConformance::new(factory(mode), ID)?.change_matrix(
            &password(json!({})),
            &[
                // A secret's value enters no fingerprint.
                (password(json!({"password": "rotated"})), Some(Unchanged)),
                (
                    password(json!({"reconnectBudgetMs": 1000})),
                    Some(Unchanged),
                ),
                (password(json!({"host": "db2"})), Some(Runtime)),
                (
                    password(json!({"stoppedHistoryLimitBytes": 1024})),
                    Some(Runtime),
                ),
                (password(json!({"database": "other"})), Some(State)),
                (password(json!({"publication": "other"})), Some(State)),
                (password(json!({"unknown": true})), None),
            ],
        )?;
    }
    Ok(())
}

/// The kit's scenarios that need no server, with the Host services each
/// factory declares bound: construction and the configuration round trip,
/// and each paired kind's declaration and coordinator rules. The others run
/// in the container suite (`tests/conformance.rs`).
#[tokio::test]
async fn conformance_without_a_server() -> Result<()> {
    use drasi_plugin_sdk::testing::{PairedBootstrapConformance, SourceConformance};
    use drasi_postgres_common::capture::coordination;
    for (mode, paired, protocol, coordinated) in [
        (
            Mode::Transactions,
            "drasi.bootstrap-provider/postgres-coordinated",
            coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS,
            json!({"coordinatedSnapshot": true}),
        ),
        (
            Mode::Changes,
            "drasi.bootstrap-provider/postgres-coordinated-changes",
            coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES,
            json!({"coordinatedSnapshot": true, "persistent": true}),
        ),
    ] {
        // Without a password the host supplies activation credentials.
        SourceConformance::new(factory(mode), ID)?.configuration_round_trip(&[
            with(json!({})),
            with(json!({"password": "p"})),
            with(coordinated.clone()),
        ])?;
        let paired =
            drasi_plugin_sdk::PairedBootstrapFactory::new(paired, coordination::protocol(protocol));
        let pairing = PairedBootstrapConformance::new(&paired, factory(mode), ID)?;
        pairing.declaration(&with(coordinated.clone())).await?;
        pairing.coordinator_rules(&with(coordinated)).await?;
    }
    Ok(())
}

/// An update applied to a stopped source keeps naming its managed slots
/// after the instance it runs in.
#[tokio::test]
async fn a_stopped_source_applies_a_restart_change() -> Result<()> {
    use drasi_plugin_sdk::lifecycle::UpdateBoundary;
    use drasi_plugin_sdk::testing::{contexts, host, TestSourceProgress};
    use drasi_plugin_sdk::{wire::ApplyUpdateRequest, Component, ControlSender, ServiceBindings};
    let id = ComponentId::try_new(ID)?;
    for mode in [Mode::Transactions, Mode::Changes] {
        let factory = factory(mode);
        let request = |configuration: Value| {
            let mut request =
                drasi_plugin_sdk::testing::create_request(factory, &id, configuration);
            request.scope = Some(host::scope());
            request
        };
        let current = with(json!({"password": "p"}));
        let proposed = with(json!({"password": "p", "ioTimeoutMs": 6000}));
        let progress = drasi_plugin_sdk::testing::host_source_progress(
            TestSourceProgress::port_view(host::GRAPH, &id).view(),
        )?;
        let Component::Source(mut source) = factory
            .create(
                &request(current.clone()),
                ControlSender::default(),
                ServiceBindings::none().with_source_progress(progress),
            )?
            .component
        else {
            anyhow::bail!("a source");
        };
        let update = drasi_plugin_sdk::wire::UpdateRequest {
            current: request(current),
            proposed: request(proposed.clone()),
        };
        let management = source.management().context("management")?;
        let assessment = management.assess(&update)?;
        let apply = ApplyUpdateRequest {
            operation_id: "update".into(),
            request: update,
            plan: assessment.plan().context("a supported update")?,
            live_facts: assessment.live_facts().map(str::to_owned),
        };
        management
            .apply(&contexts::apply(UpdateBoundary::Stop), &apply)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        assert_eq!(source.configuration()?["ioTimeoutMs"], 6000, "{mode:?}");
    }
    Ok(())
}
