// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
/// Database-free checks of the actual library: the reaction is an external
/// subscriber that exports activation credentials, refuses unbound empty
/// literals and constructs without I/O. Identity bindings are not yet offered
/// to external subscribers by the Host (`"identity"` requires a non-subscriber
/// factory), so provider credentials and Entra ID tokens cannot reach this
/// reaction until the Host supports them; this test records that refusal.
async fn public_binding(dynamic: bool) -> Result<()> {
    let plugin = plugins(dynamic)?;
    let factory = &plugin[2].factories()[0];
    let reaction_id = ComponentId::try_new("00000000-0000-0000-0000-000000000121")?;
    let output_id = ComponentId::try_new("00000000-0000-0000-0000-000000000081")?;
    ensure!(
        factory.supports_activation_credentials(),
        "actual MSSQL reaction did not export activation credentials"
    );
    ensure!(
        factory.delivery_reaction_mode() == Some(drasi_plugin_sdk::DeliveryReactionMode::External),
        "actual MSSQL reaction is not an external subscriber"
    );
    let config = json!({
        "host":"credential-only.invalid","port":1437,"database":"d","user":"","password":"",
        "outputs":{"q":{"component":output_id,"port":"out"}},"commandTimeoutMs":100,
        "defaultTemplate":{"added":{"template":"EXEC dbo.p {{param after.id}}"}},
    });
    ensure!(
        crate::create_reaction(factory, reaction_id.clone(), config.clone())
            .await
            .is_err(),
        "unbound empty credentials were accepted"
    );
    let mut literal = config.clone();
    literal["user"] = json!("u");
    literal["password"] = json!("p");
    let (reaction, _state) =
        crate::create_reaction(factory, reaction_id.clone(), literal.clone()).await?;
    ensure!(
        reaction.configuration()?["host"] == "credential-only.invalid",
        "configuration did not round-trip"
    );
    drop(reaction);
    let calls = drasi_identity_provider_test_fixture::drasi_test_identity_get_credentials_calls();
    ensure!(
        crate::reaction_inputs::create_with_identity(
            factory,
            reaction_id,
            config,
            crate::reaction_inputs::test_identity(json!({"credentials": "token"})).await?,
        )
        .is_err(),
        "the Host now binds identities to external subscribers: replace this check with \
         provider-credential and token activation tests"
    );
    assert_eq!(
        drasi_identity_provider_test_fixture::drasi_test_identity_get_credentials_calls(),
        calls
    );
    Ok(())
}
#[tokio::test]
async fn static_activation_binding_and_host_rejection_without_database() -> Result<()> {
    public_binding(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dynamic_activation_binding_and_host_rejection_without_database() -> Result<()> {
    public_binding(true).await
}

/// Live provider refresh is blocked: the Host does not bind identities to
/// external subscribers yet. When it does, restore the real-server refresh
/// scenario here: provider SQL credentials overriding deliberately wrong
/// literals on each start, and (on Azure SQL) a `Token` credential used as a
/// Microsoft Entra ID access token.
pub(super) async fn actual_override_and_refresh(dynamic: bool) -> Result<()> {
    public_binding(dynamic).await
}
