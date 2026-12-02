// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: pipes, journals and QoS, source admission and sink delivery.

#[path = "../support/mod.rs"]
mod support;

mod byte_budgets;
mod journal_budgets;
mod outbox_serialization_throughput_probe;
mod pipe_profiles;
mod qos_late_subscribers;
mod retained_pipes;
mod sink_batching;
mod sink_delivery_failures;
mod source_admission_activation;
mod source_admission_feedback_shutdown;
