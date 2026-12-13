// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Environment and parameter references: evaluating one for a run, and
//! resolving every reference site of a stored desired state (3.10, 3.11).
//!
//! A secret, and an environment reference inside a `config` block, is
//! stored as a [`crate::graph::ConfigurationValue`] reference and resolved
//! when its component is built. Every other environment or parameter
//! reference is kept in the configuration record as a [`ReferenceSite`]; the
//! desired state holds the value it last resolved to, and [`resolve`] fills
//! each site again with the values of this run.

use std::{
    collections::BTreeMap,
    num::{NonZeroU64, NonZeroUsize},
    sync::Arc,
};

use drasi_contracts::definition::{self as d, ParameterDefinition, REFERENCE_WORDS};
use drasi_contracts::resources::{QosRecovery, QosRetention};
use drasi_core_types::interface::FailureMode;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{
    ConnectionSetting, DesiredInstance, ReferenceAddress, ReferenceSite, ResourceOrigin,
    ResourceSetting,
};
use crate::definition::{DefinitionError, DefinitionIssue};
use crate::graph::{self as g, ConfigurationValue};

/// What references resolve against in one run: the declared parameters and
/// the values the host gives for them. Environment variables are read from
/// the process.
#[derive(Clone, Copy)]
pub(crate) struct Run<'a> {
    pub(crate) declarations: &'a BTreeMap<String, ParameterDefinition>,
    pub(crate) parameters: &'a BTreeMap<String, Value>,
}

impl Run<'_> {
    /// A problem for each given value of a parameter that is not declared.
    pub(crate) fn undeclared(&self) -> Vec<DefinitionIssue> {
        self.parameters
            .keys()
            .filter(|name| !self.declarations.contains_key(*name))
            .map(|name| {
                DefinitionIssue::new(
                    format!("parameters.{name}"),
                    "a value was given for a parameter the configuration does not declare",
                )
            })
            .collect()
    }

    /// The value of parameter `name`: the one given for this run, else the
    /// environment variable its declaration names, converted to the type of
    /// its default, else its default.
    pub(crate) fn parameter(&self, name: &str) -> Result<Value, String> {
        let declaration = self
            .declarations
            .get(name)
            .ok_or_else(|| format!("parameter {name} is not declared under parameters"))?;
        if let Some(value) = self.parameters.get(name) {
            return Ok(value.clone());
        }
        if let Some(text) = declaration.env.as_deref().and_then(variable) {
            return Ok(typed_like(text, declaration.default.as_ref()));
        }
        declaration.default.clone().ok_or_else(|| match &declaration.env {
            Some(env) => format!(
                "parameter {name} has no value: none is given for this run, the environment variable {env} is unset and it has no default"
            ),
            None => format!(
                "parameter {name} has no value: none is given for this run and it has no default"
            ),
        })
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Environment text converted to the type of a parameter's default.
fn typed_like(text: String, default: Option<&Value>) -> Value {
    match default {
        Some(Value::Bool(_)) => text
            .trim()
            .parse::<bool>()
            .map(Value::Bool)
            .unwrap_or(Value::String(text)),
        Some(Value::Number(_)) => serde_json::from_str::<serde_json::Number>(text.trim())
            .map(Value::Number)
            .unwrap_or(Value::String(text)),
        _ => Value::String(text),
    }
}

/// One part of a string that may hold references.
pub(crate) enum Piece<'t> {
    /// Literal text.
    Text(&'t str),
    /// `$${`, which writes a literal `${`.
    Escape,
    /// `${<word><body>}`.
    Reference { word: &'static str, body: &'t str },
}

impl Piece<'_> {
    fn written(&self) -> String {
        match self {
            Self::Text(text) => (*text).to_owned(),
            Self::Escape => "$${".to_owned(),
            Self::Reference { word, body } => format!("${{{word}{body}}}"),
        }
    }
}

/// The parts of `text`. `${` starts a reference only before one of the
/// reference words; any other `${` is literal text.
pub(crate) fn scan(text: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(word) = REFERENCE_WORDS
            .iter()
            .find(|word| after.starts_with(**word))
        else {
            pieces.push(Piece::Text(&rest[..start + 2]));
            rest = after;
            continue;
        };
        if rest[..start].ends_with('$') {
            pieces.push(Piece::Text(&rest[..start - 1]));
            pieces.push(Piece::Escape);
            rest = after;
            continue;
        }
        let Some(end) = after.find('}') else {
            return Err(format!("unterminated reference in \"{text}\""));
        };
        pieces.push(Piece::Text(&rest[..start]));
        pieces.push(Piece::Reference {
            word,
            body: &after[word.len()..end],
        });
        rest = &after[end + 1..];
    }
    pieces.push(Piece::Text(rest));
    pieces.retain(|piece| !matches!(piece, Piece::Text("")));
    Ok(pieces)
}

/// The value of `expression` in this run: a whole `${env:...}` is the
/// variable's text, a whole `${param:...}` the parameter's value, and a
/// string with parameter references in it the string they fill.
pub(crate) fn evaluate(expression: &str, run: &Run<'_>) -> Result<Value, String> {
    let pieces = scan(expression)?;
    if let [Piece::Reference { word, body }] = pieces.as_slice() {
        return reference(word, body, run);
    }
    let mut text = String::new();
    for piece in &pieces {
        match piece {
            Piece::Text(literal) => text.push_str(literal),
            Piece::Escape => text.push_str("${"),
            Piece::Reference {
                word: "param:",
                body,
            } => text.push_str(&as_text(run.parameter(body)?, body)?),
            Piece::Reference { .. } => {
                return Err(format!(
                    "only a parameter reference may be part of a longer string; write `{}` as the whole value",
                    piece.written()
                ))
            }
        }
    }
    Ok(Value::String(text))
}

/// `text` with its parameter references filled and everything else as
/// written, for a nested value whose other references the component that
/// reads it resolves.
pub(crate) fn fill_parameters(text: &str, run: &Run<'_>) -> Result<Value, String> {
    let pieces = scan(text)?;
    if let [Piece::Reference {
        word: "param:",
        body,
    }] = pieces.as_slice()
    {
        return run.parameter(body);
    }
    let mut filled = String::new();
    for piece in &pieces {
        match piece {
            Piece::Reference {
                word: "param:",
                body,
            } => filled.push_str(&as_text(run.parameter(body)?, body)?),
            other => filled.push_str(&other.written()),
        }
    }
    Ok(Value::String(filled))
}

/// `expression` with the references `selected` picks replaced by their
/// values in this run, or None when it picks none. A whole reference becomes
/// its value; in a longer string each picked parameter becomes its text and
/// everything else stays as written.
pub(crate) fn make_permanent(
    expression: &str,
    run: &Run<'_>,
    mut selected: impl FnMut(&str, &str) -> bool,
) -> Result<Option<Value>, String> {
    let pieces = scan(expression)?;
    if !pieces.iter().any(
        |piece| matches!(piece, Piece::Reference { word, body } if selected(word, env_name(word, body))),
    ) {
        return Ok(None);
    }
    if let [Piece::Reference { word, body }] = pieces.as_slice() {
        return reference(word, body, run).map(Some);
    }
    let mut text = String::new();
    for piece in &pieces {
        match piece {
            Piece::Reference {
                word: "param:",
                body,
            } if selected("param:", body) => text.push_str(&as_text(run.parameter(body)?, body)?),
            other => text.push_str(&other.written()),
        }
    }
    Ok(Some(Value::String(text)))
}

/// The variable or parameter a reference names: `NAME` of
/// `${env:NAME:-default}`, else its body.
fn env_name<'b>(word: &str, body: &'b str) -> &'b str {
    match (word, body.split_once(":-")) {
        ("env:", Some((name, _))) => name,
        _ => body,
    }
}

/// The parameters `text` references.
pub(crate) fn parameters_of(text: &str) -> Vec<String> {
    scan(text)
        .map(|pieces| {
            pieces
                .into_iter()
                .filter_map(|piece| match piece {
                    Piece::Reference {
                        word: "param:",
                        body,
                    } => Some(body.to_owned()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `text` holds a parameter reference.
pub(crate) fn has_parameter(text: &str) -> bool {
    scan(text).is_ok_and(|pieces| {
        pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Reference { word: "param:", .. }))
    })
}

fn as_text(value: Value, name: &str) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(format!(
            "parameter {name} is a map or list and cannot be part of a longer string"
        )),
    }
}

fn reference(word: &str, body: &str, run: &Run<'_>) -> Result<Value, String> {
    match word {
        "env:" => {
            let (name, default) = match body.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (body, None),
            };
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err(format!("`${{env:{body}}}` names no environment variable"));
            }
            match (variable(name), default) {
                (Some(text), _) => Ok(Value::String(text)),
                (None, Some(default)) => Ok(Value::String(default.to_owned())),
                (None, None) => Err(format!("the environment variable {name} is unset")),
            }
        }
        "param:" => run.parameter(body),
        "definition:" => Err(format!(
            "`${{definition:{body}}}` is filled only when a definition is read from a file"
        )),
        _ => Err(format!(
            "`${{{word}{body}}}` is allowed only inside a `config` block"
        )),
    }
}

/// A resolved value as the authored type of a setting. A string is also
/// read as JSON, so that environment text fills a number or a boolean.
pub(crate) fn convert<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    let direct = serde_json::from_value::<T>(value.clone());
    let error = match direct {
        Ok(converted) => return Ok(converted),
        Err(error) => error,
    };
    if let Value::String(text) = value {
        if let Ok(parsed) = serde_json::from_str::<Value>(text.trim()) {
            if let Ok(converted) = serde_json::from_value::<T>(parsed) {
                return Ok(converted);
            }
        }
    }
    Err(format!(
        "resolves to {value}, which the setting does not take: {error}"
    ))
}

/// A resolved value as text, for a string setting.
pub(crate) fn text(value: Value) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        other => Err(format!("resolves to {other}, which is not text")),
    }
}

/// A resolved string converted to the JSON type a plugin's schema expects.
pub(crate) fn coerce(value: Value, json_type: Option<&str>) -> Value {
    let Value::String(text) = &value else {
        return value;
    };
    let parsed = match json_type {
        Some("integer") => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| text.trim().parse::<u64>().map(Value::from))
            .ok(),
        Some("number") => text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        Some("boolean") => text.trim().parse::<bool>().ok().map(Value::from),
        _ => None,
    };
    parsed.unwrap_or(value)
}

/// A count or capacity: at least 1.
pub(crate) fn positive(value: &Value) -> Result<NonZeroUsize, String> {
    let count: u64 = convert(value)?;
    usize::try_from(count)
        .ok()
        .and_then(NonZeroUsize::new)
        .ok_or_else(|| format!("resolves to {count}; it is at least 1"))
}

pub(crate) fn failure_mode(scope: d::FailureScope) -> FailureMode {
    match scope {
        d::FailureScope::ProcessRestart => FailureMode::ProcessRestart,
        d::FailureScope::PowerLoss => FailureMode::PowerLoss,
        d::FailureScope::StorageLoss => FailureMode::StorageLoss,
    }
}

pub(crate) fn qos_retention(retention: d::Retention) -> QosRetention {
    match retention {
        d::Retention::Backpressure => QosRetention::Backpressure,
        d::Retention::PruneOldest => QosRetention::PruneOldest,
    }
}

pub(crate) fn retention_policy(retention: d::Retention) -> g::RetentionPolicy {
    match retention {
        d::Retention::Backpressure => g::RetentionPolicy::Backpressure,
        d::Retention::PruneOldest => g::RetentionPolicy::PruneOldest,
    }
}

pub(crate) fn gap_policy(policy: d::GapPolicy) -> g::ReplayGapPolicy {
    match policy {
        d::GapPolicy::Strict => g::ReplayGapPolicy::Strict,
        d::GapPolicy::SkipWithNotification => g::ReplayGapPolicy::SkipWithNotification,
    }
}

pub(crate) fn lag_policy(policy: d::LagPolicy) -> g::BroadcastLagPolicy {
    match policy {
        d::LagPolicy::Report => g::BroadcastLagPolicy::Report,
        d::LagPolicy::SkipWithNotification => g::BroadcastLagPolicy::SkipWithNotification,
    }
}

pub(crate) fn subscription_start(start: &d::SubscriptionStart) -> g::SubscriptionStart {
    match start {
        d::SubscriptionStart::Named(d::SubscriptionStartName::Earliest) => {
            g::SubscriptionStart::Earliest
        }
        d::SubscriptionStart::Named(d::SubscriptionStartName::Latest) => {
            g::SubscriptionStart::Latest
        }
        d::SubscriptionStart::After(after) => g::SubscriptionStart::After(after.after),
    }
}

pub(crate) fn activation(activation: d::Activation) -> g::ActivationCoupling {
    match activation {
        d::Activation::Independent => g::ActivationCoupling::Independent,
        d::Activation::RequiresRunning => g::ActivationCoupling::RequiresRunning,
    }
}

/// The stored state transfer, once a temporary file's limit is resolved; the
/// limit is at least 1.
pub(crate) fn state_transfer(transfer: &d::StateTransfer) -> Result<g::StateTransfer, String> {
    match transfer {
        d::StateTransfer::Named(d::StateTransferName::Stream) => Ok(g::StateTransfer::Stream),
        d::StateTransfer::TemporaryFile(file) => file
            .temporary_file
            .max_file_bytes
            .value()
            .copied()
            .and_then(NonZeroU64::new)
            .map(|max_file_bytes| g::StateTransfer::TemporaryFile { max_file_bytes })
            .ok_or_else(|| "maxFileBytes is at least 1".to_owned()),
    }
}

/// A stored desired state with every reference site filled with the values
/// of one run.
pub(crate) struct Resolution {
    /// The desired state to run with.
    pub(crate) desired: DesiredInstance,
    /// The sites whose value differs from the stored one.
    pub(crate) changed: Vec<ReferenceSite>,
}

/// Resolves every reference site of `stored` with the values of this run:
/// `parameters` given by the host and the process environment.
///
/// Each problem is reported at the field the reference was written in:
/// an unset environment variable without a default, an undeclared parameter
/// or one without a value, a value the setting does not take, and two
/// references that fill one setting with different values. The authored
/// `instance`, `defaults` and component settings the record keeps as written
/// are checked the same way.
pub(crate) fn resolve(
    stored: &DesiredInstance,
    parameters: &BTreeMap<String, Value>,
) -> Result<Resolution, DefinitionError> {
    let run = Run {
        declarations: &stored.parameters,
        parameters,
    };
    let mut issues = run.undeclared();
    let mut desired = stored.clone();
    let mut changed = Vec::new();
    let mut filled: BTreeMap<String, (Value, &ReferenceSite)> = BTreeMap::new();
    for site in &stored.configuration.references {
        let problem = |message: String| {
            DefinitionIssue::new(
                site.location(&stored.topology),
                format!("`{}`: {message}", site.expression),
            )
        };
        let value = match evaluate(&site.expression, &run) {
            Ok(value) => value,
            Err(message) => {
                issues.push(problem(message));
                continue;
            }
        };
        let key = serde_json::to_string(&site.address).unwrap_or_default();
        if let Some((first, other)) = filled.get(&key) {
            if *first != value {
                issues.push(problem(format!(
                    "resolves to {value}, and `{}` (`{}`) to {first}; they fill one setting, so they must be equal",
                    other.location(&stored.topology),
                    other.expression
                )));
            }
            continue;
        }
        match apply(&mut desired, &site.address, &value) {
            Ok(true) => changed.push(site.clone()),
            Ok(false) => {}
            Err(message) => issues.push(problem(message)),
        }
        filled.insert(key, (value, site));
    }
    crate::definition::check_stored_settings(stored, &run, &mut issues);
    if issues.is_empty() {
        Ok(Resolution { desired, changed })
    } else {
        Err(DefinitionError { issues })
    }
}

/// `stored` with each reference site filled with the values of this run,
/// where it resolves; a site that does not resolve keeps the value it last
/// resolved to. Unlike [`resolve`] it checks nothing: it puts two desired
/// states on the values of one run before they are compared.
pub(crate) fn refresh(
    stored: &DesiredInstance,
    parameters: &BTreeMap<String, Value>,
) -> DesiredInstance {
    let run = Run {
        declarations: &stored.parameters,
        parameters,
    };
    let mut desired = stored.clone();
    for site in &stored.configuration.references {
        if let Ok(value) = evaluate(&site.expression, &run) {
            apply(&mut desired, &site.address, &value).ok();
        }
    }
    desired
}

/// Refuses a site that names an undeclared parameter or a provider the
/// desired state does not declare.
pub(crate) fn validate(desired: &DesiredInstance) -> anyhow::Result<()> {
    for site in &desired.configuration.references {
        for piece in scan(&site.expression).map_err(anyhow::Error::msg)? {
            if let Piece::Reference {
                word: "param:",
                body,
            } = piece
            {
                anyhow::ensure!(
                    desired.parameters.contains_key(body),
                    "the reference of {} names undeclared parameter {body}",
                    site.location(&desired.topology)
                );
            }
        }
        if let ReferenceAddress::Provider { section, name, .. } = &site.address {
            anyhow::ensure!(
                desired
                    .providers
                    .iter()
                    .any(|provider| provider.section == *section && &provider.name == name),
                "the reference of {} names undeclared {} entry {name}",
                site.location(&desired.topology),
                section.key()
            );
        }
    }
    Ok(())
}

/// Stores `value` at `address`; returns whether the stored value changed.
fn apply(
    desired: &mut DesiredInstance,
    address: &ReferenceAddress,
    value: &Value,
) -> Result<bool, String> {
    match address {
        ReferenceAddress::Connection { edge, setting } => {
            let relationship = desired
                .topology
                .relationships
                .iter_mut()
                .find(|relationship| &relationship.definition == edge)
                .ok_or("the connection is not in the desired state")?;
            connection(*setting, relationship, value)
        }
        ReferenceAddress::Resource { resource, setting } => {
            let entry = desired
                .topology
                .resource_configurations
                .get_mut(resource)
                .ok_or_else(|| format!("resource {resource} has no entry"))?;
            resource_entry(*setting, entry, value)
        }
        ReferenceAddress::Configuration {
            component,
            pointer,
            json_type,
        } => {
            let value = coerce(value.clone(), json_type.as_deref());
            let specification = desired
                .topology
                .components
                .iter_mut()
                .find(|node| node.descriptor.id() == component)
                .and_then(|node| match &mut node.construction {
                    g::ComponentConstruction::Factory(specification) => Some(specification),
                    g::ComponentConstruction::External { .. } => None,
                })
                .ok_or_else(|| format!("component {component} has no factory configuration"))?;
            place(&mut specification.configuration, pointer, value)
        }
        ReferenceAddress::Provider {
            section,
            name,
            pointer,
            json_type,
        } => {
            let value = coerce(value.clone(), json_type.as_deref());
            let provider = desired
                .providers
                .iter_mut()
                .find(|provider| provider.section == *section && &provider.name == name)
                .and_then(|provider| provider.config.as_mut())
                .ok_or_else(|| format!("{} has no configured entry {name}", section.key()))?;
            let mut changed = place(provider, pointer, value.clone())?;
            let resources: Vec<_> = desired
                .configuration
                .resource_origins
                .iter()
                .filter(|(_, origin)| {
                    matches!(origin, ResourceOrigin::Provider { section: s, name: n } if s == section && n == name)
                })
                .map(|(resource, _)| resource.clone())
                .collect();
            for resource in resources {
                match desired.topology.resource_configurations.get_mut(&resource) {
                    // A memory store's one setting is in its entry itself.
                    Some(g::ResourceEntry::MemoryIndexes { enable_archive })
                        if pointer == "/enableArchive" =>
                    {
                        changed |= set(enable_archive, convert(&value)?)?;
                    }
                    Some(entry) => {
                        if let Some(selector) = selector(entry) {
                            changed |= place(&mut selector.configuration, pointer, value.clone())?;
                        }
                    }
                    None => {}
                }
            }
            Ok(changed)
        }
    }
}

fn selector(
    entry: &mut g::ResourceEntry,
) -> Option<&mut drasi_contracts::resources::ProviderSelector> {
    use drasi_contracts::resources::ProviderReference;
    match entry {
        g::ResourceEntry::SecretStore {
            provider: ProviderReference::Factory(selector),
        }
        | g::ResourceEntry::Identity {
            provider: ProviderReference::Factory(selector),
            ..
        }
        | g::ResourceEntry::Indexes {
            provider: ProviderReference::Factory(selector),
            ..
        } => Some(selector),
        _ => None,
    }
}

fn set<T: PartialEq>(slot: &mut T, value: T) -> Result<bool, String> {
    let changed = *slot != value;
    *slot = value;
    Ok(changed)
}

fn connection(
    setting: ConnectionSetting,
    relationship: &mut g::DesiredRelationship,
    value: &Value,
) -> Result<bool, String> {
    use g::DesiredPipe as P;
    use ConnectionSetting as S;
    let none = |what: &str| Err(format!("the connection's pipe has no {what}"));
    let policy = &mut relationship.policy;
    match setting {
        S::Capacity => {
            let capacity = positive(value)?;
            match &mut relationship.pipe {
                P::Bounded { capacity: slot } | P::Broadcast { capacity: slot, .. } => {
                    set(slot, capacity.get())
                }
                P::ByteBounded(config) => set(&mut config.capacity, capacity.get()),
                P::Retained(config) => set(&mut config.capacity, capacity),
                P::Qos(config) => set(&mut config.definition.capacity, capacity),
                _ => none("capacity"),
            }
        }
        S::MaxBytes => match &mut relationship.pipe {
            P::ByteBounded(config) => set(&mut config.max_bytes, positive(value)?.get()),
            _ => none("size limit"),
        },
        S::LagPolicy => match &mut relationship.pipe {
            P::Broadcast { lag_policy, .. } => set(lag_policy, self::lag_policy(convert(value)?)),
            _ => none("lag policy"),
        },
        S::Retention => {
            let retention = retention_policy(convert(value)?);
            match &mut relationship.pipe {
                P::Retained(config) => set(&mut config.retention, retention),
                P::Qos(config) => set(&mut config.definition.retention, retention),
                _ => none("retention"),
            }
        }
        S::GapPolicy => {
            let policy = gap_policy(convert(value)?);
            match &mut relationship.pipe {
                P::Retained(config) => set(&mut config.gap_policy, policy),
                P::Qos(config) => set(&mut config.gap_policy, policy),
                _ => none("gap policy"),
            }
        }
        S::Subscriber => match &mut relationship.pipe {
            P::Qos(config) => set(&mut config.subscriber, text(value.clone())?),
            _ => none("subscriber"),
        },
        S::Start => match &mut relationship.pipe {
            P::Qos(config) => set(&mut config.start, subscription_start(&convert(value)?)),
            _ => none("subscription start"),
        },
        S::MaxFileBytes => match &mut policy.state_transfer {
            g::StateTransfer::TemporaryFile { max_file_bytes } => {
                let bytes: u64 = convert(value)?;
                let bytes = NonZeroU64::new(bytes)
                    .ok_or_else(|| format!("resolves to {bytes}; it is at least 1"))?;
                set(max_file_bytes, bytes)
            }
            g::StateTransfer::Stream => Err("the connection has no temporary file".into()),
        },
        S::BootstrapWindowEnvelopes => {
            set(&mut policy.bootstrap_window.max_envelopes, positive(value)?)
        }
        S::BootstrapWindowBytes => set(&mut policy.bootstrap_window.max_bytes, positive(value)?),
        S::RequiredForCreation => set(&mut policy.required_for_creation, convert(value)?),
        S::RequiredForBinding => set(&mut policy.required_for_binding, convert(value)?),
        S::DynamicallyReplaceable => set(&mut policy.dynamically_replaceable, convert(value)?),
        S::RebindOnConsumerReplace => set(&mut policy.rebind_on_consumer_replace, convert(value)?),
        S::Activation => set(&mut policy.activation, activation(convert(value)?)),
        S::PropagateFailure => set(&mut policy.propagate_failure, convert(value)?),
        S::FenceProducerOnFailure => set(&mut policy.fence_producer_on_failure, convert(value)?),
        S::OrphanPermitted => set(&mut policy.orphan_permitted, convert(value)?),
    }
}

fn resource_entry(
    setting: ResourceSetting,
    entry: &mut g::ResourceEntry,
    value: &Value,
) -> Result<bool, String> {
    use g::ResourceEntry as E;
    use ResourceSetting as S;
    match (setting, entry) {
        (S::Capacity, E::Qos { channel, .. }) => set(&mut channel.capacity, positive(value)?),
        (S::Capacity, E::RetainedHistory { capacity, .. }) => set(capacity, positive(value)?),
        (S::Retention, E::Qos { channel, .. }) => {
            set(&mut channel.retention, qos_retention(convert(value)?))
        }
        (S::Retention, E::RetainedHistory { retention, .. }) => {
            set(retention, qos_retention(convert(value)?))
        }
        (S::MaxEntryBytes, E::Qos { channel, .. }) => {
            set(&mut channel.max_entry_bytes, Some(positive(value)?))
        }
        (
            S::FailureScope,
            E::Qos {
                recovery:
                    Some(
                        QosRecovery::Replay { failure_scope, .. }
                        | QosRecovery::Admission { failure_scope, .. },
                    ),
                ..
            },
        ) => set(failure_scope, failure_mode(convert(value)?)),
        (S::FailureScope, E::DeliveryReaction(delivery)) => {
            set(&mut delivery.failure_scope, failure_mode(convert(value)?))
        }
        (
            S::ReceiptCapacity,
            E::Qos {
                recovery:
                    Some(QosRecovery::Replay {
                        receipt_capacity, ..
                    }),
                ..
            },
        ) => set(receipt_capacity, positive(value)?),
        (
            S::MaxProducers,
            E::Qos {
                recovery: Some(QosRecovery::Admission { max_producers, .. }),
                ..
            },
        ) => set(max_producers, positive(value)?),
        (
            S::ReceiptsPerProducer,
            E::Qos {
                recovery:
                    Some(QosRecovery::Admission {
                        receipts_per_producer,
                        ..
                    }),
                ..
            },
        ) => set(receipts_per_producer, positive(value)?),
        (S::MaxStreams, E::DeliveryReaction(delivery)) => {
            set(&mut delivery.max_streams, positive(value)?)
        }
        (S::ReceiptsPerStream, E::DeliveryReaction(delivery)) => {
            set(&mut delivery.receipts_per_stream, positive(value)?)
        }
        (S::MaxReaders, E::OutputSnapshots(snapshots)) => {
            set(&mut snapshots.max_readers, positive(value)?.get())
        }
        (S::TimeoutMs, E::OutputSnapshots(snapshots)) => {
            set(&mut snapshots.timeout_ms, convert(value)?)
        }
        (setting, entry) => Err(format!(
            "a `{}` resource entry has no {setting:?} setting",
            entry.kind_name()
        )),
    }
}

/// Stores `value` at `pointer` in a configuration object.
fn place(
    configuration: &mut BTreeMap<Arc<str>, ConfigurationValue>,
    pointer: &str,
    value: Value,
) -> Result<bool, String> {
    let mut tokens = pointer.split('/').skip(1).map(unescape);
    let first = tokens
        .next()
        .ok_or_else(|| format!("`{pointer}` names no configuration setting"))?;
    let rest: Vec<String> = tokens.collect();
    let slot = configuration
        .get_mut(first.as_str())
        .ok_or_else(|| format!("the configuration has no setting `{first}`"))?;
    place_in(slot, &rest, value)
}

fn place_in(
    slot: &mut ConfigurationValue,
    tokens: &[String],
    value: Value,
) -> Result<bool, String> {
    let Some((token, rest)) = tokens.split_first() else {
        return set(slot, ConfigurationValue::Literal(value));
    };
    match slot {
        ConfigurationValue::Object(members) => {
            let member = members
                .get_mut(token.as_str())
                .ok_or_else(|| format!("the configuration has no setting `{token}`"))?;
            place_in(member, rest, value)
        }
        ConfigurationValue::Array(items) => {
            let item = token
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get_mut(index))
                .ok_or_else(|| format!("the configuration has no item `{token}`"))?;
            place_in(item, rest, value)
        }
        ConfigurationValue::Literal(literal) => {
            let pointer: String = tokens
                .iter()
                .map(|token| format!("/{}", escape(token)))
                .collect();
            let target = literal
                .pointer_mut(&pointer)
                .ok_or_else(|| format!("the configuration has nothing at `{pointer}`"))?;
            set(target, value)
        }
        ConfigurationValue::Reference { .. } | ConfigurationValue::Fallback { .. } => {
            Err("the configuration holds a reference there".into())
        }
    }
}

fn unescape(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

/// A JSON pointer token.
pub(crate) fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests;
