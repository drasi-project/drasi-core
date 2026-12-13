// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::Context;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ComponentId, ComponentRole, InputBinding, OutputEndpoint, PortId,
    ReactionCompletion, ReactionOutputs, StreamId,
};
use drasi_plugin_sdk::{
    __host::ExportedPlugin,
    lifecycle::{Assessment, DisposeReason, StartContext, StateIntent, StopMode},
    testing::{contexts, ReactionConformance},
    wire::CreateRequest,
    wire::Scope,
    wire::UpdateRequest,
    Component, ControlSender, CreatedComponent, Credentials, DeliveryReactionMode, Factory,
    FactoryMetadata,
};
use drasi_reaction_common::OperationType;
use drasi_storedproc_common::reaction::input_port;
use serde_json::{json, Value};

mod declaration;

const OUTPUT_COMPONENT_ID: &str = "05a0315c-fc56-5d56-ab43-c9391eddf076";
const REACTION_ID: &str = "ada6c229-bc29-54e3-ae61-b603c07a41b2";

fn settings() -> Value {
    json!({
        "host": "no-connection-at-construction", "database": "test",
        "user": "user", "password": "secret",
        "outputs": {"db.people": {"component": OUTPUT_COMPONENT_ID, "port": "out"}},
        "defaultTemplate": {"added": {"template": "CALL added({{param after.id}},{{param after}})"}},
        "routes": {"people": {"deleted": {"template": "CALL deleted({{param before.id}})"}}}
    })
}

fn inputs() -> Vec<InputBinding> {
    vec![InputBinding {
        input_port: PortId::try_new("in").expect("port"),
        output: OutputEndpoint::new(
            ComponentId::try_new(OUTPUT_COMPONENT_ID).expect("component"),
            PortId::try_new("out").expect("port"),
        ),
        stream: StreamId::try_new("people/out").expect("stream"),
    }]
}

fn request(configuration: Value) -> CreateRequest {
    CreateRequest {
        inputs: inputs(),
        id: ComponentId::try_new(REACTION_ID).expect("id"),
        implementation: MySqlStoredProcFactory.metadata().implementation,
        configuration_version: 1,
        configuration,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        activation_credentials_bound: false,
        update_directive: None,
    }
}

fn subscriber(
    request: &CreateRequest,
) -> Result<Box<dyn drasi_plugin_sdk::PluginDeliveryReaction>> {
    match MySqlStoredProcFactory
        .create(
            request,
            ControlSender::default(),
            drasi_plugin_sdk::ServiceBindings::none(),
        )?
        .component
    {
        Component::DeliveryReaction(subscriber) => Ok(subscriber),
        _ => anyhow::bail!("expected the MySQL stored-procedure subscriber"),
    }
}

#[test]
fn factory_is_an_external_delivery_reaction_with_flat_published_configuration() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    #[cfg(feature = "dynamic-plugin")]
    drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
    let factory = MySqlStoredProcFactory;
    let metadata = factory.metadata();
    assert_eq!(
        factory.metadata().capabilities.services.delivery_reaction,
        Some(DeliveryReactionMode::External)
    );
    DeliveryReactionMode::External.validate_factory(&metadata)?;
    assert_eq!(metadata.role, ComponentRole::Reaction);
    assert_eq!(metadata.completion, Some(ReactionCompletion::Handled));
    assert!(metadata.capabilities.erases_owned_state && metadata.capabilities.management);
    assert_eq!(metadata.ports, vec![input_port()]);
    assert_eq!(metadata.ports[0].id().as_str(), "in");
    let fields = &metadata.configuration.fields;
    assert!(fields["password"].secret);
    for field in [
        "routes",
        "defaultTemplate",
        "user",
        "host",
        "sslMode",
        "onPermanentFailure",
        "tlsCaPem",
        "deliveryGuarantee",
    ] {
        assert!(!fields[field].secret, "{field}");
    }
    assert!(!fields.contains_key("settings"));
    let details = factory.configuration().details();
    details.validate_schema(&metadata.configuration)?;
    Ok(())
}

#[test]
fn configuration_round_trips_with_published_defaults() -> Result<()> {
    let factory = MySqlStoredProcFactory;
    let metadata = factory.metadata();
    let details = factory.configuration().details();
    let mut full = settings();
    full["sslMode"] = json!("require");
    full["onPermanentFailure"] = json!("skip");
    full["tlsCaPem"] = json!("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n");
    full["progressTable"] = json!("custom_progress");
    full["maxStreams"] = json!(8);
    for configuration in [settings(), full] {
        let exposed = subscriber(&request(configuration.clone()))?.configuration()?;
        assert!(
            details.equivalent_with_defaults(&metadata.configuration, &configuration, &exposed)?,
            "{configuration} vs {exposed}"
        );
        assert_eq!(
            subscriber(&request(exposed.clone()))?.configuration()?,
            exposed
        );
        assert_eq!(
            exposed["password"], "secret",
            "configuration() persists secrets"
        );
    }
    let config = MySqlStoredProcConfig::parse(settings())?;
    assert_eq!(
        config.template("db.people", OperationType::Delete),
        Some("CALL deleted({{param before.id}})")
    );
    assert_eq!(
        config.template("db.people", OperationType::Add),
        Some("CALL added({{param after.id}},{{param after}})")
    );
    Ok(())
}

/// `prefer` would silently send data unencrypted to a server without TLS,
/// so the reaction refuses it, even to a loopback host with plaintext allowed.
#[test]
fn prefer_is_refused() {
    let mut configuration = settings();
    configuration["host"] = json!("127.0.0.1");
    configuration["allowRemotePlaintext"] = json!(true);
    configuration["sslMode"] = json!("prefer");
    let error = subscriber(&request(configuration))
        .err()
        .expect("prefer is refused");
    assert!(format!("{error:#}").contains("sslMode prefer"), "{error:#}");
}

#[test]
fn construction_rejects_unsafe_templates_and_invalid_settings() {
    for (field, value) in [
        (
            "outputs",
            json!({"bad id": {"component": OUTPUT_COMPONENT_ID}}),
        ),
        ("port", json!(0)),
        ("connectRetryAttempts", json!(3)),
        ("reconnectBudgetMs", json!(1000)),
        ("hostname", json!("localhost")),
        ("sslMode", json!("disable")),
        ("commandTimeoutMs", json!(0)),
        ("shutdownTimeoutMs", json!(0)),
        ("tlsCaPem", json!("")),
        ("progressTable", json!("drasi`; DROP TABLE x; --")),
        ("maxStreams", json!(0)),
        (
            "routes",
            json!({"unconfigured": {"added": {"template": "CALL x()"}}}),
        ),
        (
            "defaultTemplate",
            json!({"added": {"template": "CALL x('{{after.name}}')"}}),
        ),
        (
            "defaultTemplate",
            json!({"added": {"template": "CALL x({{json after}})"}}),
        ),
        (
            "defaultTemplate",
            json!({"added": {"template": "CALL x({{{after.name}}})"}}),
        ),
        (
            "defaultTemplate",
            json!({"added": {"template": "CALL {{after.proc}}()"}}),
        ),
        ("defaultTemplate", json!({"added": {"templat": "CALL x()"}})),
        ("settings", json!({})),
        ("retry_attempts", json!(1)),
        ("max_protocol_bytes", json!(1024)),
    ] {
        let mut configuration = settings();
        configuration[field] = value;
        assert!(subscriber(&request(configuration)).is_err(), "{field}");
    }
    let mut no_scope = request(settings());
    no_scope.scope = None;
    assert!(
        subscriber(&no_scope).is_err(),
        "the owner requires the graph scope"
    );
}

#[test]
fn owner_is_derived_from_graph_and_component() -> Result<()> {
    let expected = owner("graph", REACTION_ID);
    assert_eq!(expected.len(), 64);
    assert_ne!(expected, owner("other-graph", REACTION_ID));
    let config = MySqlStoredProcConfig::parse(settings())?;
    let outputs = ReactionOutputs::from_inputs(&inputs(), &config.outputs)?;
    let reaction = MySqlStoredProcReaction::new(
        ComponentDescriptor::try_new(ComponentId::try_new(REACTION_ID)?, vec![input_port()])?,
        config,
        outputs,
        expected.clone(),
        false,
    )?;
    assert_eq!(reaction.owner(), expected);
    Ok(())
}

#[test]
fn update_rules_are_the_ones_every_stored_procedure_reaction_shares() -> Result<()> {
    let planner =
        |request: &UpdateRequest| drasi_storedproc_common::update::assess::<crate::MySql>(request);
    let update = |proposed: Value| UpdateRequest {
        current: request(settings()),
        proposed: request(proposed),
    };
    // The graph identity names the cursor owner: changing it is unsupported.
    let mut moved = update(settings());
    moved.proposed.scope.as_mut().context("scope")?.graph_id = "elsewhere".into();
    assert!(matches!(
        planner(&moved)?,
        Assessment::Unsupported { reason } if reason.contains("graph identity")
    ));
    // A route that names no proposed output is refused, not planned.
    let mut unrouted = settings();
    unrouted["routes"] = json!({"ghost": {"added": {"template": "CALL g()"}}});
    assert!(planner(&update(unrouted)).is_err());
    // Reconstruction keeps the destination cursor.
    for (data, accepted) in [
        (
            drasi_plugin_sdk::contracts::ComponentUpdateData::Preserve,
            true,
        ),
        (
            drasi_plugin_sdk::contracts::ComponentUpdateData::Reset,
            false,
        ),
    ] {
        let mut recreate = request(settings());
        recreate.update_directive = Some(drasi_plugin_sdk::wire::UpdateDirective {
            operation_id: "update-1".into(),
            plan: drasi_plugin_sdk::contracts::ComponentUpdatePlan {
                mode: drasi_plugin_sdk::contracts::ComponentUpdateMode::Recreate,
                data,
            },
        });
        assert_eq!(subscriber(&recreate).is_ok(), accepted, "{data:?}");
    }
    Ok(())
}

#[test]
fn the_fingerprints_classify_every_field() -> Result<()> {
    use drasi_plugin_sdk::contracts::FingerprintChange::{self, Runtime, State};
    let suite = ReactionConformance::new(&MyFactory, REACTION_ID, inputs())?;
    let current = settings();
    let with = |field: &str, value: Value| {
        let mut proposed = current.clone();
        proposed[field] = value;
        proposed
    };
    // Each change's class (7.3), or `None` where the configuration is
    // refused. A secret is invisible to the fingerprints.
    let none = Some(FingerprintChange::None);
    let cases = vec![
        (current.clone(), none),
        (
            with(
                "routes",
                json!({"people": {"deleted": {"template": "CALL gone({{param before.id}})"}}}),
            ),
            none,
        ),
        (
            with(
                "defaultTemplate",
                json!({"updated": {"template": "CALL u({{param after.id}})"}}),
            ),
            none,
        ),
        (with("maxStreams", json!(10)), none),
        (with("commandTimeoutMs", json!(1000)), none),
        (with("connectTimeoutMs", json!(1000)), none),
        (with("shutdownTimeoutMs", json!(1000)), none),
        (with("host", json!("db.example")), Some(State)),
        (with("port", json!(3307)), Some(State)),
        (with("database", json!("other")), Some(State)),
        (with("user", json!("other")), Some(Runtime)),
        (with("password", json!("rotated")), none),
        (with("allowRemotePlaintext", json!(true)), Some(Runtime)),
        (with("onPermanentFailure", json!("skip")), Some(Runtime)),
        (
            {
                let mut proposed = with("sslMode", json!("require"));
                proposed["tlsCaPem"] =
                    json!("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n");
                proposed
            },
            Some(Runtime),
        ),
        (with("maxProtocolBytes", json!(1 << 20)), Some(Runtime)),
        (with("deliveryGuarantee", json!("atLeastOnce")), Some(State)),
        (
            with(
                "outputs",
                json!({"renamed": {"component": OUTPUT_COMPONENT_ID, "port": "out"}, "db.people": {"component": OUTPUT_COMPONENT_ID, "port": "out"}}),
            ),
            None,
        ),
        (with("progressTable", json!("other_progress")), Some(State)),
        (
            with(
                "defaultTemplate",
                json!({"added": {"template": "CALL x({{after.id}})"}}),
            ),
            None,
        ),
    ];
    suite.change_matrix(&current, &cases)?;
    // An output alias change on valid edges changes no fingerprint: the
    // live reaction's assessment decides its boundary.
    let mut aliased = current.clone();
    aliased["outputs"] = json!({"people2": {"component": OUTPUT_COMPONENT_ID, "port": "out"}});
    aliased["routes"] = json!({});
    aliased["defaultTemplate"] = json!({"added": {"template": "CALL a({{param after.id}})"}});
    suite.change_matrix(
        &current,
        &[(
            aliased,
            Some(drasi_plugin_sdk::contracts::FingerprintChange::None),
        )],
    )?;
    Ok(())
}

/// The factory, named for the conformance suite.
struct MyFactory;
impl Factory for MyFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        MySqlStoredProcFactory.declare(request)
    }
    fn metadata(&self) -> FactoryMetadata {
        MySqlStoredProcFactory.metadata()
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        MySqlStoredProcFactory.configuration()
    }
    fn activation_credentials(
        &self,
    ) -> Option<&dyn drasi_plugin_sdk::ActivationCredentialEndpoint> {
        Some(&MySqlStoredProcFactory)
    }
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: drasi_plugin_sdk::ServiceBindings,
    ) -> Result<CreatedComponent> {
        MySqlStoredProcFactory.create(request, control, services)
    }
}

#[tokio::test]
async fn activation_credentials_are_explicit_transient_and_not_constructor_io() -> Result<()> {
    let factory = MySqlStoredProcFactory;
    let endpoint = factory
        .activation_credentials()
        .expect("declared activation credentials");
    let mut configuration = settings();
    configuration.as_object_mut().unwrap().remove("user");
    configuration.as_object_mut().unwrap().remove("password");
    let mut request = request(configuration);
    assert!(subscriber(&request).is_err());
    request.activation_credentials_bound = true;
    let context = endpoint.activation_credential_context(&request)?;
    assert_eq!(context.hostname, "no-connection-at-construction");
    assert_eq!(context.port, 3306);
    let mut reaction = subscriber(&request)?;
    let original = reaction.configuration()?;
    assert_eq!(original["user"], "");
    assert_eq!(original["password"], "");
    assert!(
        reaction.start(&mut contexts::start()).await.is_err(),
        "bound startup cannot fall back to literals"
    );
    assert!(reaction
        .start(&mut StartContext::new(
            contexts::scope("start"),
            Some(Credentials::Token {
                username: String::new(),
                token: "transient-only".into(),
                expires_at_ms: None,
            })
        ))
        .await
        .is_err());
    assert_eq!(reaction.configuration()?, original);
    assert!(!reaction
        .configuration()?
        .to_string()
        .contains("transient-only"));
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(
        reaction
            .dispose(&contexts::dispose(
                DisposeReason::Removal,
                StateIntent::Erase,
                1
            )?)
            .await
            .is_err(),
        "erase without any activation account fails clearly instead of guessing"
    );
    Ok(())
}

#[tokio::test]
async fn a_cancelled_start_opens_nothing_and_stays_startable() -> Result<()> {
    let mut reaction = subscriber(&request(settings()))?;
    let mut ctx = contexts::cancelled_start();
    let error = reaction.start(&mut ctx).await.expect_err("cancelled");
    assert!(error.is_retryable());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

#[test]
fn commands_are_trimmed_and_bind_positional_parameters() -> Result<()> {
    use drasi_storedproc_common::StoredProcBackend;
    let effect = MySql::command(drasi_template_common::BoundCommand {
        sql: "  CALL x(?, ?, ?)\n".into(),
        parameters: vec![json!(true), json!("a"), json!(null)],
    })?;
    assert_eq!(effect.sql, "CALL x(?, ?, ?)");
    assert_eq!(
        effect.parameters,
        [
            mysql_common::Value::Int(1),
            mysql_common::Value::Bytes(b"a".to_vec()),
            mysql_common::Value::NULL
        ]
    );
    Ok(())
}
