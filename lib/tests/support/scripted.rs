// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Scripted components: a source, a continuous model and a reaction whose
//! lifecycle a test scripts, for tests that use DrasiLib as a host does.
//!
//! The components carry no data. Each is built by a registered factory, so a
//! graph definition names them by kind ([`SOURCE`], [`MODEL`], [`REACTION`]).
//! All the components of one instance read one shared [`Script`], which the
//! test changes at any time: for a component name and a hook it gives the
//! next [`Outcome`], and for a component name it gives how the live object
//! answers an update of its settings ([`UpdateAnswer`]). The script also
//! records every call in order ([`Call`]), with the number of the object it
//! was made on, so that a test can tell "the same object was started again"
//! from "a new object was built".
//!
//! A component's `setting` (any JSON value) is a live setting: a change of
//! it alone is planned by asking the live object.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_lib::DrasiLib;
use tokio::sync::{watch, Notify};

/// The kind of the scripted source.
pub const SOURCE: &str = "drasi.source/scripted";
/// The kind of the scripted continuous model.
pub const MODEL: &str = "drasi.continuous-model/scripted";
/// The kind of the scripted reaction.
pub const REACTION: &str = "drasi.reaction/scripted";
/// The kind of the scripted continuous model that keeps its state on a
/// store (its `state` slot) and has credentials (its `identity` slot), both
/// optional.
pub const KEEPER: &str = "drasi.continuous-model/scripted-keeper";
/// The kind of the scripted reaction with a secret setting, `password`.
pub const SECRET_REACTION: &str = "drasi.reaction/scripted-secret";
/// The kind of the scripted reaction whose kind requires `secrets` of its
/// scope.
pub const SECRETS_REACTION: &str = "drasi.reaction/scripted-secrets";
/// The kind of the scripted reaction whose kind requires `identity` of its
/// scope, and that has an optional `identity` slot.
pub const SIGNED_REACTION: &str = "drasi.reaction/scripted-signed";

/// What the script records and scripts. `Build` is the factory's `create`
/// and `Update` the live object's `apply`; the others are the six hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Hook {
    Build,
    Initialize,
    Start,
    Pause,
    Resume,
    Stop,
    Dispose,
    Update,
}

/// The next outcome of a scripted call.
#[derive(Clone, Debug)]
pub enum Outcome {
    Succeed,
    /// Fails in a way that can pass on a retry.
    FailRetryable,
    /// Fails so that it is not retried.
    FailTerminal,
    /// Waits until the test releases the gate, then succeeds.
    Hold(Gate),
}

/// How a live object answers an update of its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UpdateAnswer {
    /// It has no opinion: its kind needs a new object for the change.
    #[default]
    NewObject,
    /// It takes the update in place.
    InPlace,
    /// It says it takes the update in place, then refuses it.
    Refuse,
}

/// One recorded call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub component: String,
    pub hook: Hook,
    /// The object the call was made on, numbered from 1 in build order.
    pub object: u64,
    /// For `Dispose`: why and what it does with the component's state.
    pub dispose: Option<(DisposeReason, StateIntent)>,
}

/// A gate a held call waits at until the test releases it.
#[derive(Clone, Debug)]
pub struct Gate {
    entered: watch::Sender<bool>,
    released: watch::Sender<bool>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            entered: watch::channel(false).0,
            released: watch::channel(false).0,
        }
    }
}

impl Gate {
    /// Waits until a call has reached the gate.
    pub async fn entered(&self) {
        let mut entered = self.entered.subscribe();
        tokio::time::timeout(WAIT, entered.wait_for(|entered| *entered))
            .await
            .expect("a call reached the gate in time")
            .expect("the gate is open");
    }

    /// Lets every call that waits at the gate, and every later one, go on.
    pub fn release(&self) {
        self.released.send_replace(true);
    }

    async fn pass(&self) {
        self.entered.send_replace(true);
        let mut released = self.released.subscribe();
        let _ = released.wait_for(|released| *released).await;
    }
}

/// How long the helpers wait for an expected state.
pub const WAIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    outcomes: HashMap<(String, Hook), VecDeque<Outcome>>,
    updates: HashMap<String, UpdateAnswer>,
    calls: Vec<Call>,
    objects: u64,
}

/// The one script every scripted component of an instance reads.
#[derive(Clone, Default)]
pub struct Script {
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

impl Script {
    /// The next call of `hook` on `component` has `outcome`; later calls
    /// take the outcomes queued after it, then succeed.
    pub fn next(&self, component: &str, hook: Hook, outcome: Outcome) {
        self.lock()
            .outcomes
            .entry((component.to_owned(), hook))
            .or_default()
            .push_back(outcome);
    }

    /// The next call of `hook` on `component` waits at the returned gate.
    pub fn hold(&self, component: &str, hook: Hook) -> Gate {
        let gate = Gate::default();
        self.next(component, hook, Outcome::Hold(gate.clone()));
        gate
    }

    /// Withdraws the outcomes queued for `hook` on `component`.
    pub fn clear(&self, component: &str, hook: Hook) {
        self.lock().outcomes.remove(&(component.to_owned(), hook));
    }

    /// How the live object of `component` answers an update from now on.
    pub fn update(&self, component: &str, answer: UpdateAnswer) {
        self.lock().updates.insert(component.to_owned(), answer);
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    /// The calls made on `component`, in order.
    pub fn calls_of(&self, component: &str) -> Vec<Call> {
        self.lock()
            .calls
            .iter()
            .filter(|call| call.component == component)
            .cloned()
            .collect()
    }

    /// The hooks called on `component`, in order, with their objects.
    pub fn hooks_of(&self, component: &str) -> Vec<(Hook, u64)> {
        self.calls_of(component)
            .into_iter()
            .map(|call| (call.hook, call.object))
            .collect()
    }

    /// How many times `hook` was called on `component`.
    pub fn count(&self, component: &str, hook: Hook) -> usize {
        self.calls_of(component)
            .iter()
            .filter(|call| call.hook == hook)
            .count()
    }

    /// The objects built for `component`, in build order.
    pub fn objects_of(&self, component: &str) -> Vec<u64> {
        self.calls_of(component)
            .iter()
            .filter(|call| call.hook == Hook::Build)
            .map(|call| call.object)
            .collect()
    }

    /// The call count; calls after it are [`Self::calls_since`] it.
    pub fn mark(&self) -> usize {
        self.lock().calls.len()
    }

    /// The calls made after `mark`.
    pub fn calls_since(&self, mark: usize) -> Vec<Call> {
        self.lock().calls.get(mark..).unwrap_or_default().to_vec()
    }

    /// Waits until the recorded calls satisfy `done`.
    pub async fn wait_for(&self, what: &str, done: impl Fn(&[Call]) -> bool) {
        let waited = tokio::time::timeout(WAIT, async {
            loop {
                let changed = self.changed.notified();
                if done(&self.lock().calls) {
                    return;
                }
                changed.await;
            }
        })
        .await;
        if waited.is_err() {
            panic!("timed out waiting for {what}; calls: {:#?}", self.calls());
        }
    }

    /// Waits until `hook` has been called on `component` at least `times`.
    pub async fn wait_count(&self, component: &str, hook: Hook, times: usize) {
        self.wait_for(&format!("{times} {hook:?} of {component}"), |calls| {
            calls
                .iter()
                .filter(|call| call.component == component && call.hook == hook)
                .count()
                >= times
        })
        .await;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("script")
    }

    fn new_object(&self) -> u64 {
        let mut state = self.lock();
        state.objects += 1;
        state.objects
    }

    fn answer(&self, component: &str) -> UpdateAnswer {
        self.lock()
            .updates
            .get(component)
            .copied()
            .unwrap_or_default()
    }

    /// Records the call and plays its outcome.
    async fn play(
        &self,
        component: &str,
        hook: Hook,
        object: u64,
        dispose: Option<(DisposeReason, StateIntent)>,
    ) -> anyhow::Result<()> {
        let outcome = {
            let mut state = self.lock();
            state.calls.push(Call {
                component: component.to_owned(),
                hook,
                object,
                dispose,
            });
            state
                .outcomes
                .get_mut(&(component.to_owned(), hook))
                .and_then(VecDeque::pop_front)
                .unwrap_or(Outcome::Succeed)
        };
        self.changed.notify_waiters();
        match outcome {
            Outcome::Succeed => Ok(()),
            Outcome::FailRetryable => Err(LifecycleError::retryable(anyhow::anyhow!(
                "scripted retryable failure of {hook:?} on {component}"
            ))
            .into()),
            Outcome::FailTerminal => Err(LifecycleError::terminal(anyhow::anyhow!(
                "scripted terminal failure of {hook:?} on {component}"
            ))
            .into()),
            Outcome::Hold(gate) => {
                gate.pass().await;
                Ok(())
            }
        }
    }

    /// A factory registry with the standard kinds and the three scripted
    /// kinds, all reading this script.
    pub fn factories(&self) -> FactoryRegistry {
        self.added_to(FactoryRegistry::standard())
    }

    /// `factories` with the scripted kinds added, for an instance that
    /// also has plugins' kinds.
    pub fn added_to(&self, mut factories: FactoryRegistry) -> FactoryRegistry {
        for role in [ComponentRole::Source, ComponentRole::ContinuousModel, ComponentRole::Reaction]
        {
            factories
                .register(Arc::new(ScriptedFactory::new(role, self.clone())))
                .expect("a scripted kind");
        }
        factories
            .register(Arc::new(ScriptedFactory::keeper(self.clone())))
            .expect("a scripted kind");
        for factory in [
            ScriptedFactory::secret(self.clone()),
            ScriptedFactory::requiring(self.clone(), SECRETS_REACTION, Capability::Secrets),
            ScriptedFactory::requiring(self.clone(), SIGNED_REACTION, Capability::Identity),
        ] {
            factories
                .register(Arc::new(factory))
                .expect("a scripted kind");
        }
        factories
    }

    /// A builder of an instance seeded from the definition `yaml`, with the
    /// scripted kinds, on the default memory configuration store.
    pub fn builder(&self, yaml: &str) -> drasi_lib::DrasiLibBuilder {
        DrasiLib::builder()
            .with_component_factories(self.factories())
            .with_definition_yaml(yaml)
    }
}

fn port(name: &str) -> PortId {
    PortId::try_new(name).expect("port")
}

/// Builds scripted components of one role.
struct ScriptedFactory {
    descriptor: FactoryDescriptor,
    script: Script,
    /// What its kind, and each instance, requires of its scope.
    requires: Vec<Capability>,
}

impl ScriptedFactory {
    fn new(role: ComponentRole, script: Script) -> Self {
        let kind = match role {
            ComponentRole::Source => SOURCE,
            ComponentRole::ContinuousModel => MODEL,
            _ => REACTION,
        };
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(kind, "1").expect("kind"),
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("setting"),
                        ConfigurationField {
                            value_type: ConfigurationType::Json,
                            required: false,
                            secret: false,
                            constraint: None,
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            script,
            requires: Vec::new(),
        }
    }

    /// The reaction of [`SECRET_REACTION`].
    fn secret(script: Script) -> Self {
        let mut factory = Self::new(ComponentRole::Reaction, script);
        factory.descriptor.implementation =
            ImplementationIdentity::try_new(SECRET_REACTION, "1").expect("kind");
        factory.descriptor.configuration.fields.insert(
            Arc::from("password"),
            ConfigurationField {
                value_type: ConfigurationType::String,
                required: false,
                secret: true,
                constraint: None,
            },
        );
        factory
    }

    /// The reaction of `kind`, which requires `capability` of its scope and
    /// has an optional `identity` slot.
    fn requiring(script: Script, kind: &str, capability: Capability) -> Self {
        let mut factory = Self::new(ComponentRole::Reaction, script);
        factory.descriptor.implementation =
            ImplementationIdentity::try_new(kind, "1").expect("kind");
        factory.descriptor.dependencies = BTreeMap::from([(
            Arc::from("identity"),
            ResourceRequirement {
                purpose: ResourcePurpose::Identity,
                minimum: 0,
                maximum: Some(1),
                concrete_type: None,
            },
        )]);
        factory.requires = vec![capability];
        factory
    }

    /// What each instance claims.
    fn claims(&self) -> InstanceClaims {
        self.requires
            .iter()
            .fold(InstanceClaims::new(), |claims, capability| {
                claims.requiring(Claim::component(*capability))
            })
    }

    /// The continuous model of [`KEEPER`].
    fn keeper(script: Script) -> Self {
        let mut factory = Self::new(ComponentRole::ContinuousModel, script);
        factory.descriptor.implementation =
            ImplementationIdentity::try_new(KEEPER, "1").expect("kind");
        let optional = |purpose| ResourceRequirement {
            purpose,
            minimum: 0,
            maximum: Some(1),
            concrete_type: None,
        };
        factory.descriptor.dependencies = BTreeMap::from([
            (Arc::from("state"), optional(ResourcePurpose::StateStore)),
            (Arc::from("identity"), optional(ResourcePurpose::Identity)),
        ]);
        factory
    }

    fn ports(&self) -> Vec<(&'static str, PortDirection)> {
        match self.descriptor.role {
            ComponentRole::Source => vec![("out", PortDirection::Output)],
            ComponentRole::ContinuousModel => {
                vec![("in", PortDirection::Input), ("out", PortDirection::Output)]
            }
            _ => vec![("in", PortDirection::Input)],
        }
    }
}

#[async_trait]
impl ComponentFactory for ScriptedFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn primary_ports(&self) -> PortPrimaries {
        let has = |direction| {
            self.ports()
                .into_iter()
                .find(|(_, each)| *each == direction)
                .map(|(name, _)| port(name))
        };
        PortPrimaries::new(has(PortDirection::Input), has(PortDirection::Output))
    }

    /// The settings are live settings: no state or runtime fingerprint
    /// changes with them, so the live object is asked for the plan.
    fn declare(&self, _context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::undeclared()
            .with_claims(self.claims())
            .with_fingerprints(Fingerprints::of(
                1,
                &serde_json::Value::Null,
                &serde_json::Value::Null,
            )))
    }

    fn kind_capabilities(&self) -> KindCapabilities {
        self.requires
            .iter()
            .fold(KindCapabilities::new(), |kind, capability| {
                kind.with_requires(Claim::component(*capability))
            })
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(serde_json::Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            ConfigurationValue::Literal(serde_json::Value::Null) => BTreeMap::new(),
            other => anyhow::bail!("a scripted configuration is an object, not {other:?}"),
        };
        let ports = self
            .ports()
            .into_iter()
            .map(|(name, direction)| {
                PortDescriptor::new(
                    port(name),
                    direction,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )
            })
            .collect();
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, ports)?,
            role: self.descriptor.role,
            completion: (self.descriptor.role == ComponentRole::Reaction)
                .then_some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let name = context.component_name().to_string();
        let object = self.script.new_object();
        if let Err(error) = self.script.play(&name, Hook::Build, object, None).await {
            let retryable = failure_kind(&error).is_some_and(|kind| kind.is_retryable());
            return Err(if retryable {
                ComponentCreationError::retryable(error)
            } else {
                ComponentCreationError::terminal(error)
            });
        }
        let actor = Actor {
            descriptor: context.specification.descriptor.clone(),
            name,
            object,
            script: self.script.clone(),
            claims: self.claims(),
        };
        Ok(match self.descriptor.role {
            ComponentRole::Source => ConstructedComponent::source(Box::new(actor)),
            ComponentRole::ContinuousModel => {
                ConstructedComponent::continuous_model(Box::new(actor))
            }
            _ => ConstructedComponent::reaction(Box::new(actor)),
        })
    }
}

/// One scripted object.
struct Actor {
    descriptor: ComponentDescriptor,
    name: String,
    object: u64,
    script: Script,
    claims: InstanceClaims,
}

impl Actor {
    async fn play(&self, hook: Hook) -> anyhow::Result<()> {
        self.script.play(&self.name, hook, self.object, None).await
    }
}

#[async_trait]
impl Component for Actor {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn claims(&self) -> InstanceClaims {
        self.claims.clone()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        Some(self)
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        Some(self)
    }
    async fn initialize(&mut self, _: &InitializeContext) -> anyhow::Result<()> {
        self.play(Hook::Initialize).await
    }
    async fn start(&mut self, _: &StartContext) -> anyhow::Result<()> {
        self.play(Hook::Start).await
    }
    async fn pause(&mut self, _: &PauseContext) -> anyhow::Result<()> {
        self.play(Hook::Pause).await
    }
    async fn resume(&mut self, _: &ResumeContext) -> anyhow::Result<()> {
        self.play(Hook::Resume).await
    }
    async fn stop(&mut self, _: &StopContext) -> anyhow::Result<()> {
        self.play(Hook::Stop).await
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.script
            .play(
                &self.name,
                Hook::Dispose,
                self.object,
                Some((context.reason(), context.intent())),
            )
            .await
    }
}

#[async_trait]
impl ComponentManagement for Actor {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(assess(&self.script, &self.name, current, proposed))
    }
    fn live_assessor(&self) -> Option<Arc<dyn LiveAssessor>> {
        Some(Arc::new(Assessor {
            script: self.script.clone(),
            name: self.name.clone(),
        }))
    }
    async fn apply(
        &mut self,
        _apply: &ApplyContext,
        _context: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        self.play(Hook::Update).await.map_err(ApplyError::Failed)?;
        match self.script.answer(&self.name) {
            UpdateAnswer::Refuse => Err(ApplyError::refused(format!(
                "scripted refusal of the update of {}",
                self.name
            ))),
            _ => Ok(()),
        }
    }
}

/// The live object's answer, as the script says.
fn assess(
    script: &Script,
    name: &str,
    _current: &ComponentSpecification,
    _proposed: &ComponentSpecification,
) -> Option<Assessment> {
    match script.answer(name) {
        UpdateAnswer::NewObject => None,
        UpdateAnswer::InPlace | UpdateAnswer::Refuse => Some(Assessment::supported(
            UpdateBoundary::Pause,
            ComponentUpdateData::Preserve,
        )),
    }
}

struct Assessor {
    script: Script,
    name: String,
}

impl LiveAssessor for Assessor {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<LiveAnswer> {
        Ok(LiveAnswer::Assessed(assess(
            &self.script,
            &self.name,
            current,
            proposed,
        )))
    }
}

#[async_trait]
impl Source for Actor {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

#[async_trait]
impl ContinuousModel for Actor {
    async fn transform(&mut self, _input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl Reaction for Actor {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A component's state and message through DrasiLib's public inspection,
/// whatever its role: the cause of its failure, else what it waits for;
/// `None` when the instance has no component of that name.
pub async fn status(
    core: &DrasiLib,
    name: &str,
) -> Option<(drasi_lib::graph::LifecycleState, Option<String>)> {
    let info = core.component(name).await.ok()?;
    let message = info.failure.map(|failure| failure.cause).or_else(|| {
        (!info.waiting_for.is_empty()).then(|| {
            format!(
                "Waiting for {}",
                info.waiting_for
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    });
    Some((info.state, message))
}

/// Waits until the component `name` is in the state `expected`, and
/// returns its message.
pub async fn wait_status(
    core: &DrasiLib,
    name: &str,
    expected: drasi_lib::graph::LifecycleState,
) -> Option<String> {
    let mut last = None;
    let waited = tokio::time::timeout(WAIT, async {
        loop {
            let now = status(core, name).await;
            if let Some((status, message)) = &now {
                if *status == expected {
                    return message.clone();
                }
            }
            last = now;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    match waited {
        Ok(message) => message,
        Err(_) => panic!("{name} did not reach {expected:?}; last {last:?}"),
    }
}
