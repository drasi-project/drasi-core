// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The items most plugins use, for `use drasi_plugin_sdk::prelude::*;`.

pub use crate::config::{self, Field, Schema as ConfigSchema, ValueType};
pub use crate::contracts::{self, ComponentDescription, ComponentUpdateMode};
pub use crate::lifecycle::{self, Assessment};
pub use crate::wire::{self, ApplyUpdateRequest, CreateRequest, DescribeRequest, UpdateRequest};
pub use crate::{
    export_plugin, types, BootstrapFactory, BootstrapFactoryMetadata, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices, PluginComponent,
    PluginDefinition, PluginReaction, PluginSource, PluginTransformer, ServiceBindings,
    UpdatePlanner,
};
