// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.12 Giving components to DrasiLib.

use drasi_plugin_sdk::prelude::*;

use crate::{
    bootstrap_provider::OrderFile, model::AtLeast, model_with_state::CustomerTotals,
    source::Counter, webhook::Webhook,
};

// In a plugin. The whole boundary is behind this line.
drasi_plugin_sdk::export_plugin!(Counter, AtLeast, Webhook, OrderFile);

mod totals {
    drasi_plugin_sdk::export_plugin!(super::CustomerTotals);
}

#[test]
fn a_plugin_exports_its_types() -> Result<()> {
    let types = drasi_component_types()?;
    let kinds: Vec<_> = types
        .iter()
        .map(|exported| exported.kind().as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "example.source/counter",
            "example.continuous-model/at-least",
            "example.reaction/webhook",
            "example.bootstrap-provider/order-file",
        ]
    );
    // A reader of `AtLeast` starts empty, and a host can see that (1.2).
    assert!(types.iter().all(|exported| !exported.gives_state()));
    assert!(totals::drasi_component_types()?[0].gives_state());
    Ok(())
}
