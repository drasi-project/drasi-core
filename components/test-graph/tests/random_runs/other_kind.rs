// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Another kind for each role, so that a component of another kind can come under a name. It
//! is the scripted component inside: the same settings, and the script of its name.

use drasi_scripted_components::{
    ScriptedModel, ScriptedReaction, ScriptedSettings, ScriptedSource,
};
use drasi_test_graph::{prelude::*, Setup};

macro_rules! other_kind {
    ($name:ident: $role:ident around $scripted:ident { $($of_the_role:tt)* }) => {
        pub struct $name($scripted);

        #[component("test/other")]
        impl $role for $name {
            type Settings = ScriptedSettings;

            fn ports(settings: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
                $scripted::ports(settings, ports)
            }

            fn loses(change: &Planned<'_, ScriptedSettings>) -> Result<Loss> {
                $scripted::loses(change)
            }

            fn build(settings: ScriptedSettings, build: &Build) -> Result<Self> {
                $scripted::build(settings, build).map(Self)
            }

            async fn initialize(&mut self) -> Result<()> {
                self.0.initialize().await
            }

            async fn start(&mut self) -> Result<()> {
                self.0.start().await
            }

            async fn pause(&mut self) -> Result<()> {
                self.0.pause().await
            }

            async fn resume(&mut self) -> Result<()> {
                self.0.resume().await
            }

            async fn stop(&mut self, mode: StopMode) -> Result<()> {
                self.0.stop(mode).await
            }

            async fn dispose(&mut self, data: Data) -> Result<()> {
                self.0.dispose(data).await
            }

            async fn settings_changed(&self, new: ScriptedSettings) -> Result<()> {
                self.0.settings_changed(new).await
            }

            $($of_the_role)*
        }
    };
}

other_kind!(OtherSource: Source around ScriptedSource {
    async fn run(&self, out: &Outputs) -> Result<()> {
        self.0.run(out).await
    }

    async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.0.present_state(port, state).await
    }
});

other_kind!(OtherModel: ContinuousModel around ScriptedModel {
    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.step(record, step).await
    }

    async fn run(&self) -> Result<()> {
        self.0.run().await
    }

    async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.0.present_state(port, state).await
    }
});

other_kind!(OtherReaction: Reaction around ScriptedReaction {
    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.0.step(record, step).await
    }

    async fn run(&self) -> Result<()> {
        self.0.run().await
    }
});

/// The definition of the graph can have them.
pub fn with_the_other_kinds(setup: Setup) -> Setup {
    setup
        .with_component::<OtherSource>()
        .with_component::<OtherModel>()
        .with_component::<OtherReaction>()
}
