// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared sink over the in-memory session: lifecycle, credentials,
//! erase, delivery and update rules that every database backend inherits.

use super::*;
use crate::conformance::{MemoryCommand, MemoryConnector, MemorySession, Probe};
use drasi_contracts::lifecycle::CancellationToken;
use drasi_contracts::{
    lifecycle::{DisposeReason, OperationScope, StateIntent},
    ComponentId, DeliveryBatch, DeliveryScope, EnvelopeCodec, InputBinding, InputEnvelope,
    OutputEndpoint, StreamId,
};
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::{lifecycle::LifecycleErrorKind, Scope};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{LazyLock, Mutex},
};

const OUTPUT: &str = "68b2acc4-86bd-5b9c-998b-67a11634c870";
const SINK: &str = "e43a695e-d537-52b4-892b-117de3000c96";
const GRAPH: &str = "graph";

/// One in-memory database per `database` name, shared by every connector.
static DATABASES: LazyLock<Mutex<HashMap<String, MemoryConnector>>> =
    LazyLock::new(Default::default);

fn database(name: &str) -> MemoryConnector {
    DATABASES
        .lock()
        .expect("databases")
        .entry(name.to_owned())
        .or_default()
        .clone()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    database: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    outputs: OutputAliases,
    template: String,
    #[serde(default = "settings::default_command_timeout_ms")]
    command_timeout_ms: u64,
}

struct Memory;

impl StoredProcBackend for Memory {
    type Config = Config;
    type Login = String;
    type Session = MemorySession;
    type Connector = MemoryConnector;

    const NAME: &'static str = "memory sink";
    const IMPLEMENTATION: &'static str = "drasi.memory/storedproc";
    const PLACEHOLDER: Placeholder = Placeholder::Question;

    fn definition() -> ConfigDefinition {
        use drasi_plugin_sdk::{ConfigOption as Field, ConfigType::*};
        ConfigDefinition::try_new([
            Field::new("database", String, true, "Database."),
            Field::new("user", String, false, "User."),
            Field::new("outputs", Object, false, "Output aliases."),
            Field::new("template", String, true, "Command template."),
            Field::new("commandTimeoutMs", Integer, false, "Statement bound."),
        ])
        .expect("constant definition")
    }

    fn parse(value: &Value, credentials_bound: bool) -> Result<Config> {
        let config: Config = serde_json::from_value(value.clone())?;
        anyhow::ensure!(
            credentials_bound || !config.user.is_empty(),
            "user is required unless activation credentials are bound"
        );
        Ok(config)
    }

    fn settings(config: &Config) -> Settings<'_> {
        Settings {
            host: "localhost",
            port: 1,
            database: &config.database,
            progress_table: "progress",
            outputs: &config.outputs,
            delivery_guarantee: DeliveryGuarantee::ExactlyOnce,
            on_permanent_failure: PermanentFailurePolicy::Stall,
            max_streams: 8,
            command_timeout_ms: config.command_timeout_ms,
            connect_timeout_ms: 1_000,
            shutdown_timeout_ms: 1_000,
        }
    }

    fn validate_outputs(_config: &Config, _outputs: &SinkOutputs) -> Result<()> {
        Ok(())
    }

    fn templates(config: &Config) -> Vec<(String, &str)> {
        vec![("template".into(), config.template.as_str())]
    }

    fn template<'a>(
        config: &'a Config,
        _alias: &str,
        _operation: OperationType,
    ) -> Option<&'a str> {
        Some(&config.template)
    }

    fn command(command: BoundCommand) -> Result<MemoryCommand> {
        Ok(MemoryCommand {
            probe: if command.sql.starts_with("REJECT") {
                Probe::Reject
            } else {
                Probe::Effect
            },
            tag: format!("{} {}", command.sql, json!(command.parameters)),
        })
    }

    fn login(
        config: &Config,
        credentials: Option<ActivationCredentials>,
        credentials_bound: bool,
    ) -> Result<String> {
        match (credentials, credentials_bound) {
            (Some(credentials), true) => Ok(credentials.try_into_auth_pair()?.0),
            (Some(_), false) => anyhow::bail!("no activation credential binding"),
            (None, true) => anyhow::bail!("bound activation credentials are required"),
            (None, false) => Ok(config.user.clone()),
        }
    }

    fn connector(config: &Config, _login: &String, _owner: &str) -> Result<MemoryConnector> {
        Ok(database(&config.database))
    }

    fn plan(planner: &mut BoundaryPlanner, current: &Config, proposed: &Config) {
        planner.field("user", current.user != proposed.user, UpdateBoundary::Stop);
        planner.field(
            "template",
            current.template != proposed.template,
            UpdateBoundary::Pause,
        );
    }

    fn erase_statements(_config: &Config, owner: &str) -> Result<String> {
        Ok(format!("DELETE FROM progress WHERE owner = '{owner}'"))
    }

    fn reconnects(current: &Config, proposed: &Config) -> bool {
        current.command_timeout_ms != proposed.command_timeout_ms
    }

    fn reconfigure(
        _connector: &mut MemoryConnector,
        _proposed: &Config,
        _login: &String,
        _owner: &str,
    ) -> Result<()> {
        Ok(())
    }
}

fn configuration(database: &str) -> Value {
    json!({
        "database": database, "user": "u",
        "template": "CALL p({{param operation}}, {{param deliveryId}})"
    })
}

fn inputs() -> Vec<InputBinding> {
    vec![InputBinding {
        input_port: PortId::try_new("in").expect("port"),
        output: OutputEndpoint::new(
            ComponentId::try_new(OUTPUT).expect("component"),
            PortId::try_new("out").expect("port"),
        ),
        stream: StreamId::try_new("rooms/out").expect("stream"),
    }]
}

fn request(configuration: Value, credentials_bound: bool) -> CreateRequest {
    let metadata = StoredProcFactory::<Memory>::new().metadata();
    CreateRequest {
        id: ComponentId::try_new(SINK).expect("component"),
        implementation: metadata.implementation,
        configuration_version: metadata.configuration_version,
        configuration,
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: GRAPH.into(),
            generation: 1,
        }),
        inputs: inputs(),
        activation_credentials_bound: credentials_bound,
        update_directive: None,
    }
}

fn sink(configuration: Value, credentials_bound: bool) -> Result<StoredProcSink<Memory>> {
    StoredProcFactory::<Memory>::new().build(&request(configuration, credentials_bound))
}

fn scope() -> OperationScope {
    OperationScope::new(
        "operation",
        SINK,
        1,
        Some(Instant::now() + Duration::from_secs(10)),
        CancellationToken::new(),
    )
}

fn erase() -> DisposeContext {
    DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1).expect("dispose")
}

fn credentials() -> ActivationCredentials {
    ActivationCredentials::UsernamePassword {
        username: "provided".into(),
        password: "secret".into(),
    }
}

/// One input of three operations from a persistent producer.
fn batch() -> Result<DeliveryBatch> {
    let metadata = ElementMetadata {
        reference: ElementReference::new(OUTPUT, "room-1"),
        labels: std::sync::Arc::from([std::sync::Arc::<str>::from("Room")]),
        effective_from: 1_000,
    };
    let mut properties = ElementPropertyMap::new();
    properties.insert("name", ElementValue::String("one".into()));
    let element = Element::Node {
        metadata: metadata.clone(),
        properties,
    };
    let producer: drasi_contracts::GraphProducerIdentity = serde_json::from_value(json!({
        "construction_scope": "instance", "graph_id": GRAPH,
        "component_id": OUTPUT, "stream": "rooms/out",
        "incarnation": "c218b0c6-8803-48df-aa4c-d5350f0e6453", "persistent": true
    }))?;
    let mut envelope = GraphChangeCodec::encode_changes(
        &[
            SourceChange::Insert {
                element: element.clone(),
            },
            SourceChange::Update {
                element,
                removed_properties: Default::default(),
            },
            SourceChange::Delete { metadata },
        ],
        StreamId::try_new("rooms/out")?,
        3,
        None,
    )?;
    drasi_contracts::GraphProducerProgress::annotate(&mut envelope, &producer, 3)?;
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).expect("bound"));
    codec.register_schema(GraphChangeCodec::schema())?;
    DeliveryBatch::new(
        DeliveryScope::new("instance".into(), GRAPH.into(), ComponentId::try_new(SINK)?)?,
        InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope,
        },
        &codec,
    )
}

fn effects(name: &str) -> Vec<String> {
    database(name).state.lock().expect("state").effects.clone()
}

fn rows(name: &str) -> usize {
    database(name).state.lock().expect("state").rows.len()
}

#[tokio::test]
async fn a_started_sink_delivers_each_operation_once_and_erases_its_rows() -> Result<()> {
    let mut sink = sink(configuration("deliver"), false)?;
    let batch = batch()?;
    sink.initialize(&InitializeContext::new(scope())).await?;
    assert!(sink.handle(batch.item(0)?).await.is_err(), "not started");
    sink.start(&mut StartContext::new(scope(), None)).await?;
    let error = sink
        .start(&mut StartContext::new(scope(), None))
        .await
        .expect_err("already started");
    assert_eq!(error.kind(), LifecycleErrorKind::Terminal);
    for index in [0, 0, 1, 2] {
        sink.handle(batch.item(index)?).await?;
    }
    let effects = effects("deliver");
    assert_eq!(effects.len(), 3, "the replayed operation ran once");
    assert!(
        effects[0].starts_with("CALL p(?, ?) [\"ADD\","),
        "{effects:?}"
    );
    assert_eq!(rows("deliver"), 1);
    sink.stop(&StopContext::new(scope(), StopMode::Drain))
        .await?;
    assert!(sink.handle(batch.item(0)?).await.is_err(), "stopped");
    sink.dispose(&erase()).await?;
    assert_eq!(rows("deliver"), 0);
    Ok(())
}

#[tokio::test]
async fn activation_credentials_follow_the_binding_and_erase_keeps_the_login() -> Result<()> {
    let mut configuration = configuration("credentials");
    configuration
        .as_object_mut()
        .expect("object")
        .remove("user");
    assert!(sink(configuration.clone(), false).is_err());
    let mut bound = sink(configuration, true)?;
    let error = bound
        .start(&mut StartContext::new(scope(), None))
        .await
        .expect_err("credentials required");
    assert_eq!(error.kind(), LifecycleErrorKind::Terminal);
    // Without a Start in this process, Erase has no login.
    let error = bound.dispose(&erase()).await.expect_err("no login");
    assert_eq!(error.kind(), LifecycleErrorKind::Terminal);
    let message = format!("{error:?}");
    assert!(message.contains("cannot erase"), "{message}");
    assert!(
        message.contains(&format!(
            "DELETE FROM progress WHERE owner = '{}'",
            bound.owner()
        )),
        "{message}"
    );
    bound
        .start(&mut StartContext::new(scope(), Some(credentials())))
        .await?;
    bound.handle(batch()?.item(0)?).await?;
    bound
        .stop(&StopContext::new(scope(), StopMode::Drain))
        .await?;
    bound.dispose(&erase()).await?;
    assert_eq!(rows("credentials"), 0);
    Ok(())
}

#[tokio::test]
async fn cancelled_and_expired_starts_leave_the_sink_startable() -> Result<()> {
    let mut sink = sink(configuration("start"), false)?;
    let cancelled = scope();
    cancelled.cancellation().cancel();
    let error = sink
        .start(&mut StartContext::new(cancelled, None))
        .await
        .expect_err("cancelled");
    assert_eq!(error.kind(), LifecycleErrorKind::Cancelled);
    let expired = OperationScope::new(
        "operation",
        SINK,
        1,
        Some(Instant::now()),
        CancellationToken::new(),
    );
    let error = sink
        .start(&mut StartContext::new(expired, None))
        .await
        .expect_err("expired");
    assert!(error.is_retryable(), "{error:?}");
    assert!(!sink.is_started());
    sink.start(&mut StartContext::new(scope(), None)).await?;
    sink.stop(&StopContext::new(scope(), StopMode::Abort))
        .await?;
    Ok(())
}

fn applied(current: Value, proposed: Value) -> Result<ApplyUpdateRequest> {
    let request = UpdateRequest {
        current: request(current, false),
        proposed: request(proposed, false),
    };
    Ok(ApplyUpdateRequest {
        operation_id: "operation".into(),
        plan: update::assess::<Memory>(&request)?
            .plan()
            .context("supported")?,
        request,
        fingerprint: None,
    })
}

#[tokio::test]
async fn updates_follow_the_shared_rules() -> Result<()> {
    use UpdateBoundary::*;
    let boundary = |proposed: Value| {
        let request = UpdateRequest {
            current: request(configuration("update"), false),
            proposed: request(proposed, false),
        };
        match update::assess::<Memory>(&request).expect("assessment") {
            Assessment::Supported { boundary, .. } => Some(boundary),
            _ => None,
        }
    };
    let with = |field: &str, value: Value| {
        let mut configuration = configuration("update");
        configuration[field] = value;
        configuration
    };
    assert_eq!(boundary(configuration("update")), Some(Pause));
    assert_eq!(boundary(with("template", json!("CALL q()"))), Some(Pause));
    assert_eq!(boundary(with("commandTimeoutMs", json!(5))), Some(Pause));
    assert_eq!(boundary(with("user", json!("other"))), Some(Stop));
    assert_eq!(
        boundary(with("outputs", json!({"rooms": {"component": OUTPUT}}))),
        Some(Replace)
    );
    assert_eq!(boundary(configuration("elsewhere")), None, "database");
    let mut moved = UpdateRequest {
        current: request(configuration("update"), false),
        proposed: request(configuration("update"), false),
    };
    moved.proposed.scope.as_mut().expect("scope").graph_id = "other".into();
    assert_eq!(
        drasi_plugin_sdk::UpdatePlanner::assess(&StoredProcFactory::<Memory>::new(), &moved)?,
        Assessment::unsupported(update::GRAPH_IDENTITY_CHANGED)
    );

    let mut sink = sink(configuration("update"), false)?;
    sink.start(&mut StartContext::new(scope(), None)).await?;
    let batch = batch()?;
    sink.handle(batch.item(0)?).await?;
    let connects = *database("update").connects.lock().expect("connects");
    let timeout = with("commandTimeoutMs", json!(5));
    let in_place = applied(configuration("update"), timeout.clone())?;
    assert!(
        sink.apply(&ApplyContext::new(scope(), Pause), &in_place)
            .await
            .is_err(),
        "an in-place update needs a completed pause"
    );
    sink.pause(&PauseContext::new(scope())).await?;
    sink.apply(&ApplyContext::new(scope(), Pause), &in_place)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    assert_eq!(sink.configuration()?["commandTimeoutMs"], 5);
    sink.resume(&ResumeContext::new(scope())).await?;
    sink.handle(batch.item(1)?).await?;
    assert_eq!(
        *database("update").connects.lock().expect("connects"),
        connects + 1,
        "a connection setting reconnects"
    );
    let mut renamed = timeout.clone();
    renamed["user"] = json!("other");
    let restart = applied(timeout, renamed)?;
    assert!(sink
        .apply(&ApplyContext::new(scope(), Stop), &restart)
        .await
        .is_err());
    sink.stop(&StopContext::new(scope(), StopMode::Drain))
        .await?;
    sink.apply(&ApplyContext::new(scope(), Stop), &restart)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    assert_eq!(sink.configuration()?["user"], "other");
    Ok(())
}
