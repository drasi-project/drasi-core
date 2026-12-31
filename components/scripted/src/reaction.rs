// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::prelude::*;

use crate::{
    object::{self, Object},
    Hook, ScriptedSettings, With,
};

/// A reaction that records what it got: `test.reaction/scripted`.
pub struct ScriptedReaction {
    object: Object,
}

#[component("test/scripted")]
impl Reaction for ScriptedReaction {
    type Settings = ScriptedSettings;

    fn ports(settings: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
        settings.declare(ports, &["in"], &[])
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

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        self.object.step(record, step, &[]).await
    }

    async fn run(&self) -> Result<()> {
        self.object.run(None).await
    }
}
