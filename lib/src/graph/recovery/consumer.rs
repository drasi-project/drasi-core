// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use drasi_contracts::sync::RwLockExt;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};

use async_trait::async_trait;
use drasi_contracts::{OutputReadError, QueryRecoveryHead, QueryRecoveryReader};
use tokio::sync::Mutex;

use crate::graph::{
    Component, ComponentDescriptor, ComponentId, EnvelopeReaction, InputEnvelope, OutputEnvelope,
    PipeRequirements, PortDescriptor, PortDirection, PortId, QueryChangeCodec, QueryHistoryError,
    QueryIdentityError, QueryRecoveryIdentity, QueryRecoveryView, QueryResults, ReactionCompletion,
    SnapshotConsumer, StreamId, SystemMetadata, Transformer, WakeupSource,
};

mod checkpointed;
mod progress;
mod replay;

pub use checkpointed::CheckpointedReaction;
use progress::*;
pub use progress::{
    ConsumerCheckpoint, ConsumerRecoveryError, DeliveryProgressResource, DeliveryProgressStore,
    IndexDeliveryProgress, MemoryDeliveryProgress,
};
pub(crate) use replay::LIB_QUERY_REPLAY;
pub use replay::{QueryReplayFactory, QueryReplayTransformer};
pub(crate) struct QueryResultsResource(pub Arc<dyn QueryRecoveryReader>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumerRecoveryPolicy {
    Strict,
    AutoReset,
    AutoSkipGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsumerRecoveryAction {
    ReplaceSnapshot,
    Skip,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerRecoveryDecision {
    version: u32,
    pub action: ConsumerRecoveryAction,
    #[serde(deserialize_with = "required_previous")]
    pub previous: Option<ConsumerCheckpoint>,
}

fn required_previous<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ConsumerCheckpoint>, D::Error> {
    <Option<ConsumerCheckpoint> as serde::Deserialize>::deserialize(deserializer)
}

impl ConsumerRecoveryDecision {
    const ANNOTATION: &'static str = "drasi.consumer-recovery-decision.v1";

    pub fn from_envelope(envelope: &crate::graph::ChangeEnvelope) -> anyhow::Result<Option<Self>> {
        let Some(entry) = envelope
            .annotations()
            .entries()
            .find(|entry| entry.key() == Self::ANNOTATION)
        else {
            return Ok(None);
        };
        let crate::graph::ContextValue::Bytes(bytes) = entry.value() else {
            return Err(
                ConsumerRecoveryError::InvalidDecision("annotation is not bytes".into()).into(),
            );
        };
        let decision: Self = serde_json::from_slice(&bytes)
            .map_err(|error| ConsumerRecoveryError::InvalidDecision(error.to_string()))?;
        if decision.version != 1 {
            return Err(ConsumerRecoveryError::InvalidDecision(format!(
                "unsupported decision version {}",
                decision.version
            ))
            .into());
        }
        Ok(Some(decision))
    }

    fn annotate(
        &self,
        envelope: &mut crate::graph::ChangeEnvelope,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        envelope.append_annotation(crate::graph::ContextEntry::try_new(
            component.clone(),
            Self::ANNOTATION,
            crate::graph::ContextValue::Bytes(Arc::from(serde_json::to_vec(self)?)),
        )?)?;
        Ok(())
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    use crate::test_fixtures::lifecycle_contexts;

    struct Reaction {
        descriptor: ComponentDescriptor,
        bound: bool,
        control: Option<crate::graph::ComponentControl>,
    }

    #[async_trait]
    impl Component for Reaction {
        fn description(&self) -> crate::graph::ComponentDescription {
            crate::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        fn binds_inputs(&self) -> bool {
            true
        }
        async fn bind_inputs(&mut self, _: &[crate::graph::InputBinding]) -> anyhow::Result<()> {
            self.bound = true;
            Ok(())
        }
        fn requires_readiness_confirmation(&self) -> bool {
            true
        }
        fn bind_control(&mut self, control: crate::graph::ComponentControl) {
            self.control = Some(control);
        }
        fn configuration(&self) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({"kind": "capable"}))
        }
        async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
            anyhow::ensure!(self.bound, "input binding was lost");
            self.control
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("control binding was lost"))?
                .ready()?;
            Ok(())
        }
        crate::passive_component_lifecycle!(initialize, pause, resume, stop);
        async fn dispose(&mut self, _context: &crate::graph::DisposeContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl EnvelopeReaction for Reaction {
        fn completion(&self) -> ReactionCompletion {
            ReactionCompletion::Handled
        }
        fn batching(&self) -> anyhow::Result<Option<crate::graph::ReactionBatching>> {
            Ok(Some(crate::graph::ReactionBatching {
                max_inputs: 2,
                max_operations: 8,
                max_bytes: 4096,
                max_delay_ms: 10,
            }))
        }
        async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn wrapper_preserves_input_control_readiness_configuration_and_batch_policy() {
        let id = crate::test_fixtures::component_id(726);
        let plane = crate::graph::ControlPlane::new(4).unwrap();
        let generation = crate::graph::ComponentGeneration(1);
        let (control, _receiver) = plane.attach(id.clone(), generation).unwrap();
        let inner = Reaction {
            descriptor: ComponentDescriptor::try_new(
                id.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            bound: false,
            control: None,
        };
        let progress = Arc::new(MemoryDeliveryProgress::default());
        let stream = StreamId::try_new("replay/out").unwrap();
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
        let mut wrapped = CheckpointedReaction::new(Box::new(inner), progress.clone()).unwrap();
        assert!(wrapped.binds_inputs());
        assert!(wrapped.requires_readiness_confirmation());
        assert_eq!(wrapped.batching().unwrap().unwrap().max_inputs, 2);
        assert_eq!(wrapped.configuration().unwrap()["inner"]["kind"], "capable");
        wrapped.bind_inputs(&[]).await.unwrap();
        wrapped.bind_control(control);
        wrapped.start(&lifecycle_contexts::start()).await.unwrap();
        assert!(plane.is_ready(&id, generation));
        assert!(wrapped.handle_batch(Vec::new()).await.is_err());
        wrapped.stop(&lifecycle_contexts::stop()).await.unwrap();
        for _ in 0..2 {
            wrapped.dispose(&lifecycle_contexts::erase()).await.unwrap();
        }
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
    }
}
