// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A deterministic physical clock attached to one continuous model for tests
//! ([`crate::test_support::ContinuousModelTestControl`], `test-support`).
//!
//! The graph hands a continuous model the clock its name was given when it
//! starts ([`crate::graph::Component::bind_test_support`]). The component then
//! reads the control's time as its physical time, takes its wakeups only from
//! the control's requests, and reports each drain's output frontier when its
//! due work is done. These types compile without `test-support`, where no
//! clock is ever attached.

use std::sync::Arc;

#[cfg(feature = "test-support")]
use async_trait::async_trait;

use crate::graph::{
    ComponentGeneration, ComponentId, GraphInspector, PublicationObserver, QueryPublicationMode,
    WakeupSource,
};

/// The test clock attached to one continuous model.
#[derive(Clone)]
pub struct TestClock {
    #[cfg(feature = "test-support")]
    control: crate::test_support::ContinuousModelTestControl,
}

impl TestClock {
    #[cfg(feature = "test-support")]
    pub(crate) fn new(control: crate::test_support::ContinuousModelTestControl) -> Self {
        Self { control }
    }

    /// The physical clock the continuous model reads: the control's time.
    pub fn physical_clock(&self) -> Arc<dyn drasi_contracts::PhysicalClock> {
        #[cfg(feature = "test-support")]
        return self.control.physical_clock();
        #[cfg(not(feature = "test-support"))]
        Arc::new(drasi_contracts::SystemPhysicalClock)
    }

    /// Connects the started continuous model to the control's requests.
    ///
    /// # Errors
    ///
    /// When the continuous model is already connected.
    pub fn connect(&self) -> anyhow::Result<TestClockSession> {
        #[cfg(feature = "test-support")]
        return Ok(TestClockSession {
            inner: self.control.connect()?,
        });
        #[cfg(not(feature = "test-support"))]
        anyhow::bail!("test clocks require the test-support feature")
    }

    /// Fails the control's requests when the continuous model's generation or
    /// a peer it is connected to fails.
    pub fn observe(
        &self,
        _inspector: &GraphInspector,
        _id: ComponentId,
        _generation: ComponentGeneration,
    ) -> TestClockObservation {
        TestClockObservation {
            #[cfg(feature = "test-support")]
            _observer: Some(self.control.observe_component(_inspector, _id, _generation)),
            #[cfg(not(feature = "test-support"))]
            _observer: None,
        }
    }

    /// Fails the control's requests with `reason`, why the continuous model
    /// `component` cannot take the clock.
    pub fn refuse(&self, _component: ComponentId, _reason: anyhow::Error) {
        #[cfg(feature = "test-support")]
        self.control.refuse(crate::graph::GraphError::Validation {
            component: _component,
            source: _reason,
        });
    }
}

/// A started continuous model's connection to its control, without exposing
/// the control's request sender or creating a second scheduling runtime.
pub struct TestClockSession {
    #[cfg(feature = "test-support")]
    inner: crate::test_support::TestSession,
}

/// Keeps a control's failure observation for one component generation.
pub struct TestClockObservation {
    _observer: Option<Arc<dyn PublicationObserver>>,
}

impl TestClockSession {
    /// Takes the next drain request, when one is waiting.
    pub fn begin(&mut self) -> bool {
        #[cfg(feature = "test-support")]
        return self.inner.begin();
        #[cfg(not(feature = "test-support"))]
        false
    }

    /// The wakeups of the controlled continuous model: one per drain request.
    pub fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        #[cfg(feature = "test-support")]
        return Some(Arc::new(ControlWakeup(self.inner.control.clone())));
        #[cfg(not(feature = "test-support"))]
        None
    }

    /// Completes the drain in progress with the output frontier it reached.
    pub fn complete(
        &mut self,
        _sequence: u64,
        _generation: u64,
        _persistent: bool,
        _publication: QueryPublicationMode,
    ) {
        #[cfg(feature = "test-support")]
        self.inner.complete(crate::test_support::DrainReport {
            physical_time_ms: self.inner.control.now(),
            output_sequence: _sequence,
            output_generation: _generation,
            output_persistent: _persistent,
            publication: _publication,
        });
    }
}

#[cfg(feature = "test-support")]
struct ControlWakeup(crate::test_support::ContinuousModelTestControl);

#[cfg(feature = "test-support")]
#[async_trait]
impl WakeupSource for ControlWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        self.0.notified().await;
        Ok(())
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        Ok(true)
    }
}
