// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Update boundaries of the settings every network ingress source shares,
//! declared once so the HTTP, gRPC and OTel sources agree.

use drasi_plugin_sdk::{lifecycle::UpdateBoundary, update_planning::BoundaryPlanner};

/// The shared ingress settings of one source configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngressFields {
    /// `timeoutMs`.
    pub timeout_ms: u64,
    /// `maxMessageBytes`.
    pub max_message_bytes: usize,
    /// `ingressCapacity`.
    pub ingress_capacity: usize,
}

/// Classifies changes to the shared ingress settings.
///
/// Each takes effect at `Stop`: a source's transport binds them when its
/// listener starts. The gRPC server sets its transport deadline above
/// `timeoutMs` and its decoder limit to `maxMessageBytes`, and the admission
/// queue is sized by `ingressCapacity`, so none can change under a running
/// listener even where the ingress itself reads a value per request.
pub fn ingress_fields(
    planner: &mut BoundaryPlanner,
    current: IngressFields,
    proposed: IngressFields,
) {
    let (c, p) = (current, proposed);
    planner.field(
        "timeoutMs",
        c.timeout_ms != p.timeout_ms,
        UpdateBoundary::Stop,
    );
    planner.field(
        "maxMessageBytes",
        c.max_message_bytes != p.max_message_bytes,
        UpdateBoundary::Stop,
    );
    planner.field(
        "ingressCapacity",
        c.ingress_capacity != p.ingress_capacity,
        UpdateBoundary::Stop,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shared_ingress_field_restarts_the_listener() {
        let current = IngressFields {
            timeout_ms: 1000,
            max_message_bytes: 1024,
            ingress_capacity: 8,
        };
        for proposed in [
            IngressFields {
                timeout_ms: 2000,
                ..current
            },
            IngressFields {
                max_message_bytes: 2048,
                ..current
            },
            IngressFields {
                ingress_capacity: 16,
                ..current
            },
        ] {
            let mut planner = BoundaryPlanner::default();
            ingress_fields(&mut planner, current, proposed);
            assert!(!planner.assessment().preserves_at(UpdateBoundary::Pause));
        }
    }
}
