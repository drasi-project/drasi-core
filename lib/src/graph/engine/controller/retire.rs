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

//! Retiring members' resource handles and published metadata.

use super::*;

pub(super) struct RetirementCompletion {
    pub(super) slot: Option<Arc<InstanceSlot>>,
    pub(super) result: GraphResult<()>,
}

pub(super) fn retire_callback(
    graph: &Graph,
    operations: &mut Operations,
    slot: Option<Arc<InstanceSlot>>,
    call: impl FnOnce(&super::super::execution::TaskIdentity) -> GraphResult<()> + Send + 'static,
) -> GraphResult<()> {
    let identity: super::super::execution::TaskIdentity = match &slot {
        Some(slot) => super::super::execution::Identity {
            slot: slot.clone(),
            epoch: graph.observed().components[&slot.id].operation,
            phase: FailurePhase::Removal,
            action: "retire resource metadata",
        }
        .into(),
        None => super::super::execution::GraphIdentity {
            graph: graph.snapshot.id.clone(),
            run_epoch: graph.observed().run_epoch,
            phase: FailurePhase::Removal,
        }
        .into(),
    };
    let (abort, _registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .retirements
        .spawn(identity.clone(), abort, async move {
            let callback_identity = identity.clone();
            identity.run(async move { call(&callback_identity) }).await
        })?;
    operations.retirements.push(
        async move {
            RetirementCompletion {
                slot,
                result: joined.await.and_then(|result| result),
            }
        }
        .boxed(),
    );
    Ok(())
}

pub(super) fn drop_resource_handles(
    identity: &super::super::execution::TaskIdentity,
    handles: impl IntoIterator<Item = super::super::ResourceHandle>,
) -> GraphResult<()> {
    let errors: Vec<_> = handles
        .into_iter()
        .filter_map(|handle| {
            identity
                .call(|| {
                    drop(handle);
                    Ok(())
                })
                .err()
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors,
        })
    }
}

pub(super) fn retire_metadata(
    graph: &Graph,
    operations: &mut Operations,
    command: Command,
) -> GraphResult<()> {
    let slot = match &command {
        Command::ObserveResources {
            component,
            generation,
            ..
        }
        | Command::ObservePlugin {
            component,
            generation,
            ..
        } => graph
            .ids
            .get(component)
            .map(|index| graph.components[*index].clone())
            .filter(|slot| slot.generation == *generation),
        _ => None,
    };
    retire_callback(graph, operations, slot, move |identity| match command {
        Command::ObserveResources { bindings, .. } => {
            drop_resource_handles(identity, bindings.into_iter().map(|(_, handle)| handle))
        }
        command => identity.call(|| {
            drop(command);
            Ok(())
        }),
    })
}

pub(super) async fn flush_metadata(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    for (_, command) in std::mem::take(&mut graph.pending_metadata) {
        handle_command(graph, operations, controls, cancel, command, commands).await?;
    }
    Ok(())
}
