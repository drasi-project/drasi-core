// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::time::Duration;

use drasi_lib::graph::LifecycleState;
use drasi_scripted_components::{Hook, Scripts};

use super::new_data_path::builder;

const DEFINITION: &str = "
version: 1
sources:
  input: { kind: test.source/scripted }
continuousModels:
  pending: { kind: test.continuous-model/scripted, bootstrap: none, autoStart: false, inputs: [input] }
reactions:
  output: { kind: test.reaction/scripted, bootstrap: none, inputs: [pending] }
";

#[tokio::test]
async fn query_stop_cancels_its_pending_start() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let scripts = Scripts::new();
        let pending = scripts.script("pending");
        let gate = pending.hold(Hook::Start);
        let core = builder(&scripts, DEFINITION).build().await?;
        core.start().await?;
        let mut starting = Box::pin(core.start_component("pending"));
        tokio::select! {
            result = &mut starting => panic!("query start did not remain pending: {result:?}"),
            entered = gate.entered() => entered.map_err(anyhow::Error::msg)?,
        }
        core.stop_component("pending").await?;
        assert!(starting.await.is_err());
        assert_eq!(
            core.component("pending").await?.state,
            LifecycleState::Stopped
        );
        assert_eq!(pending.count(Hook::Stop), 1);
        assert_eq!(pending.count(Hook::Step), 0);
        core.shutdown().await.result?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
