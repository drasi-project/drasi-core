// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use drasi_plugin_sdk::contracts::{Capability, Claim, FingerprintChange, IdentityGrade};
use drasi_plugin_sdk::testing::{KindDeclarations, OptionalService, SourceConformance, TestHost};
use serde_json::json;

fn configuration() -> serde_json::Value {
    json!({"stream":"objects/out","resources":[{"apiVersion":"v1","kind":"Pod"}]})
}

#[test]
fn declarations_are_volatile_and_selection_and_connection_are_checked() -> anyhow::Result<()> {
    plugin()?;
    let factory = KubernetesSourceFactory::default();
    let kinds = KindDeclarations::new(&factory);
    let declared = kinds.declare(configuration(), &[]);
    assert_eq!(
        declared.provides,
        vec![
            Claim::output(
                Capability::OutputIdentity(IdentityGrade::Volatile),
                drasi_plugin_sdk::contracts::PortId::output(),
            ),
            Claim::output(
                Capability::StartingState,
                drasi_plugin_sdk::contracts::PortId::output()
            )
        ]
    );
    assert!(declared.requires.is_empty());
    assert!(!factory.metadata().capabilities.erases_owned_state);
    let mut invalid = configuration();
    invalid["allNamespaces"] = json!(true);
    invalid["namespaces"] = json!(["apps"]);
    assert_eq!(
        kinds.refusal(invalid, &[]).field.as_deref(),
        Some("namespaces")
    );
    assert_eq!(
        kinds
            .refusal(configuration(), &[("identity", false)])
            .field
            .as_deref(),
        Some("connection.server")
    );
    let mut identity = configuration();
    identity["connection"] = json!({"server":"https://cluster.example:6443"});
    let declared = kinds.declare(identity.clone(), &[("identity", false)]);
    assert!(declared
        .requires
        .contains(&Claim::component(Capability::Identity)));
    let suite = SourceConformance::new(&factory, "8a1d2b0e-5c3f-4f7a-9d2e-1b6c0a9e4f21")?
        .with_host(TestHost::default().without(OptionalService::ActivationCredentials));
    suite.configuration_round_trip(&[configuration(), identity])?;
    Ok(())
}

#[test]
fn change_marks_and_secret_exclusion_are_published() -> anyhow::Result<()> {
    let factory = KubernetesSourceFactory::default();
    let suite = SourceConformance::new(&factory, "8a1d2b0e-5c3f-4f7a-9d2e-1b6c0a9e4f21")?
        .with_host(TestHost::default().without(OptionalService::ActivationCredentials));
    let cases: Vec<_> = [
        ("stream", json!("different/out"), FingerprintChange::None),
        (
            "resources",
            json!([{"apiVersion":"v1","kind":"Node"}]),
            FingerprintChange::State,
        ),
        ("namespaces", json!(["apps"]), FingerprintChange::State),
        ("allNamespaces", json!(true), FingerprintChange::State),
        (
            "includeOwnerRelations",
            json!(true),
            FingerprintChange::State,
        ),
        ("excludeAnnotations", json!([]), FingerprintChange::State),
        ("labelSelector", json!("app=web"), FingerprintChange::State),
        (
            "fieldSelector",
            json!("metadata.name=web"),
            FingerprintChange::State,
        ),
        ("reconnectBudgetMs", json!(0), FingerprintChange::Runtime),
    ]
    .into_iter()
    .map(|(key, value, change)| {
        let mut proposed = configuration();
        proposed[key] = value;
        (proposed, Some(change))
    })
    .collect();
    suite.change_matrix(&configuration(), &cases)?;
    let kinds = KindDeclarations::new(&factory);
    let mut secret = configuration();
    secret["connection"] = json!({"mode":"kubeconfig","kubeconfigContent":"secret-placeholder"});
    let first = kinds.fingerprints(secret.clone(), &[], &["/connection/kubeconfigContent"]);
    secret["connection"]["kubeconfigContent"] = json!("another-placeholder");
    let second = kinds.fingerprints(secret, &[], &["/connection/kubeconfigContent"]);
    assert_eq!(second.change_from(&first), FingerprintChange::None);
    Ok(())
}

#[cfg(feature = "dynamic-plugin")]
#[test]
fn exported_metadata_decodes() -> anyhow::Result<()> {
    drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
    Ok(())
}
