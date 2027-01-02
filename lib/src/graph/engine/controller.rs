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
use drasi_contracts::contract::{Data, StopMode};
use drasi_graph_runner::StartedBy;
use futures::{
    future::{AbortHandle, Abortable, Aborted, BoxFuture},
    stream::FuturesUnordered,
    FutureExt, StreamExt,
};
use tokio::sync::{mpsc, oneshot, watch};
use tracing::Instrument;

pub(super) mod reconcile;

use super::specification::ResourceOwnership;
use super::{
    cancelled, check_descriptor, component_error, topology, DesiredRelationship, Graph,
    GraphControl, GraphError, GraphResult, GraphSnapshot, GraphState, NodeObject, NodeSnapshot,
};
use crate::graph::{
    BindingState, ComponentFailure, ComponentGeneration, ComponentHealth, ComponentId,
    ComponentLifecycle, ComponentName, CreationOutcome, DataAvailability, DeploymentReport,
    FailureDisposition, FailurePhase, GraphRevision, GraphSelection, LifecyclePolicy,
    ObservedComponent, ObservedGraph, ObservedRelationship, ObservedResource, OperationEpoch,
    OperationSummary, RealizationState, ResourceRealization, StartOutcome, StartReport,
    StopOutcome, StopReport,
};

mod additions;
mod begins_anew;
mod build;
mod command;
mod completion;
mod component_log;
mod data_flow;
mod dependencies;
mod deploy;
mod drain;
mod event_loop;
mod graph_control;
mod handle_requests;
mod instance;
mod later_side;
mod launch;
mod observations;
mod open_change;
mod operations;
mod retire;
mod selection;
mod shutdown;
mod staged;
mod start;
mod states;
mod stop;
mod switch;
mod to_run;

use begins_anew::begins_anew;
use build::*;
use command::*;
pub(super) use command::{command_channel, Command, CommandReceiver, CommandSender};
pub(super) use component_log::{of_the_flow as log_the_flow, Told};
use data_flow::{
    follow_graph, has_out_port, lets_the_runner_go, log_goes_on, log_opens, next_of_the_log,
    waits_for_room, waits_for_the_log, wired, Ask, Leaves, Link, NewPlace, NewSettings, OldPlace,
    SettingsOfWork,
};
pub(crate) use data_flow::{lost_inputs, FlowView};
pub(super) use data_flow::{DataFlow, HeldObject};
use dependencies::*;
use deploy::*;
pub(super) use deploy::{check_connection, is_refused_connection, record_refused_connection};
use drain::*;
pub(super) use event_loop::run;
use event_loop::*;
use graph_control::*;
use handle_requests::*;
pub(crate) use handle_requests::{AnotherObject, Asked};
pub(super) use instance::InstanceSlot;
use instance::*;
use later_side::LaterSide;
use observations::publish_changes;
#[cfg(test)]
pub(super) use observations::publish_state;
pub(super) use observations::{
    failure, initial_observations, mark_cleanup_required, publish_creating_if_pending,
    publish_disposing, publish_stopping_if_started, update,
};
use open_change::{ComesBack, OpenChange};
pub(crate) use open_change::{OpenChangePhase, OpenChangeStatus};
use operations::*;
use retire::*;
use selection::*;
pub(super) use shutdown::{cleanup, dispose_resources, needs_cleanup};
pub(super) use staged::Place;
use staged::{NodeOfChange, StagedPlace, Staging, ToStage};
use states::*;
pub(super) use states::{Completion, ExecutionTasks, Retirement};
pub(crate) use switch::NewObject;
use switch::{Answering, OldObject, Switch};
pub(super) use to_run::instance_stops;
use to_run::*;

#[cfg(test)]
mod tests;
