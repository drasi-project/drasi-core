// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::RuntimeConfig;

fn settings(id: &str) -> RuntimeConfig {
    (*crate::test_fixtures::instance::settings(id)).clone()
}

type Limit = fn(&mut RuntimeConfig) -> &mut Option<u64>;

#[test]
fn a_time_limit_is_positive() {
    let limits: [(&str, Limit); 7] = [
        ("activationTimeoutMs", |s| &mut s.activation_timeout_ms),
        ("startupTimeoutMs", |s| &mut s.startup_timeout_ms),
        ("shutdownTimeoutMs", |s| &mut s.shutdown_timeout_ms),
        ("constructionTimeoutMs", |s| &mut s.construction_timeout_ms),
        ("resourceConstructionTimeoutMs", |s| {
            &mut s.resource_construction_timeout_ms
        }),
        ("cleanupTimeoutMs", |s| &mut s.cleanup_timeout_ms),
        ("changeTimeLimitMs", |s| &mut s.change_time_limit_ms),
    ];
    settings("none").validate().expect("no limit is valid");
    for (name, limit) in limits {
        let mut limited = settings("limits");
        *limit(&mut limited) = Some(0);
        let refusal = limited.validate().expect_err(name);
        let text = format!("{:#}", anyhow::Error::from(refusal));
        assert!(text.contains(name), "{text}");
        *limit(&mut limited) = Some(37);
        limited.validate().expect(name);
    }
}

#[test]
fn test_runtime_config_debug() {
    let debug_str = format!("{:?}", settings("debug-test"));
    assert!(debug_str.contains("RuntimeConfig"));
    assert!(debug_str.contains("debug-test"));
}
