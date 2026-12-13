// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! DrasiLib integration tests: pipes, journals and QoS, source admission and reaction delivery.

#[path = "../support/mod.rs"]
mod support;

mod byte_budgets;
mod journal_budgets;
mod outbox_serialization_throughput_probe;
mod pipe_profiles;
mod qos_late_subscribers;
mod qos_producer_restart;
mod reaction_batching;
mod reaction_delivery_failures;
mod retained_pipes;
mod source_admission_activation;
mod source_admission_feedback_shutdown;
