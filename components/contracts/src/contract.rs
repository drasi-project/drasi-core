// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The contract of a component: what an author writes, and what the graph
//! calls.
//!
//! The design is `lib/spec/overhaul/call-sites.md`. The runner of a graph
//! (`drasi-graph-runner`) calls components through this module, and the scripted
//! components and the new Continuous Query are written against it. DrasiLib takes
//! a component type of it (`DrasiLibBuilder::with_component`). No plugin uses it
//! yet, so it is built only with the feature `component-contract`.
//!
//! - An author uses the [`prelude`]: a settings struct with
//!   `#[derive(Settings)]`, and one `impl` of a role with `#[component]`.
//! - The graph uses [`ComponentType`] and [`ComponentObject`], which the
//!   macros and the blanket implementations make from what the author wrote.
//! - The graph implements [`graph_side::GraphSide`], the one trait behind every
//!   handle that an author gets ([`Outputs`], [`Step`], [`StateView`], [`Build`]). The
//!   module [`graph_side`] has every call that only the graph makes.

mod build;
mod component;
mod data;
mod error;
mod fit;
mod flow;
pub mod graph_side;
mod live;
mod object;
mod outside;
mod ports;
mod record;
mod schemas;
mod secret;
mod settings;
mod state;
mod stream;
#[doc(hidden)]
pub mod support;
#[cfg(feature = "test-support")]
pub mod testing;
mod time;
mod value;

pub use build::{Build, Identity, IndexHandle, InstanceId};
pub use component::{
    BootstrapProvider, Component, ContinuousModel, Data, Reaction, Service, Source,
};
pub use data::{Change, Changes, Item, Node, Relation, Row};
pub use error::{retry, Error, Fault, Faults, PushError, Result};
pub use flow::{Activity, OutPort, Outputs, Push, Reader, Step};
pub use live::Live;
pub use object::{
    AnyComponent, BootstrapProviderObject, ComponentObject, ComponentType, ContinuousModelObject,
    ReactionObject, ServiceObject, SourceObject,
};
pub use ports::{InPort, Need, OutPortSpec, Ports, RowSchema, Schema};
pub use record::{Position, Record, RecordId};
pub use schemas::Schemas;
pub use secret::Secret;
pub use settings::{Loss, Planned, Settings};
pub use state::{State, StateMap, StateView};
pub use stream::{ChangeStream, Present, StartRequest};
pub use time::{GraphTime, SourceTime};
pub use value::{IntoValue, Properties, Value};

pub use crate::component::lifecycle::StopMode;
pub use drasi_contracts_macros::{component, Settings};
pub use drasi_core_types::{
    schema::{PropertySchema, PropertyType},
    ComponentId,
};

/// Exports the components of a plugin: `export_plugin!(Counter, AtLeast);`.
///
/// It writes the function `drasi_component_types`, which gives the type of
/// each component to the plugin boundary.
#[macro_export]
#[doc(hidden)]
macro_rules! __drasi_export_plugin {
    ($($component:ty),+ $(,)?) => {
        /// The types of the components of this plugin.
        #[doc(hidden)]
        pub fn drasi_component_types(
        ) -> $crate::contract::Result<::std::vec::Vec<$crate::contract::ComponentType>> {
            ::std::result::Result::Ok(::std::vec![
                $($crate::contract::ComponentType::of::<$component>()?),+
            ])
        }
    };
}

#[doc(inline)]
pub use crate::__drasi_export_plugin as export_plugin;

/// Everything that a component needs, for one `use` line.
pub mod prelude {
    pub use super::{
        component, retry, Activity, BootstrapProvider, Build, Change, ChangeStream, Changes,
        Component, ComponentId, ContinuousModel, Data, Error, Faults, GraphTime, Identity,
        IndexHandle, InstanceId, IntoValue, Item, Live, Loss, Need, Node, OutPort, Outputs,
        Planned, Ports, Position, Present, Properties, PropertySchema, PropertyType, Push,
        PushError, Reaction, Reader, Record, RecordId, Relation, Result, Row, RowSchema, Schema,
        Schemas, Secret, Service, Settings, Source, SourceTime, StartRequest, State, StateMap,
        StateView, Step, StopMode, Value,
    };
    pub use crate::telemetry::MetricUnit;
    pub use futures_util::{Stream, StreamExt, TryStreamExt};
    pub use serde_json;
    pub use std::{future::Future, time::Duration};
    pub use tokio::time::sleep;
}
