// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.9 The six hooks.

use std::sync::{Arc, Mutex};

use drasi_contracts::sync::MutexExt;
use drasi_plugin_sdk::prelude::*;

use drasi_contracts::contract::testing::LoneComponent;

#[derive(Settings)]
struct Name {
    #[setting(live)]
    name: String,
}

/// Records each hook that the graph calls.
struct Hooked {
    calls: Arc<Mutex<Vec<String>>>,
}

static CALLS: Mutex<Option<Arc<Mutex<Vec<String>>>>> = Mutex::new(None);

impl Hooked {
    fn called(&self, call: impl Into<String>) -> Result<()> {
        self.calls.lock_recover().push(call.into());
        Ok(())
    }
}

#[component("example/hooked")]
impl Service for Hooked {
    type Settings = Name;

    fn build(settings: Name, build: &Build) -> Result<Self> {
        assert_eq!(build.name, "component");
        assert!(build.index().is_err());
        let calls = Arc::new(Mutex::new(vec![settings.name]));
        *CALLS.lock_recover() = Some(calls.clone());
        Ok(Self { calls })
    }

    async fn initialize(&mut self) -> Result<()> {
        self.called("initialize")
    }

    async fn start(&mut self) -> Result<()> {
        self.called("start")
    }

    async fn pause(&mut self) -> Result<()> {
        self.called("pause")
    }

    async fn resume(&mut self) -> Result<()> {
        self.called("resume")
    }

    async fn stop(&mut self, mode: StopMode) -> Result<()> {
        self.called(format!("stop {mode:?}"))
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        self.called(format!("dispose {data:?}"))
    }

    async fn settings_changed(&self, new: Name) -> Result<()> {
        self.called(new.name)
    }

    async fn run(&self) -> Result<()> {
        self.called("run")
    }
}

#[tokio::test]
async fn p2_the_graph_calls_the_six_hooks_through_the_object() -> Result<()> {
    let mut graph = LoneComponent::of::<Hooked>(serde_json::json!({ "name": "a" }))?;
    let any = graph.object_mut().any_mut();
    any.initialize().await?;
    any.start().await?;
    any.settings_changed(serde_json::json!({ "name": "b" }))
        .await?;
    any.pause().await?;
    any.resume().await?;
    any.stop(StopMode::Drain).await?;
    any.dispose(Data::Erase).await?;

    let calls = CALLS.lock_recover().clone().unwrap();
    let calls = calls.lock_recover().clone();
    let expected = [
        "a",
        "initialize",
        "start",
        "b",
        "pause",
        "resume",
        "stop Drain",
        "dispose Erase",
    ];
    assert_eq!(calls, expected);
    Ok(())
}

#[tokio::test]
async fn a_hook_that_is_not_written_succeeds() -> Result<()> {
    let settings = serde_json::json!({ "property": "total", "min": 1.0 });
    let mut graph = LoneComponent::of::<crate::model::AtLeast>(settings.clone())?;
    let any = graph.object_mut().any_mut();
    any.initialize().await?;
    any.start().await?;
    any.stop(StopMode::Abort).await?;
    any.dispose(Data::Keep).await?;
    assert!(any.settings_changed(settings).await.is_err());
    assert_eq!(graph.present_state("out").await?, (None, vec![]));
    Ok(())
}
