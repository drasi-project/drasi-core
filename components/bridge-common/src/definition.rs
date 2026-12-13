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
    let stream = Field::new(
        "stream",
        String,
        true,
        "This endpoint's local stream binding.",
    );
    let mut options = vec![
        Field::new("linkId", String, true, "Identifier of the link, shared by both endpoints."),
        own(Field::new("senderInstance", String, true, "Instance ID of the sending DrasiLib instance."), !source, DerivedSetting::InstanceId),
        own(Field::new("receiverInstance", String, true, "Instance ID of the receiving DrasiLib instance."), source, DerivedSetting::InstanceId),
        own(Field::new("senderEndpoint", ComponentId, true, "Component UUID of the bridge reaction."), !source, DerivedSetting::ComponentId),
        own(Field::new("receiverEndpoint", ComponentId, true, "Component UUID of the bridge source."), source, DerivedSetting::ComponentId),
        // The source's stream is its output's; the reaction's is its input's.
        own(stream, source, DerivedSetting::Stream),
        Field::new("peerStream", String, true, "The other endpoint's stream binding."),
        Field::new("delivery", String, true, "events, or completeTransactions to require a current complete-transaction marker on every frame.")
            .allowed(["events", "completeTransactions"].map(Value::from)),
        Field::new("profile", String, true, "volatile (bounded receiver queue) or durable (receiver admission journal and sender mapping file).")
            .allowed(["volatile", "durable"].map(Value::from)),
        Field::new("failureScope", String, false, "The failure a durable link's commits survive.")
            .default(Value::from("processRestart"))
            .allowed(["processRestart", "powerLoss", "storageLoss"].map(Value::from)),
        Field::new("namespace", Object, true, "Namespace authority: {version: 1, sourcePrefixes: [...]} over element namespaces."),
        Field::new("transport", Object, true, "unix {dataPath, controlPath}, namedPipe {dataPipe, controlPipe} or tls {dataAddress, controlAddress, serverName}."),
        Field::new("limits", Object, false, "Frame, value, queue, timeout and retry limits.")
            .default(serde_json::to_value(Limits::default()).unwrap_or(Value::Null)),
        Field::new("tls", Object, false, "Mutual-TLS identity (bridgeTls recipe: role, trustRoots, certificateChain, privateKey, peerCertificateSha256); required exactly for the tls transport. Relative paths resolve against the working directory."),
    ];
    if !source {
        options.push(Field::new(
            "mappingDirectory",
            String,
            false,
            "Directory of the durable sender's mapping file; required exactly for the durable profile. Relative paths resolve against the working directory.",
        ));
        options.push(Field::on_permanent_failure());
    }
    // Constant declarations; the crates' metadata tests prove they validate.
    Schema::new(options)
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

/// Parses and validates a construction's configuration for `role`, including
/// the endpoint's instance scope and its configured component UUID.
pub fn parse(request: &CreateRequest, role: ComponentRole) -> anyhow::Result<BridgeConfig> {
    let config: BridgeConfig = serde_json::from_value(request.configuration.clone())?;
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
    /// are authored. Only the source's stream is its output's.
    #[test]
    fn each_endpoint_derives_its_own_identity_and_not_its_peers() {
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
