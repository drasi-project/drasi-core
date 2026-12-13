// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The published configuration of the bridge source and reaction factories, and
//! the checked parse every factory entry point shares.

use drasi_contracts::{
    definition::DerivedSetting, ComponentRole, PortDescriptor, PortDirection, PortId,
    ReactionCompletion,
};
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, wire::CreateRequest, Capabilities,
    FactoryMetadata,
};
use serde_json::Value;

use crate::{BridgeConfig, Limits, PortableDelivery, BRIDGE_REACTION, BRIDGE_SOURCE};

/// The published options of one endpoint role. The reaction alone has
/// `onPermanentFailure` and `mappingDirectory`.
pub fn definition(role: ComponentRole) -> Schema {
    use ValueType::{ComponentId, Object, String};
    let source = role == ComponentRole::Source;
    // This endpoint's own instance and component ID are derived from the
    // graph; the peer's belong to the other instance and stay authored.
    let own = |field: Field, mine: bool, setting: DerivedSetting| {
        if mine {
            field.derived(setting)
        } else {
            field
        }
    };
    let mut options = vec![
        Field::new("linkId", String, true, "Identifier of the link, shared by both endpoints."),
        own(Field::new("senderInstance", String, true, "Instance ID of the sending DrasiLib instance."), !source, DerivedSetting::InstanceId),
        own(Field::new("receiverInstance", String, true, "Instance ID of the receiving DrasiLib instance."), source, DerivedSetting::InstanceId),
        own(Field::new("senderEndpoint", ComponentId, true, "Component UUID of the bridge reaction."), !source, DerivedSetting::ComponentId),
        own(Field::new("receiverEndpoint", ComponentId, true, "Component UUID of the bridge source."), source, DerivedSetting::ComponentId),
        Field::new("peerStream", String, true, "The other endpoint's stream binding."),
        Field::new("delivery", String, true, "events, or completeTransactions to require a current complete-transaction marker on every frame.")
            .allowed(["events", "completeTransactions"].map(Value::from)),
    ];
    if source {
        // The source's stream is its output's. Its profile is durable
        // exactly when it has a receiver admission journal.
        options.push(
            Field::new("stream", String, true, "This endpoint's output stream.")
                .derived(DerivedSetting::Stream),
        );
    } else {
        // The reaction's stream is its one input's, which it learns from its
        // input connection.
        options.push(
            Field::new("profile", String, true, "volatile (the receiver's bounded queue) or durable (the receiver's admission journal and this sender's mapping file); the same as the bridge source's.")
                .allowed(["volatile", "durable"].map(Value::from)),
        );
    }
    options.extend([
        Field::new("failureScope", String, false, "The failure a durable link's commits survive.")
            .default(Value::from("processRestart"))
            .allowed(["processRestart", "powerLoss", "storageLoss"].map(Value::from)),
        Field::new("namespace", Object, true, "Namespace authority: {version: 1, sourcePrefixes: [...]} over element namespaces."),
        Field::new("transport", Object, true, "unix {dataPath, controlPath}, namedPipe {dataPipe, controlPipe} or tls {dataAddress, controlAddress, serverName}."),
        Field::new("limits", Object, false, "Frame, value, queue, timeout and retry limits.")
            .default(serde_json::to_value(Limits::default()).unwrap_or(Value::Null)),
        Field::new("tls", Object, false, "Mutual-TLS identity (bridgeTls recipe: role, trustRoots, certificateChain, privateKey, peerCertificateSha256); required exactly for the tls transport. Relative paths resolve against the working directory."),
    ]);
    if !source {
        options.push(Field::new(
            "mappingDirectory",
            String,
            false,
            "Directory of the durable sender's mapping file; required exactly for the durable profile. Relative paths resolve against the working directory.",
        ));
        options.push(Field::on_permanent_failure());
    }
    if !source {
        options = options.into_iter().map(sender_change).collect();
    }
    // Constant declarations; the crates' metadata tests prove they validate.
    Schema::new(
        options
            .into_iter()
            .map(|field| match change_class(role, field.name()) {
                Some(class) => field.change(class),
                None => field,
            })
            .collect::<Vec<_>>(),
    )
}

/// The change class of one of `role`'s settings, `None` where it is left
/// unmarked (`state`). Neither endpoint applies a change in place. For the
/// source, what the link carries and how its journal's records are named
/// (`linkId`, the peer, `peerStream`, `delivery`, `failureScope`,
/// `namespace`) is `state`; how it reaches its peer (`transport`, `limits`,
/// `tls`) is `runtime`. The reaction's settings are its own kind's.
fn change_class(role: ComponentRole, name: &str) -> Option<drasi_contracts::ChangeClass> {
    use drasi_contracts::ChangeClass::{Runtime, State};
    match (role, name) {
        (ComponentRole::Source, "transport" | "limits" | "tls") => Some(Runtime),
        (
            ComponentRole::Source,
            "linkId" | "senderInstance" | "peerStream" | "delivery" | "failureScope" | "namespace",
        ) => Some(State),
        _ => None,
    }
}

/// Marks a bridge sender's setting with what a change means for it. Every
/// setting of the link contract is `state`: a durable sender's mapping
/// records the contract it was made under and refuses another, and
/// `mappingDirectory` locates the mapping. The transport and the TLS
/// identity only connect it (`runtime`). The sender takes no update in
/// place, so nothing is `live`. Its own instance and component ID are
/// derived and take no class.
fn sender_change(field: Field) -> Field {
    use drasi_contracts::ChangeClass::{Runtime, State};
    match field.name() {
        "senderInstance" | "senderEndpoint" => field,
        "transport" | "tls" | "onPermanentFailure" => field.change(Runtime),
        _ => field.change(State),
    }
}

/// Factory metadata shared by both endpoints. The bridge source declares
/// source admission; neither endpoint declares management, so every change
/// reconstructs the endpoint.
pub fn metadata(role: ComponentRole, capabilities: Capabilities) -> FactoryMetadata {
    let port = |id, direction| {
        PortDescriptor::new(
            id,
            direction,
            PortableDelivery::Events.schema().descriptor().clone(),
            crate::config::port_requirements(),
        )
    };
    let metadata = if role == ComponentRole::Source {
        FactoryMetadata::source(BRIDGE_SOURCE, &definition(role))
            .with_ports(vec![port(PortId::output(), PortDirection::Output)])
    } else {
        FactoryMetadata::reaction(
            BRIDGE_REACTION,
            &definition(role),
            ReactionCompletion::Handled,
        )
        .with_ports(vec![port(PortId::input(), PortDirection::Input)])
    };
    metadata.with_capabilities(capabilities)
}

/// An endpoint's configuration with the setting it learns from the graph:
/// the source's `profile` from whether `admission` is bound, the reaction's
/// `stream` from its one input connection's stream (`inputs`).
pub fn endpoint_config(
    mut configuration: Value,
    role: ComponentRole,
    admission: bool,
    inputs: &[&drasi_contracts::StreamId],
) -> anyhow::Result<BridgeConfig> {
    let settings = configuration
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("bridge configuration must be an object"))?;
    if role == ComponentRole::Source {
        let profile = if admission { "durable" } else { "volatile" };
        settings.insert("profile".into(), Value::from(profile));
    } else {
        let [input] = inputs else {
            anyhow::bail!(
                "the bridge reaction reads exactly one input connection; it has {}",
                inputs.len()
            );
        };
        settings.insert("stream".into(), Value::from(input.as_str()));
    }
    Ok(serde_json::from_value(configuration)?)
}

/// Parses and validates a construction's configuration for `role`, including
/// the endpoint's instance scope and its configured component UUID.
///
/// Two settings come from the graph rather than the configuration: the
/// reaction's `stream` is the stream of its one input connection, and the
/// source's `profile` is durable exactly when `admission` is bound.
pub fn parse(
    request: &CreateRequest,
    role: ComponentRole,
    admission: bool,
) -> anyhow::Result<BridgeConfig> {
    let inputs: Vec<_> = request.inputs.iter().map(|input| &input.stream).collect();
    let config = endpoint_config(request.configuration.clone(), role, admission, &inputs)?;
    config.validate_role(role)?;
    let source = role == ComponentRole::Source;
    anyhow::ensure!(
        &request.id
            == if source {
                &config.receiver_endpoint
            } else {
                &config.sender_endpoint
            },
        "bridge component UUID differs from its configured endpoint"
    );
    if let Some(scope) = &request.scope {
        anyhow::ensure!(
            scope.instance_id
                == if source {
                    config.receiver_instance.as_str()
                } else {
                    config.sender_instance.as_str()
                },
            "bridge endpoint belongs to a different instance"
        );
        crate::config::identifier(&scope.graph_id)?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each endpoint's own instance and component ID are derived; the peer's
    /// are authored. Only the source's stream is its output's; the reaction
    /// has no stream setting and the source no profile.
    #[test]
    fn each_endpoint_derives_its_own_identity_and_not_its_peers() {
        let fields = |role| definition(role).published().fields;
        assert!(!fields(ComponentRole::Reaction).contains_key("stream"));
        assert!(fields(ComponentRole::Reaction).contains_key("profile"));
        assert!(!fields(ComponentRole::Source).contains_key("profile"));
        let derived = |role| {
            definition(role)
                .published()
                .fields
                .into_iter()
                .filter_map(|(name, field)| Some((name, field.derived_setting()?)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            derived(ComponentRole::Source),
            [
                ("receiverEndpoint".into(), DerivedSetting::ComponentId),
                ("receiverInstance".into(), DerivedSetting::InstanceId),
                ("stream".into(), DerivedSetting::Stream),
            ]
        );
        assert_eq!(
            derived(ComponentRole::Reaction),
            [
                ("senderEndpoint".into(), DerivedSetting::ComponentId),
                ("senderInstance".into(), DerivedSetting::InstanceId),
            ]
        );
    }
}
