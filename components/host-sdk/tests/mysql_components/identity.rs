// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
/// The plugin still declares activation credentials (its Start consumes
/// them; see the crate's unit tests), but the Host does not yet bind an
/// identity to an external subscriber: the subscriber creation paths take no
/// identity and the ordinary identity path refuses a subscriber factory.
/// Until the Host forwards activation credentials to subscribers, a subscriber
/// reaction uses literal credentials.
pub(super) async fn rotation(factory: &plugins::PluginComponentFactory) -> Result<()> {
    assert!(factory.supports_activation_credentials());
    let identity =
        crate::reaction_inputs::test_identity(json!({"username": "drasi_identity"})).await?;
    let mut settings = json!({
        "host": "127.0.0.1", "sslMode": "disable", "database": "test",
        "outputs": {"left": {"component": id("left").as_str(), "port": "out"}},
        "defaultTemplate": {"added": {"template": "CALL credential_effect({{param output.alias}})"}}
    });
    settings["port"] = json!(3306);
    assert!(
        crate::reaction_inputs::create_with_identity(
            factory,
            id("identity-procedures"),
            settings,
            identity,
        )
        .is_err(),
        "the Host subscriber path does not bind activation identities yet"
    );
    Ok(())
}
