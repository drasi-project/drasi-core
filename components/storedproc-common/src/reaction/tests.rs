// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared reaction over the in-memory session: lifecycle, credentials,
//! erase, delivery and update rules that every database backend inherits.

use super::*;
use crate::conformance::{MemoryCommand, MemoryConnector, MemorySession, Probe};
use drasi_contracts::component::lifecycle::CancellationToken;
use drasi_contracts::{
    component::lifecycle::{DisposeReason, OperationScope, StateIntent},
    ComponentId, DeliveryBatch, DeliveryScope, EnvelopeCodec, InputBinding, InputEnvelope,
    OutputEndpoint, StreamId,
};
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::testing::contexts;
use drasi_plugin_sdk::{lifecycle::FailureKind, wire::Scope};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{LazyLock, Mutex},
};

const OUTPUT: &str = "68b2acc4-86bd-5b9c-998b-67a11634c870";
const REACTION: &str = "e43a695e-d537-52b4-892b-117de3000c96";
const GRAPH: &str = "graph";

/// The in-memory rows of each cursor owner per `database` name, shared by
/// every connector.
static DATABASES: LazyLock<Mutex<HashMap<(String, String), MemoryConnector>>> =
    LazyLock::new(Default::default);

fn rows_of(name: &str, owner: &str) -> MemoryConnector {
    DATABASES
        .lock()
        .expect("databases")
        .entry((name.to_owned(), owner.to_owned()))
        .or_default()
        .clone()
}

/// The rows of the reaction [`request`] builds.
fn database(name: &str) -> MemoryConnector {
    rows_of(name, &crate::owner(GRAPH, REACTION))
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

    const NAME: &'static str = "memory reaction";
    const IMPLEMENTATION: &'static str = "drasi.memory/storedproc";
    const PLACEHOLDER: Placeholder = Placeholder::Question;

    fn definition() -> Schema {
        use drasi_plugin_sdk::{config::Field, config::ValueType::*};
        Schema::new([
            Field::new("database", String, true, "Database."),
            Field::new("user", String, false, "User."),
            Field::new("outputs", Object, false, "Output aliases."),
            Field::new("template", String, true, "Command template."),
            Field::new("commandTimeoutMs", Integer, false, "Statement bound."),
        ])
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

    fn validate_outputs(_config: &Config, _outputs: &ReactionOutputs) -> Result<()> {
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
        credentials: Option<Credentials>,
        credentials_bound: bool,
    ) -> Result<String> {
        match (credentials, credentials_bound) {
            (Some(credentials), true) => Ok(credentials.try_into_auth_pair()?.0),
            (Some(_), false) => anyhow::bail!("no activation credential binding"),
            (None, true) => anyhow::bail!("bound activation credentials are required"),
            (None, false) => Ok(config.user.clone()),
        }
    }

    fn connector(config: &Config, _login: &String, owner: &str) -> Result<MemoryConnector> {
        Ok(rows_of(&config.database, owner))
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
        id: ComponentId::try_new(REACTION).expect("component"),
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

fn reaction(configuration: Value, credentials_bound: bool) -> Result<StoredProcReaction<Memory>> {
    StoredProcFactory::<Memory>::new().build(&request(configuration, credentials_bound))
}

fn erase() -> DisposeContext {
    contexts::dispose(DisposeReason::Removal, StateIntent::Erase, 1).expect("dispose")
}

fn credentials() -> Credentials {
    Credentials::UsernamePassword {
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
        DeliveryScope::new(
            "instance".into(),
            GRAPH.into(),
            ComponentId::try_new(REACTION)?,
        )?,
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
async fn a_started_reaction_delivers_each_operation_once_and_erases_its_rows() -> Result<()> {
    let mut reaction = reaction(configuration("deliver"), false)?;
    let batch = batch()?;
    reaction.initialize(&contexts::initialize()).await?;
    assert!(
        reaction.handle(batch.item(0)?).await.is_err(),
        "not started"
    );
    reaction.start(&mut contexts::start()).await?;
    let error = reaction
        .start(&mut contexts::start())
        .await
        .expect_err("already started");
    assert_eq!(error.kind(), FailureKind::Permanent);
    for index in [0, 0, 1, 2] {
        reaction.handle(batch.item(index)?).await?;
    }
    let effects = effects("deliver");
    assert_eq!(effects.len(), 3, "the replayed operation ran once");
    assert!(
        effects[0].starts_with("CALL p(?, ?) [\"ADD\","),
        "{effects:?}"
    );
    assert_eq!(rows("deliver"), 1);
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    assert!(reaction.handle(batch.item(0)?).await.is_err(), "stopped");
    reaction.dispose(&erase()).await?;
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
    assert!(reaction(configuration.clone(), false).is_err());
    let mut bound = reaction(configuration, true)?;
    let error = bound
        .start(&mut contexts::start())
        .await
        .expect_err("credentials required");
    assert_eq!(error.kind(), FailureKind::Permanent);
    // Without a Start in this process, Erase has no login.
    let error = bound.dispose(&erase()).await.expect_err("no login");
    assert_eq!(error.kind(), FailureKind::Permanent);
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
        .start(&mut StartContext::new(
            contexts::scope("start"),
            Some(credentials()),
        ))
        .await?;
    bound.handle(batch()?.item(0)?).await?;
    bound.stop(&contexts::stop(StopMode::Drain)).await?;
    bound.dispose(&erase()).await?;
    assert_eq!(rows("credentials"), 0);
    Ok(())
}

#[tokio::test]
async fn cancelled_and_expired_starts_leave_the_reaction_startable() -> Result<()> {
    let mut reaction = reaction(configuration("start"), false)?;
    let error = reaction
        .start(&mut contexts::cancelled_start())
        .await
        .expect_err("cancelled");
    assert_eq!(error.kind(), FailureKind::Cancelled);
    let expired = OperationScope::new(
        "operation",
        REACTION,
        1,
        Some(Instant::now()),
        CancellationToken::new(),
    );
    let error = reaction
        .start(&mut StartContext::new(expired, None))
        .await
        .expect_err("expired");
    assert!(error.is_retryable(), "{error:?}");
    assert!(!reaction.is_started());
    reaction.start(&mut contexts::start()).await?;
    reaction.stop(&contexts::stop(StopMode::Abort)).await?;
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
        live_facts: None,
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

    let mut reaction = reaction(configuration("update"), false)?;
    reaction.start(&mut contexts::start()).await?;
    let batch = batch()?;
    reaction.handle(batch.item(0)?).await?;
    let connects = *database("update").connects.lock().expect("connects");
    let timeout = with("commandTimeoutMs", json!(5));
    let in_place = applied(configuration("update"), timeout.clone())?;
    assert!(
        reaction
            .apply(&contexts::apply(Pause), &in_place)
            .await
            .is_err(),
        "an in-place update needs a completed pause"
    );
    reaction.pause(&contexts::pause()).await?;
    reaction
        .apply(&contexts::apply(Pause), &in_place)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    assert_eq!(reaction.configuration()?["commandTimeoutMs"], 5);
    reaction.resume(&contexts::resume()).await?;
    reaction.handle(batch.item(1)?).await?;
    assert_eq!(
        *database("update").connects.lock().expect("connects"),
        connects + 1,
        "a connection setting reconnects"
    );
    let mut renamed = timeout.clone();
    renamed["user"] = json!("other");
    let restart = applied(timeout, renamed)?;
    assert!(reaction
        .apply(&contexts::apply(Stop), &restart)
        .await
        .is_err());
    reaction.stop(&contexts::stop(StopMode::Drain)).await?;
    reaction
        .apply(&contexts::apply(Stop), &restart)
        .await
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    assert_eq!(reaction.configuration()?["user"], "other");
    Ok(())
}

/// Orphan pruning: a live reaction of the kind lists the removed reactions
/// DrasiLib names that kept rows, keyed by their cursor owner, and erases
/// their rows as their erasing disposal would. A removed reaction that kept
/// no rows is not listed, so it is never reported pruned.
#[tokio::test]
async fn a_removed_reactions_cursor_rows_are_pruned_through_a_live_one() -> Result<()> {
    use drasi_contracts::{OwnedStateEntry, OwnedStateQuery};
    use drasi_plugin_sdk::OwnedStateInventory;
    let mut removed = reaction(configuration("pruned"), false)?;
    removed.initialize(&contexts::initialize()).await?;
    removed.start(&mut contexts::start()).await?;
    removed.handle(batch()?.item(0)?).await?;
    removed.stop(&contexts::stop(StopMode::Drain)).await?;
    assert_eq!(rows("pruned"), 1);

    let factory = StoredProcFactory::<Memory>::new();
    let live = ComponentId::generate();
    let mut component = request(configuration("pruned"), false);
    component.id = live.clone();
    let gone = ComponentId::try_new(REACTION)?;
    let empty = ComponentId::generate();
    let query = OwnedStateQuery {
        live: vec![live.clone()],
        candidates: vec![gone.clone(), empty, live.clone()],
    };
    let entries = factory.list(&component, &query).await?;
    assert_eq!(
        entries,
        [OwnedStateEntry {
            key: crate::owner(GRAPH, REACTION),
            owner: Some(gone.clone()),
        }],
        "a live reaction, and a removed one without rows, is never listed"
    );
    let forged = OwnedStateEntry {
        key: crate::owner(GRAPH, live.as_str()),
        owner: Some(gone),
    };
    assert!(factory.erase(&component, &forged).await.is_err());
    for _ in 0..2 {
        factory.erase(&component, &entries[0]).await?;
    }
    assert_eq!(rows("pruned"), 0);
    assert_eq!(
        factory.list(&component, &query).await?,
        [],
        "an erased reaction is not listed again"
    );
    assert!(factory.metadata().capabilities.owned_state_inventory);
    Ok(())
}
