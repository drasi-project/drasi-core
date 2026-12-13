// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Saved handover state of a subscriber's bootstrap producers.

use super::*;

/// Opaque provider state is returned verbatim (including during an interrupted
/// first start). Output readers instead need the identity captured at the cut
/// and the *current applied* checkpoint, not an old snapshot sequence.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Handover {
    Output { producer: GraphProducerIdentity },
    Provider(Option<Bytes>),
}

pub(super) type Handovers = BTreeMap<OutputEndpoint, Handover>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProducerState {
    pub(super) component: ComponentId,
    pub(super) port: PortId,
    pub(super) state: Handover,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedSessions {
    pub(super) version: u32,
    pub(super) producers: Vec<ProducerState>,
}

pub(super) fn encode_sessions(states: &Handovers) -> anyhow::Result<Bytes> {
    let producers = states
        .iter()
        .map(|(endpoint, state)| ProducerState {
            component: endpoint.component.clone(),
            port: endpoint.port.clone(),
            state: state.clone(),
        })
        .collect();
    Ok(Bytes::from(serde_json::to_vec(&SavedSessions {
        version: 1,
        producers,
    })?))
}

pub(super) async fn saved_handovers(state: &dyn BootstrapState) -> anyhow::Result<Handovers> {
    let mut saved = Handovers::new();
    if let Some(bytes) = state.read().await? {
        let sessions: SavedSessions = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            sessions.version == 1,
            "invalid graph bootstrap state version"
        );
        for producer in sessions.producers {
            anyhow::ensure!(
                saved
                    .insert(
                        OutputEndpoint::new(producer.component, producer.port),
                        producer.state
                    )
                    .is_none(),
                "duplicate saved bootstrap producer"
            );
        }
    }
    Ok(saved)
}

#[derive(Default)]
pub(super) struct Collected {
    pub(super) watermarks: Vec<BootstrapWatermark>,
    pub(super) states: Handovers,
    pub(super) origins: BTreeMap<StreamId, OutputEndpoint>,
    pub(super) complete: bool,
}

pub(super) struct Prepared {
    pub(super) persistent: bool,
    pub(super) saved: Handovers,
    pub(super) replay: Vec<ChangeEnvelope>,
    pub(super) collected: Arc<Mutex<Collected>>,
}
