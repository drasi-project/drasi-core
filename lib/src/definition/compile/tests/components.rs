// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The component types that the definitions of these tests name. Each has the
//! settings, the ports and the needs that the compiler asks a type for. Nothing is
//! built from them, so none does any work.

use std::sync::Arc;

use drasi_contracts::contract::{prelude::*, ComponentType};
use serde_json::Value as Json;

use crate::graph::{component_type::ContractType, ComponentTypeRegistry};

/// The types, each registered as `DrasiLibBuilder::with_component` does it.
pub(crate) fn component_types() -> ComponentTypeRegistry {
    let mut registry = ComponentTypeRegistry::default();
    for component in [
        ComponentType::of::<Database>(),
        ComponentType::of::<Feed>(),
        ComponentType::of::<NeedsIdentity>(),
        ComponentType::of::<Model>(),
        ComponentType::of::<Join>(),
        ComponentType::of::<Stateful>(),
        ComponentType::of::<Plain>(),
        ComponentType::of::<Merging>(),
        ComponentType::of::<Marked>(),
        ComponentType::of::<Provider>(),
        ComponentType::of::<Restartable>(),
        ComponentType::of::<Fingerprinted>(),
        ComponentType::of::<InputFingerprinted>(),
        ComponentType::of::<Passthrough>(),
        ComponentType::of::<Forms>(),
        ComponentType::of::<StatefulJoin>(),
        ComponentType::of::<Stored>(),
        ComponentType::of::<StoredReaction>(),
        ComponentType::of::<Versioned>(),
        ComponentType::of::<BridgeSource>(),
        ComponentType::of::<BridgeReaction>(),
    ] {
        registry.register(component.unwrap()).unwrap();
    }
    let second = ContractType::new(ComponentType::of::<Versioned>().unwrap(), None);
    let second = second.unwrap().with_version("2").unwrap();
    registry.insert(Arc::new(second)).unwrap();
    registry
}

/// No settings.
#[derive(Settings)]
struct Nothing {}

/// A source that does nothing. `$gives` is its `present_state`, when it has one.
macro_rules! source {
    ($(#[$doc:meta])* $name:ident, $kind:literal, $settings:ty, $ports:expr $(, $gives:item)?) => {
        $(#[$doc])*
        struct $name;

        #[component($kind)]
        impl Source for $name {
            type Settings = $settings;

            fn ports(settings: &$settings, ports: &mut Ports) -> Result<()> {
                let declare: fn(&$settings, &mut Ports) = $ports;
                declare(settings, ports);
                Ok(())
            }

            fn build(_: $settings, _: &Build) -> Result<Self> {
                Ok(Self)
            }

            $($gives)?

            async fn run(&self, _: &Outputs) -> Result<()> {
                Ok(())
            }
        }
    };
}

/// A continuous model or a reaction that does nothing.
macro_rules! reader {
    ($(#[$doc:meta])* $role:ident $name:ident, $kind:literal, $settings:ty, $ports:expr $(, $gives:item)?) => {
        $(#[$doc])*
        struct $name;

        #[component($kind)]
        impl $role for $name {
            type Settings = $settings;

            fn ports(settings: &$settings, ports: &mut Ports) -> Result<()> {
                let declare: fn(&$settings, &mut Ports) = $ports;
                declare(settings, ports);
                Ok(())
            }

            fn build(_: $settings, _: &Build) -> Result<Self> {
                Ok(Self)
            }

            $($gives)?

            async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
                Ok(())
            }
        }
    };
}

#[derive(Settings)]
struct DatabaseSettings {
    host: Option<String>,
    port: Option<i64>,
    #[setting(secret)]
    password: Option<Secret>,
    /// Adds the OUT port `late`.
    #[setting(default = false)]
    late: bool,
}

source!(
    /// A source with settings, a secret among them, that gives its present state.
    Database, "test/source", DatabaseSettings,
    |settings, ports| {
        ports.output("out");
        if settings.late {
            ports.output("late");
        }
    },
    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::empty())
    }
);

source!(
    /// A source that gives no present state.
    Feed, "test/feed", Nothing,
    |_, ports| {
        ports.output("out");
    }
);

source!(
    /// A source whose credentials come from an identity provider.
    NeedsIdentity, "test/needs-identity", Nothing,
    |_, ports| {
        ports.output("out");
        ports.needs(Need::Identity);
    }
);

#[derive(Settings)]
struct ModelSettings {
    query: Option<String>,
    #[setting(secret)]
    token: Option<Secret>,
}

reader!(
    /// A continuous model with one IN port, `in`.
    ContinuousModel Model, "test/model", ModelSettings,
    |_, ports| {
        ports.input("in");
        ports.output("out");
    }
);

reader!(
    /// A continuous model with an IN port for each input.
    ContinuousModel Join, "test/join", ModelSettings,
    |_, ports| {
        ports.inputs();
        ports.output("out");
    }
);

reader!(
    /// A continuous model that keeps indexes, and can have an identity provider.
    ContinuousModel Stateful, "test/stateful", Nothing,
    |_, ports| {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        ports.accepts(Need::Identity);
    }
);

reader!(
    /// A reaction with one IN port, `in`.
    Reaction Plain, "test/plain", Nothing,
    |_, ports| {
        ports.input("in");
    }
);

reader!(
    /// A reaction with an IN port for each input.
    Reaction Merging, "test/reaction", Nothing,
    |_, ports| {
        ports.inputs();
    }
);

#[derive(Settings)]
struct Target {
    target: Option<String>,
}

/// `target`, marked by hand as the name of a component, which
/// `#[derive(Settings)]` does not write. The mark has no effect on a setting that the
/// author writes.
struct MarkedTarget(Target);

impl Settings for MarkedTarget {
    fn from_json(json: &Json) -> Result<Self> {
        Target::from_json(json).map(Self)
    }

    fn json_schema() -> Json {
        let mut schema = Target::json_schema();
        schema["properties"]["target"]["x-drasi-ref"] = "component".into();
        schema
    }

    fn marked_loss(&self, new: &Self) -> Loss {
        self.0.marked_loss(&new.0)
    }
}

reader!(
    /// A reaction with a setting that has a mark of its own.
    Reaction Marked, "test/marked", MarkedTarget,
    |_, ports| {
        ports.input("in");
    }
);

source!(
    /// A source for the predictable IDs.
    Restartable, "test/restartable", Nothing,
    |_, ports| {
        ports.output("out");
    }
);

/// A setting for each of the three answers to what a change loses.
#[derive(Settings)]
struct ThreeLosses {
    state: i64,
    #[setting(keeps_data)]
    runtime: i64,
    #[setting(live)]
    live: i64,
}

reader!(
    /// A continuous model that keeps its data when `runtime` or `live` changes.
    ContinuousModel Fingerprinted, "test/fingerprinted", ThreeLosses,
    |_, ports| {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
    },
    async fn settings_changed(&self, _: ThreeLosses) -> Result<()> {
        Ok(())
    }
);

reader!(
    /// A continuous model that keeps indexes of its input.
    ContinuousModel InputFingerprinted, "test/input-fingerprinted", Nothing,
    |_, ports| {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
    }
);

reader!(
    /// A continuous model without settings or needs.
    ContinuousModel Passthrough, "test/passthrough", Nothing,
    |_, ports| {
        ports.input("in");
        ports.output("out");
    }
);

/// A number and a boolean in every form that a setting can have.
#[derive(Settings)]
struct FormsSettings {
    count: i64,
    size: u64,
    share: f64,
    on: bool,
    #[setting(default = 3)]
    count_or_3: i64,
    #[setting(default = true)]
    on_or_true: bool,
    maybe_count: Option<i64>,
    maybe_share: Option<f64>,
    maybe_on: Option<bool>,
    counts: Option<Vec<i64>>,
    #[setting(default = Vec::new())]
    switches: Vec<bool>,
    limits: Option<std::collections::BTreeMap<String, i64>>,
}

reader!(
    /// A reaction whose settings are [`FormsSettings`].
    Reaction Forms, "test/forms", FormsSettings,
    |settings, ports| {
        assert!(settings.limits.iter().flatten().all(|(_, most)| *most > 0));
        ports.input("in");
    }
);

reader!(
    /// A continuous model that keeps indexes, with an IN port for each input.
    ContinuousModel StatefulJoin, "test/stateful-join", Nothing,
    |_, ports| {
        ports.inputs();
        ports.output("out");
        ports.needs(Need::IndexStore);
        ports.accepts(Need::Identity);
    }
);

source!(
    /// A source that keeps data in a store.
    Stored, "test/stored", Nothing,
    |_, ports| {
        ports.output("out");
        ports.needs(Need::StateStore);
    }
);

reader!(
    /// A reaction that keeps data in a store.
    Reaction StoredReaction, "test/stored", Nothing,
    |_, ports| {
        ports.input("in");
        ports.needs(Need::StateStore);
    }
);

source!(
    /// A source whose kind is registered in two versions.
    Versioned, "test/versioned", Nothing,
    |_, ports| {
        ports.output("out");
    }
);

source!(
    /// The kind that a definition with an isolated component needs (4.6).
    BridgeSource, "drasi/bridge", Nothing,
    |_, ports| {
        ports.output("out");
    }
);

reader!(
    /// The kind that a definition with an isolated component needs (4.6).
    Reaction BridgeReaction, "drasi/bridge", Nothing,
    |_, ports| {
        ports.input("in");
    }
);

/// A bootstrap provider.
struct Provider;

#[component("test/provider")]
impl BootstrapProvider for Provider {
    type Settings = Nothing;

    fn build(_: Nothing, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    async fn provide(&self, _: &StartRequest) -> Result<ChangeStream> {
        Ok(ChangeStream::empty())
    }
}
