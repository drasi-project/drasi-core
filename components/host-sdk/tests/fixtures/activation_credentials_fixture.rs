// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context;
use async_trait::async_trait;
use drasi_contracts::*;
use drasi_plugin_sdk as sdk;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

static COUNTERS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
pub const CONSTRUCTED: u32 = 0;
pub const LITERAL: u32 = 1;
pub const AUTHENTICATED: u32 = 2;
pub const STOPPED: u32 = 3;
pub const IN_FLIGHT: u32 = 4;
pub const COMPLETED: u32 = 5;
pub const LAST_SECRET: u32 = 6;
pub const LAST_KIND: u32 = 7;
/// Erasing disposes, each with the provider's credentials.
pub const ERASED: u32 = 8;
/// Disposes that received credentials they must not have.
pub const UNEXPECTED_DISPOSE_CREDENTIALS: u32 = 9;
/// Successful on-demand credential requests during START.
pub const ON_DEMAND: u32 = 10;
/// On-demand requests refused CLOSED outside an activation (INITIALIZE).
pub const ON_DEMAND_CLOSED: u32 = 11;
/// The provider's call number in the last echoed on-demand token.
pub const LAST_ON_DEMAND_CALL: u32 = 12;
/// 1 when the last echoed on-demand request carried the pinned scope.
pub const PINNED_SCOPE: u32 = 13;
/// Successful on-demand requests during an erasing DISPOSE.
pub const ERASE_ON_DEMAND: u32 = 14;

/// The on-demand credential service of the last constructed component of
/// this copy of the fixture, for tests driving it directly.
pub static SERVICE: std::sync::Mutex<Option<sdk::CredentialService>> = std::sync::Mutex::new(None);

#[no_mangle]
pub extern "C" fn drasi_activation_fixture_probe(counter: u32) -> u64 {
    COUNTERS
        .get(counter as usize)
        .map_or(0, |value| value.load(Ordering::SeqCst))
}

#[no_mangle]
pub extern "C" fn drasi_activation_fixture_reset() {
    for counter in &COUNTERS {
        counter.store(0, Ordering::SeqCst);
    }
}

fn increment(counter: u32) {
    COUNTERS[counter as usize].fetch_add(1, Ordering::SeqCst);
}

pub struct Factory;
impl sdk::Factory for Factory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                let described = |description: &str| sdk::config::PublishedFieldDetails {
                    description: description.into(),
                    ..Default::default()
                };
                sdk::config::PublishedDetails {
                    fields: [
                        ("hostname".to_string(), described("Fixture field hostname.")),
                        ("port".to_string(), described("Fixture field port.")),
                        ("user".to_string(), described("Fixture field user.")),
                        ("password".to_string(), described("Fixture field password.")),
                        ("mode".to_string(), described("Fixture field mode.")),
                    ]
                    .into(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "fixture.reaction/activation-credentials",
                "1",
            )
            .expect("valid activation fixture implementation"),
            role: ComponentRole::Reaction,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: [
                    ("hostname", sdk::config::ValueType::String, true, false),
                    ("port", sdk::config::ValueType::Integer, true, false),
                    ("user", sdk::config::ValueType::String, false, false),
                    ("password", sdk::config::ValueType::String, false, true),
                    ("mode", sdk::config::ValueType::String, false, false),
                ]
                .into_iter()
                .map(|(name, value_type, required, secret)| {
                    (
                        name.into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type,
                            required,
                            secret,
                        },
                    )
                })
                .collect(),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: vec![PortDescriptor::new(
                PortId::try_new("in").expect("valid activation fixture port"),
                PortDirection::Input,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
            completion: Some(ReactionCompletion::Handled),
            capabilities: sdk::Capabilities {
                erases_owned_state: true,
                services: sdk::HostServices {
                    activation_credentials: true,
                    credentials: true,
                    ..Default::default()
                },
                ..sdk::Capabilities::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }

    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            services.credentials.is_none() || request.activation_credentials_bound,
            "on-demand credentials come with the bound identity"
        );
        *SERVICE.lock().unwrap_or_else(|error| error.into_inner()) = services.credentials.clone();
        anyhow::ensure!(
            request.activation_credentials_bound
                || request.configuration["user"]
                    .as_str()
                    .is_some_and(|user| !user.is_empty()),
            "literal authentication requires a user"
        );
        increment(CONSTRUCTED);
        Ok(sdk::Component::Reaction(Box::new(Reaction {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: request.configuration.clone(),
            bound: request.activation_credentials_bound,
            credentials: services.credentials,
        }))
        .into())
    }
    fn activation_credentials(&self) -> Option<&dyn sdk::ActivationCredentialEndpoint> {
        Some(self)
    }
}

impl sdk::ActivationCredentialEndpoint for Factory {
    fn activation_credential_context(
        &self,
        request: &sdk::wire::CreateRequest,
    ) -> anyhow::Result<sdk::ActivationCredentialContext> {
        anyhow::ensure!(
            request.activation_credentials_bound,
            "context must inspect the actual bound request"
        );
        Ok(sdk::ActivationCredentialContext {
            hostname: request.configuration["hostname"]
                .as_str()
                .context("activation fixture requires a hostname")?
                .into(),
            port: request.configuration["port"]
                .as_u64()
                .context("activation fixture requires an unsigned port")?
                .try_into()?,
        })
    }
}

struct Reaction {
    descriptor: ComponentDescriptor,
    configuration: Value,
    bound: bool,
    credentials: Option<sdk::CredentialService>,
}

impl Reaction {
    /// One on-demand request with `scope`; an echoed token records its call
    /// number and whether the pinned scope replaced `scope`.
    async fn on_demand(&self, scope: &str) -> std::result::Result<(), sdk::CredentialError> {
        let Some(service) = &self.credentials else {
            return Ok(());
        };
        let credentials = service
            .request(sdk::CredentialRequest::new().with("scope", scope))
            .await?;
        if let sdk::Credentials::Token { token, .. } = &credentials {
            if let Ok(echo) = serde_json::from_str::<Value>(token) {
                COUNTERS[LAST_ON_DEMAND_CALL as usize]
                    .store(echo["call"].as_u64().unwrap_or(0), Ordering::SeqCst);
                COUNTERS[PINNED_SCOPE as usize].store(
                    u64::from(echo["properties"]["scope"] == "pinned"),
                    Ordering::SeqCst,
                );
            }
        }
        Ok(())
    }
}

struct InFlight;
impl InFlight {
    fn new() -> Self {
        increment(IN_FLIGHT);
        Self
    }
}
impl Drop for InFlight {
    fn drop(&mut self) {
        COUNTERS[IN_FLIGHT as usize].fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl sdk::PluginComponent for Reaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(self.configuration.clone())
    }
    async fn initialize(
        &mut self,
        _: &sdk::lifecycle::InitializeContext,
    ) -> sdk::lifecycle::LifecycleResult {
        if let Err(error) = self.on_demand("initialize").await {
            if error.kind == sdk::CredentialErrorKind::Closed {
                increment(ON_DEMAND_CLOSED);
            }
        }
        sdk::lifecycle::nothing_to_do()
    }
    async fn pause(&mut self, _: &sdk::lifecycle::PauseContext) -> sdk::lifecycle::LifecycleResult {
        sdk::lifecycle::nothing_to_do()
    }
    async fn resume(
        &mut self,
        _: &sdk::lifecycle::ResumeContext,
    ) -> sdk::lifecycle::LifecycleResult {
        sdk::lifecycle::nothing_to_do()
    }
    async fn dispose(
        &mut self,
        context: &sdk::lifecycle::DisposeContext,
    ) -> sdk::lifecycle::LifecycleResult {
        // An erase of a bound component reaches its system with the
        // provider's credentials, even without any start.
        let erased: anyhow::Result<()> = match (
            context.erases_owned_state() && self.bound,
            context.credentials(),
        ) {
            (true, Some(credentials)) => {
                if self.on_demand("erase").await.is_ok() && self.credentials.is_some() {
                    increment(ERASE_ON_DEMAND);
                }
                let (username, _) = credentials.clone().try_into_auth_pair()?;
                if username == "provider-user" {
                    increment(ERASED);
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("unexpected provider username"))
                }
            }
            (true, None) => Err(anyhow::anyhow!(
                "an erase of a bound component needs credentials"
            )),
            (false, Some(_)) => {
                increment(UNEXPECTED_DISPOSE_CREDENTIALS);
                Ok(())
            }
            (false, None) => Ok(()),
        };
        Ok(erased?)
    }
    async fn start(
        &mut self,
        context: &mut sdk::lifecycle::StartContext,
    ) -> sdk::lifecycle::LifecycleResult {
        let started: anyhow::Result<()> = match context.take_credentials() {
            None => self.start_literal(),
            Some(credentials) => self.start_with_credentials(credentials).await,
        };
        Ok(started?)
    }
    async fn stop(&mut self, _: &sdk::lifecycle::StopContext) -> sdk::lifecycle::LifecycleResult {
        increment(STOPPED);
        Ok(())
    }
}

impl Reaction {
    fn start_literal(&mut self) -> anyhow::Result<()> {
        increment(LITERAL);
        anyhow::ensure!(!self.bound, "bound component must not use literal startup");
        Ok(())
    }
    async fn start_with_credentials(
        &mut self,
        credentials: sdk::Credentials,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.bound,
            "credentials cannot be supplied to a literal component"
        );
        if self.configuration["mode"] == "on-demand" {
            for _ in 0..2 {
                self.on_demand("read").await?;
                increment(ON_DEMAND);
            }
            return Ok(());
        }
        let kind = if matches!(&credentials, sdk::Credentials::Token { .. }) {
            2
        } else {
            1
        };
        // This fixture, like most components, does not accept certificates.
        let (username, secret) = credentials.try_into_auth_pair()?;
        increment(AUTHENTICATED);
        let _in_flight = InFlight::new();
        COUNTERS[LAST_KIND as usize].store(kind, Ordering::SeqCst);
        anyhow::ensure!(username == "provider-user", "unexpected provider username");
        COUNTERS[LAST_SECRET as usize].store(
            match secret.as_str() {
                "first-secret" => 1,
                "second-secret" => 2,
                _ => 3,
            },
            Ordering::SeqCst,
        );
        match self.configuration["mode"].as_str() {
            Some("pending") => std::future::pending::<()>().await,
            Some("panic") => panic!("fixture startup panic"),
            Some("failure") => anyhow::bail!("must-not-leak-{secret}"),
            _ => {}
        }
        increment(COMPLETED);
        Ok(())
    }
}

#[async_trait]
impl sdk::PluginReaction for Reaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

pub fn definition() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "fixture/activation-library",
        "1",
        vec![Arc::new(Factory)],
        vec![GraphChangeCodec::schema()],
    )
}

pub fn configuration() -> Value {
    json!({"hostname": "exact.database.test", "port": 3307, "user": "", "password": ""})
}

#[cfg(not(test))]
sdk::export_plugin!(definition());
