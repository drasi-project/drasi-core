// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::prelude::*;

use crate::{
    object::{self, Object},
    Hook, ScriptedSettings, With,
};

/// A source that sends what the test tells it to: `test.source/scripted`.
pub struct ScriptedSource {
    object: Object,
}

#[component("test/scripted")]
impl Source for ScriptedSource {
    type Settings = ScriptedSettings;

    fn ports(settings: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
        settings.declare(ports, &[], &["out"])
    }

    fn loses(change: &Planned<'_, ScriptedSettings>) -> Result<Loss> {
        object::loses(change)
    }

    fn build(settings: ScriptedSettings, build: &Build) -> Result<Self> {
        let object = Object::build(settings, build)?;
        Ok(Self { object })
    }

    async fn initialize(&mut self) -> Result<()> {
        self.object.play(Hook::Initialize, With::Nothing).await
    }

    async fn start(&mut self) -> Result<()> {
        self.object.play(Hook::Start, With::Nothing).await
    }

    async fn pause(&mut self) -> Result<()> {
        self.object.play(Hook::Pause, With::Nothing).await
    }

    async fn resume(&mut self) -> Result<()> {
        self.object.play(Hook::Resume, With::Nothing).await
    }

    async fn stop(&mut self, mode: StopMode) -> Result<()> {
        self.object.play(Hook::Stop, With::Stop(mode)).await
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        self.object.play(Hook::Dispose, With::Dispose(data)).await
    }

    async fn settings_changed(&self, new: ScriptedSettings) -> Result<()> {
        let new = With::Settings(Box::new(new));
        self.object.play(Hook::SettingsChanged, new).await
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        self.object.set_outputs(out);
        self.object.run(Some(out)).await
    }

    async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.object.present_state(port, state).await
    }
}
