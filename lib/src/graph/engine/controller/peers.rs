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

//! The peer driver that delivers control notifications between connected components.

use super::*;

pub(super) struct PeerDriver {
    pub(super) plane: Arc<crate::graph::control::ControlPlane>,
    pub(super) control: crate::graph::ComponentControl,
    pub(super) inbox: mpsc::Receiver<crate::graph::PeerMessage>,
    pub(super) handler: watch::Receiver<Option<Arc<dyn crate::graph::ControlHandler>>>,
    pub(super) ports: crate::graph::BootstrapPorts,
    pub(super) catalogue: crate::graph::OutputCatalogue,
    pub(super) reads: FuturesUnordered<BoxFuture<'static, ()>>,
}

impl PeerDriver {
    pub(super) async fn handle_next(&mut self) -> anyhow::Result<bool> {
        loop {
            let mut status_changes = self.plane.subscribe();
            let message = loop {
                if let Some(message) = self
                    .plane
                    .take_status(self.control.id(), self.control.generation())?
                {
                    break message;
                }
                tokio::select! {
                    _ = self.reads.next(), if !self.reads.is_empty() => continue,
                    message = self.inbox.recv() => match message {
                        Some(message) => break message,
                        None => return Ok(false),
                    },
                    changed = status_changes.changed() => { changed?; }
                }
            };
            let mut changes = self.plane.subscribe();
            if let Err(error) = self.plane.validate_delivery(&message) {
                log::debug!(
                    "Discarding obsolete peer notification for {}: {error}",
                    self.control.id()
                );
                continue;
            }
            if let Some(read) = crate::graph::graph_bootstrap::materialized_session(
                &self.ports,
                &self.catalogue,
                self.control.id(),
                &message,
            ) {
                let plane = self.plane.clone();
                self.reads.push(
                    async move {
                        tokio::pin!(read);
                        loop {
                            if plane.validate_delivery(&message).is_err() {
                                break;
                            }
                            tokio::select! {
                                biased;
                                changed = changes.changed() => if changed.is_err() { break; },
                                _ = &mut read => break,
                            }
                        }
                    }
                    .boxed(),
                );
                continue;
            }
            let callback = self.handler.borrow().clone();
            if let Some(callback) = callback {
                let pending = callback.on_message(message.clone(), self.control.clone());
                tokio::pin!(pending);
                loop {
                    tokio::select! {
                        biased;
                        changed = changes.changed() => {
                            if changed.is_err() || self.plane.validate_delivery(&message).is_err() {
                                return Ok(true);
                            }
                        }
                        _ = self.reads.next(), if !self.reads.is_empty() => (),
                        result = &mut pending => {
                            result?;
                            return Ok(true);
                        }
                    }
                }
            } else if matches!(
                message.notification,
                crate::graph::ControlNotification::Custom { .. }
                    | crate::graph::ControlNotification::BootstrapRequest(_)
            ) {
                anyhow::bail!(
                    "component {} has no handler for a custom control message",
                    self.control.id()
                );
            }
            return Ok(true);
        }
    }

    pub(super) async fn advance(
        mut self,
        registration: AbortRegistration,
        identity: super::super::execution::Identity,
    ) -> ControlCompletion {
        let component = self.control.id().clone();
        let generation = self.control.generation();
        let result = identity
            .run(async {
                Abortable::new(
                    async {
                        while self
                            .handle_next()
                            .await
                            .map_err(|error| identity.error(error))?
                        {}
                        Ok(())
                    },
                    registration,
                )
                .await
                .unwrap_or(Err(GraphError::Cancelled))
            })
            .await;
        let next = result
            .as_ref()
            .is_err_and(|error| !error.damages_generation())
            && identity.slot.damage().is_none();
        ControlCompletion {
            component,
            generation,
            result: Ok(result.map_err(anyhow::Error::new)),
            next: next.then_some(self),
        }
    }
}
