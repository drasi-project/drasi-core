// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::scripted;
use drasi_scripted_components::{Hook, Scripts};

#[tokio::test]
async fn partially_started_instance_can_stop_its_successful_components() {
    let scripts = Scripts::new();
    scripts
        .script("bad")
        .fail_next(Hook::Start, scripted::failure("injected start failure"));
    let core = scripted::builder(&scripts)
        .with_source("good", scripted::source(true))
        .with_source("bad", scripted::source(true))
        .with_continuous_model("query", scripted::model(&["good"], true))
        .build()
        .await
        .unwrap();
    assert!(core.start().await.is_err());
    let query = scripted::handle(&core, "query");
    query.wait_started().await.unwrap();
    assert_eq!(
        core.component("good").await.unwrap().state,
        crate::graph::LifecycleState::Running
    );
    assert!(core.status().await.expect("status").running);
    core.stop().await.unwrap();
    assert_eq!(
        core.component("good").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    assert_eq!(
        core.component("query").await.unwrap().state,
        crate::graph::LifecycleState::Stopped
    );
    core.shutdown().await.result.unwrap();
}
