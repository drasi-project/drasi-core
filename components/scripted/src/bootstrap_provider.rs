// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::prelude::*;

use crate::{
    object::{self, Object},
    Hook, ScriptedSettings, With,
};

/// A bootstrap provider that gives the changes of the script:
/// `test.bootstrap-provider/scripted`.
pub struct ScriptedBootstrapProvider {
    object: Object,
}

#[component("test/scripted")]
impl BootstrapProvider for ScriptedBootstrapProvider {
    type Settings = ScriptedSettings;

    fn ports(settings: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
        settings.declare(ports, &[], &[])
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

    async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        self.object.provide(request).await
    }
}
