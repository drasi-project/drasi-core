// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{MsSql, MsSqlStoredProcReaction, MsSqlStoredProcReactionFactory};
use drasi_mssql_common::storedproc::MAX_BOUND_PARAMETERS;
use drasi_plugin_sdk::contracts::{ComponentRole, PortDirection, ReactionCompletion};
use drasi_plugin_sdk::types::models::ElementValue;
use drasi_plugin_sdk::{
    __host::ExportedPlugin,
    lifecycle::{DisposeReason, FailureKind, StateIntent, StopMode},
    testing::{contexts, create_request},
    wire::Scope,
    Component, ControlSender, Credentials, DeliveryReactionMode, Factory, PluginComponent,
};
use drasi_storedproc_common::StoredProcBackend;

fn request(configuration: Value, bound: bool) -> drasi_plugin_sdk::wire::CreateRequest {
    let mut request = create_request(
        &MsSqlStoredProcReactionFactory,
        &ComponentId::try_new(REACTION_ID).expect("id"),
        configuration,
    );
    request.inputs = inputs();
    request.scope = Some(Scope {
        instance_id: "instance".into(),
        graph_id: GRAPH.into(),
        generation: 1,
    });
    request.activation_credentials_bound = bound;
    request
}

fn bound_reaction(configuration: Value) -> Result<MsSqlStoredProcReaction> {
    reaction_with(configuration, &inputs(), true)
}

#[test]
fn factory_is_an_external_delivery_reaction_with_management_and_erase() -> Result<()> {
    let plugin = crate::plugin()?;
    ExportedPlugin::new(plugin)?;
    #[cfg(feature = "dynamic-plugin")]
    drasi_plugin_sdk::testing::exported_metadata(crate::drasi_plugin_metadata)?;
    let factory = MsSqlStoredProcReactionFactory;
    let metadata = factory.metadata();
    assert_eq!(metadata.role, ComponentRole::Reaction);
    assert_eq!(metadata.completion, Some(ReactionCompletion::Handled));
    assert_eq!(
        factory.metadata().capabilities.services.delivery_reaction,
        Some(DeliveryReactionMode::External)
    );
    DeliveryReactionMode::External.validate_factory(&metadata)?;
    assert!(metadata.capabilities.binds_inputs);
    assert!(metadata.capabilities.management);
    assert!(metadata.capabilities.erases_owned_state);
    assert!(factory.activation_credentials().is_some());
    assert_eq!(
        metadata.ports,
        vec![drasi_storedproc_common::reaction::input_port()]
    );
    assert_eq!(metadata.ports[0].id().as_str(), "in");
    assert_eq!(metadata.ports[0].direction(), PortDirection::Input);
    assert_eq!(
        metadata.ports[0].schema(),
        GraphChangeCodec::schema().descriptor()
    );
    Ok(())
}

#[test]
fn creation_needs_a_graph_scope_and_does_no_io() -> Result<()> {
    let created = MsSqlStoredProcReactionFactory.create(
        &request(config(), false),
        ControlSender::default(),
        drasi_plugin_sdk::ServiceBindings::none(),
    )?;
    let Component::DeliveryReaction(subscriber) = created.component else {
        anyhow::bail!("the factory must create an external subscriber");
    };
    assert_eq!(
        subscriber.configuration()?["host"],
        "no-network-at-construction"
    );
    let mut unscoped = request(config(), false);
    unscoped.scope = None;
    assert!(MsSqlStoredProcReactionFactory
        .create(
            &unscoped,
            ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none()
        )
        .is_err());
    let context = MsSqlStoredProcReactionFactory
        .activation_credentials()
        .expect("credential endpoint")
        .activation_credential_context(&request(config(), true))?;
    assert_eq!(
        (context.hostname.as_str(), context.port),
        ("no-network-at-construction", 1433)
    );
    Ok(())
}

#[test]
fn empty_literals_require_an_identity_binding() -> Result<()> {
    let mut empty = config();
    empty["user"] = json!("");
    empty.as_object_mut().expect("object").remove("password");
    assert!(MsSqlStoredProcReactionFactory
        .create(
            &request(empty.clone(), false),
            ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none()
        )
        .is_err());
    MsSqlStoredProcReactionFactory.create(
        &request(empty, true),
        ControlSender::default(),
        drasi_plugin_sdk::ServiceBindings::none(),
    )?;
    Ok(())
}

#[test]
fn activation_credentials_select_sql_or_entra_id_authentication() -> Result<()> {
    let literal = reaction(config())?;
    assert_eq!(
        MsSql::login(literal.config(), None, false)?,
        crate::Authentication::Sql {
            user: "u".into(),
            password: "p".into()
        }
    );
    assert!(
        MsSql::login(
            literal.config(),
            Some(Credentials::UsernamePassword {
                username: "x".into(),
                password: "y".into()
            }),
            false
        )
        .is_err(),
        "credentials the host did not bind are refused"
    );
    let bound = bound_reaction(config())?;
    let declared = bound.configuration()?;
    assert!(
        MsSql::login(bound.config(), None, true).is_err(),
        "a bound identity never falls back to literals"
    );
    assert_eq!(
        MsSql::login(
            bound.config(),
            Some(Credentials::UsernamePassword {
                username: "provider-user".into(),
                password: "provider-secret".into(),
            }),
            true
        )?,
        crate::Authentication::Sql {
            user: "provider-user".into(),
            password: "provider-secret".into()
        }
    );
    assert_eq!(
        MsSql::login(
            bound.config(),
            Some(Credentials::Token {
                username: "ignored".into(),
                token: "eyJ0eXAi".into(),
                expires_at_ms: None,
            }),
            true
        )?,
        crate::Authentication::AccessToken {
            token: "eyJ0eXAi".into()
        }
    );
    for empty in [
        Credentials::UsernamePassword {
            username: String::new(),
            password: "x".into(),
        },
        Credentials::Token {
            username: "u".into(),
            token: String::new(),
            expires_at_ms: None,
        },
    ] {
        assert!(MsSql::login(bound.config(), Some(empty), true).is_err());
    }
    assert_eq!(
        bound.configuration()?,
        declared,
        "declared configuration is immutable"
    );
    Ok(())
}

#[test]
fn operations_render_the_truthful_change_context_with_the_delivery_id() -> Result<()> {
    let mut configuration = config();
    configuration["defaultTemplate"] = json!({
        "added": {"template": "EXEC dbo.a {{param operation}}, {{param identity.id}}, {{param after.name}}, {{param output.alias}}, {{param deliveryId}}"},
        "deleted": {"template": "EXEC dbo.d {{param identity.id}}"}
    });
    let reaction = reaction(configuration)?;
    let batch = batch(
        1,
        &[
            insert("room-1", &[("name", ElementValue::String("one".into()))]),
            delete("room-1"),
        ],
    )?;
    let add = reaction.render(&batch.item(0)?)?.expect("add command");
    assert_eq!(add.sql, "EXEC dbo.a @P1, @P2, @P3, @P4, @P5");
    assert_eq!(
        &add.parameters[..4],
        &[json!("ADD"), json!("room-1"), json!("one"), json!("q")]
    );
    assert_eq!(add.parameters[4], json!(batch.item(0)?.id.to_string()));
    let delete = reaction.render(&batch.item(1)?)?.expect("delete command");
    assert_eq!(delete.parameters, [json!("room-1")]);
    Ok(())
}

#[test]
fn unconfigured_operations_render_nothing_and_missing_fields_fail() -> Result<()> {
    let reaction = reaction(config())?;
    let batch = batch(
        1,
        &[
            delete("room-1"),
            insert("room-2", &[("name", ElementValue::String("x".into()))]),
        ],
    )?;
    assert!(
        reaction.render(&batch.item(0)?)?.is_none(),
        "no deleted template"
    );
    assert!(
        reaction.render(&batch.item(1)?).is_err(),
        "after.id is absent: strict rendering fails"
    );
    Ok(())
}

#[test]
fn large_inputs_are_accepted_and_the_parameter_limit_is_per_command() -> Result<()> {
    let mut configuration = config();
    configuration["defaultTemplate"] = json!({"added": {"template":
        "EXEC dbo.p {{#each after.values}}{{param this}},{{/each}}"}});
    let reaction = reaction(configuration)?;
    let values = |count: usize| {
        ElementValue::List(
            (0..count as i64)
                .map(ElementValue::Integer)
                .collect::<Vec<_>>(),
        )
    };
    // Far more changes than the old 100 000-command cap would allow in
    // aggregate; each renders on its own.
    let changes: Vec<_> = (0..2_000)
        .map(|index| insert(&format!("r{index}"), &[("values", values(60))]))
        .collect();
    let large = batch(1, &changes)?;
    for index in [0, 999, 1_999] {
        let command = reaction.render(&large.item(index)?)?.expect("command");
        assert_eq!(command.parameters.len(), 60);
    }
    let over = batch(
        2,
        &[insert(
            "big",
            &[("values", values(MAX_BOUND_PARAMETERS + 1))],
        )],
    )?;
    let error = reaction.render(&over.item(0)?).expect_err("over the limit");
    assert!(error
        .downcast_ref::<drasi_mssql_common::storedproc::ParameterLimitExceeded>()
        .is_some());
    let at = batch(
        3,
        &[insert("max", &[("values", values(MAX_BOUND_PARAMETERS))])],
    )?;
    assert_eq!(
        reaction
            .render(&at.item(0)?)?
            .expect("command")
            .parameters
            .len(),
        MAX_BOUND_PARAMETERS
    );
    Ok(())
}

#[tokio::test]
async fn lifecycle_hooks_without_a_database() -> Result<()> {
    super::within(async {
        let mut reaction = reaction(config())?;
        reaction.initialize(&contexts::initialize()).await?;
        reaction.stop(&contexts::stop(StopMode::Drain)).await?;
        let error = reaction
            .start(&mut contexts::cancelled_start())
            .await
            .expect_err("cancelled start");
        assert_eq!(error.kind(), FailureKind::Cancelled);
        assert!(
            !reaction.is_started(),
            "a cancelled start leaves nothing running"
        );
        reaction.pause(&contexts::pause()).await?;
        reaction.resume(&contexts::resume()).await?;
        reaction.stop(&contexts::stop(StopMode::Abort)).await?;
        reaction
            .dispose(&contexts::dispose(
                DisposeReason::Shutdown,
                StateIntent::Preserve,
                1,
            )?)
            .await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn handle_outside_an_activation_fails_without_latching() -> Result<()> {
    super::within(async {
        use drasi_plugin_sdk::contracts::DeliveryHandler;
        let mut reaction = reaction(config())?;
        let batch = batch(1, &[insert("r", &[("id", ElementValue::Integer(1))])])?;
        reaction
            .handle(batch.item(0)?)
            .await
            .expect_err("not running");
        assert!(reaction.handle(batch.item(0)?).await.is_err());
        Ok(())
    })
    .await
}

#[tokio::test]
async fn erase_without_credentials_reports_the_manual_runbook() -> Result<()> {
    super::within(async {
        let mut empty = config();
        empty["user"] = json!("");
        empty.as_object_mut().expect("object").remove("password");
        let mut reaction = bound_reaction(empty)?;
        let owner = reaction.owner().to_owned();
        let error = reaction
            .dispose(&contexts::dispose(
                DisposeReason::Removal,
                StateIntent::Erase,
                1,
            )?)
            .await
            .expect_err("no identity available");
        let message = format!("{error:#}");
        assert!(message.contains(&owner), "{message}");
        assert!(
            message.contains("DELETE FROM [dbo].[drasi_delivery_progress]"),
            "{message}"
        );
        Ok(())
    })
    .await
}
