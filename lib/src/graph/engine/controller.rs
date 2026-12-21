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

use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex},
    task::Poll,
};

use chrono::Utc;
use futures::{
    future::{AbortHandle, AbortRegistration, Abortable, Aborted, BoxFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::Instrument;

pub(super) mod reconcile;

use super::specification::{ConstructionContext, ResourceOwnership};
use super::{
    cancelled, check_descriptor, component_error, run_node, topology, EdgeSnapshot, Graph,
    GraphControl, GraphError, GraphResult, GraphSnapshot, GraphState, Incoming, NodeObject,
    NodeSnapshot, Outgoing, PipeGuard,
};
use crate::graph::{
    ActivationCoupling, BindingState, ComponentFailure, ComponentGeneration, ComponentHealth,
    ComponentId, ComponentLifecycle, ComponentName, CreationOutcome, DataAvailability,
    DeploymentReport, FailureDisposition, FailurePhase, GraphRevision, GraphSelection,
    HealthObservation, LifecyclePolicy, ObservedComponent, ObservedGraph, ObservedRelationship,
    ObservedResource, OperationEpoch, OperationSummary, PortId, RealizationState,
    ResourceRealization, StartOutcome, StartReport, StopOutcome, StopReport,
};

mod additions;
mod command;
mod compatibility;
mod completion;
mod connections;
mod dependencies;
mod deploy;
mod drain;
mod event_loop;
mod graph_control;
mod handle_requests;
mod instance;
mod launch;
mod observations;
mod operations;
mod peers;
mod retire;
mod selection;
mod shutdown;
mod start;
mod states;
mod stop;
mod wiring;

use additions::*;
use command::*;
pub(super) use command::{command_channel, Command, CommandReceiver, CommandSender};
use compatibility::*;
pub(super) use compatibility::{
    check_edge_compatibility, is_edge_incompatibility, record_incompatible_edge,
};
use dependencies::*;
use deploy::*;
use drain::*;
pub(super) use event_loop::run;
use event_loop::*;
use graph_control::*;
use handle_requests::*;
pub(super) use instance::InstanceSlot;
use instance::*;
#[cfg(test)]
pub(super) use observations::publish_state;
pub(super) use observations::{
    failure, initial_observations, mark_cleanup_required, publish_creating_if_pending,
    publish_disposing, publish_stopping_if_started, update,
};
use operations::*;
use peers::*;
use retire::*;
use selection::*;
use shutdown::*;
pub(super) use shutdown::{cleanup, dispose_resources, needs_cleanup};
use states::*;
pub(super) use states::{
    Completion, ControlCompletion, DrainCompletion, ExecutionTasks, Retirement,
};
use wiring::*;

#[cfg(test)]
mod tests;
