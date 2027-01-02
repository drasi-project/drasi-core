// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Requests that change the graph ([`Request`]) and the chain a program
//! writes to send one ([`ChangeRequest`]): `lib.apply(definition)`, the
//! options as words in the call, then `.await`.
//!
//! ```no_run
//! # use drasi_lib::{DrasiLib, management::Request, definition::GraphDefinition};
//! # async fn example(lib: &DrasiLib, definition: GraphDefinition, part: GraphDefinition) -> drasi_lib::Result<()> {
//! lib.apply(definition).await?;                                // a full definition
//! lib.apply(Request::merge(part).remove("audit")).await?;      // a partial definition
//! lib.update_component("big-orders", |entry| entry).begin_again("big-orders").await?;
//! # Ok(())
//! # }
//! ```
//!
//! A request says which of the two it is:
//!
//! - best effort, the default: DrasiLib carries the change out one component at a time and
//!   puts nothing back;
//! - all-or-nothing ([`ChangeRequest::all_or_nothing`]): the change is applied whole within a
//!   time limit, or the configuration from before it is put back.
//!
//! And it says how the change stops a component, for example one that it removes:
//!
//! - drain then stop, the default: the component finishes the records that it has and those
//!   that wait for it;
//! - stop at once ([`ChangeRequest::stop_at_once`]): it ends its work at once, and what waits
//!   is not processed.

use std::{marker::PhantomData, time::Duration};

use drasi_contracts::{
    configuration_change::{ChangeMode, ConfigurationChange},
    contract::Loss,
};

use super::{
    apply::Words, ApplyMode, ApplyOptions, ChangeStop, HostChange, PermanentValues, RequestMode,
};
use crate::builder::{Beside, Entry};
use crate::definition::{
    ComponentEntry, DefinitionError, DefinitionIssue, GraphDefinition, RoleSection,
};
use crate::DrasiLib;

/// What a request asks DrasiLib to change.
#[derive(Debug, Clone)]
#[must_use]
pub struct Request {
    pub(crate) kind: RequestKind,
    /// Why the request is refused when it is sent, if it is.
    pub(crate) problem: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum RequestKind {
    /// A full definition: what it leaves out is removed.
    Replace(Box<GraphDefinition>),
    /// A partial definition: its entries are added or updated, and the
    /// components named in `remove` are removed.
    Merge {
        put: Box<GraphDefinition>,
        remove: Vec<String>,
    },
    /// A host's change of its own components.
    Host(HostChange),
    /// The configuration of a stored snapshot, as a full definition.
    Snapshot(String),
    /// Make environment and parameter references permanent.
    MakePermanent(PermanentValues),
}

impl Request {
    /// A full definition: the instance's whole graph. What it leaves out is
    /// removed. A [`GraphDefinition`] converts into it.
    pub fn replace(definition: GraphDefinition) -> Self {
        Self {
            kind: RequestKind::Replace(Box::new(definition)),
            problem: None,
        }
    }

    /// A partial definition: its entries are added, or update the entry of
    /// the same name; what it does not name keeps its configuration.
    pub fn merge(definition: GraphDefinition) -> Self {
        Self {
            kind: RequestKind::Merge {
                put: Box::new(definition),
                remove: Vec::new(),
            },
            problem: None,
        }
    }

    /// A partial definition that only removes the component `name`, with
    /// everything it holds: `Request::merge(GraphDefinition::new()).remove(name)`.
    /// Preview it to see what a removal would do.
    pub fn removal(name: impl Into<String>) -> Self {
        Self::merge(GraphDefinition::new()).remove(name)
    }

    /// Also removes the component `name`, with everything it holds. Only a
    /// partial definition ([`Self::merge`]) names removals; on any other
    /// request the request is refused when it is sent.
    pub fn remove(mut self, name: impl Into<String>) -> Self {
        match &mut self.kind {
            RequestKind::Merge { remove, .. } => remove.push(name.into()),
            _ => {
                self.problem.get_or_insert_with(|| {
                    format!(
                        "only a partial definition (Request::merge) names removals; this request names `{}`",
                        name.into()
                    )
                });
            }
        }
        self
    }

    /// A host's change of its own components
    /// ([`crate::DrasiLibBuilder::with_host_owner`]).
    pub fn host(change: HostChange) -> Self {
        Self {
            kind: RequestKind::Host(change),
            problem: None,
        }
    }

    /// The configuration of the stored snapshot `name`, as a full
    /// definition.
    pub fn snapshot(name: impl Into<String>) -> Self {
        Self {
            kind: RequestKind::Snapshot(name.into()),
            problem: None,
        }
    }

    /// Makes the `selection` of environment and parameter references
    /// permanent: each is stored as the value it has in this run.
    pub fn make_permanent(selection: PermanentValues) -> Self {
        Self {
            kind: RequestKind::MakePermanent(selection),
            problem: None,
        }
    }
}

impl From<GraphDefinition> for Request {
    fn from(definition: GraphDefinition) -> Self {
        Self::replace(definition)
    }
}

/// What a request does, as DrasiLib carries it out.
pub(crate) enum Action {
    /// A request of its own.
    Request(Request),
    /// One new entry; refused when the name is taken.
    Add {
        section: RoleSection,
        name: String,
        entry: Result<ComponentEntry, String>,
        beside: Option<Beside>,
    },
    /// One existing entry, read at a revision, edited and sent back at it.
    Update {
        name: String,
        edit: Box<dyn FnOnce(Entry) -> Entry + Send>,
    },
}

/// The options of a request, written as words in the call. Each kind of request takes the
/// all-or-nothing word: also one that brings an object of the program, one of a host for its
/// own components, and one that makes values permanent.
#[derive(Default)]
pub(crate) struct RequestOptions {
    /// Best effort when the request does not say it.
    pub(crate) change_mode: Option<ChangeMode>,
    /// None for the limit of the instance.
    pub(crate) time_limit: Option<Duration>,
    /// Drain then stop when the request does not say it.
    pub(crate) change_stop: Option<ChangeStop>,
    pub(crate) request_id: Option<String>,
    pub(crate) expected_revision: Option<u64>,
    pub(crate) words: Words,
    pub(crate) mode: Option<ApplyMode>,
    /// The program accepts that an instance on disk keeps its configuration no longer.
    pub(crate) ending_persistence: bool,
}

impl RequestOptions {
    /// Which of the two the request is, in an instance whose all-or-nothing changes have the
    /// limit `of_instance`. Every request can be either (unit rule 18).
    ///
    /// # Errors
    ///
    /// Returns a refusal of a time limit that the request cannot have.
    pub(crate) fn request_mode(
        &self,
        of_instance: Duration,
    ) -> Result<RequestMode, DefinitionError> {
        let mode = RequestMode {
            all_or_nothing: None,
            stop: self.change_stop.unwrap_or_default(),
            ending_persistence: self.ending_persistence,
        };
        if self.change_mode != Some(ChangeMode::AllOrNothing) {
            return match self.time_limit {
                None => Ok(mode),
                Some(_) => Err(DefinitionError::single(
                    "time_limit",
                    "only an all-or-nothing change has a time limit, and this request is best effort",
                )),
            };
        }
        let limit = self.time_limit.unwrap_or(of_instance);
        if !crate::config::is_time_limit(limit) {
            return Err(DefinitionError::single(
                "all_or_nothing",
                "the time limit of `all_or_nothing` must be positive and representable",
            ));
        }
        Ok(RequestMode {
            all_or_nothing: Some(limit),
            ..mode
        })
    }
}

/// A request on its way to DrasiLib: options are chained on it, and
/// `.await` sends it. `T` is what it answers: an [`super::ApplyOutcome`]
/// for [`DrasiLib::apply`] and its shortcuts, a [`Preview`] for
/// [`DrasiLib::preview`], a [`crate::application::ResultsView`] for
/// [`DrasiLib::add_results_view`].
#[must_use = "a request does nothing until it is awaited"]
pub struct ChangeRequest<'a, T> {
    pub(crate) lib: &'a DrasiLib,
    pub(crate) action: Action,
    pub(crate) options: RequestOptions,
    pub(crate) answer: PhantomData<fn() -> T>,
}

impl<'a, T> ChangeRequest<'a, T> {
    pub(crate) fn new(lib: &'a DrasiLib, action: Action) -> Self {
        Self {
            lib,
            action,
            options: RequestOptions::default(),
            answer: PhantomData,
        }
    }

    /// Each component is changed on its own: one that fails stays failed, and nothing is put
    /// back. This is the default. Of this word and the two for all-or-nothing the last one
    /// counts.
    pub fn best_effort(mut self) -> Self {
        self.options.change_mode = Some(ChangeMode::BestEffort);
        self.options.time_limit = None;
        self
    }

    /// The change is applied whole within `limit`, or the configuration from before it is put
    /// back ([`crate::status::ChangeEnd::PutBack`]), as a revision of its own. The limit counts
    /// from the acceptance, by the clock, also while the instance is stopped.
    ///
    /// The change is open from its acceptance to its end, and every other definition is refused
    /// with [`crate::DrasiError::ChangeInProgress`] meanwhile. DrasiLib first prepares it: it
    /// builds each new object beside the graph, which goes on with the configuration from
    /// before the change. When all are ready, each component of the change goes over to its new
    /// settings, and when all have done so the change is applied. What it removes goes after
    /// that. A component whose input nothing gives is Blocked, and holds nothing open.
    ///
    /// The change is put back when a component of it fails, also with an error that another
    /// try could pass; when the limit passes, for example because a part that a new object
    /// needs is absent, or because a component that an earlier change removed has not left and
    /// has still the name of a new one; when [`DrasiLib::withdraw`] withdraws it; and when a new
    /// process opens the instance. A component that had begun again with the change begins again
    /// when it is put back.
    ///
    /// An object of the program ([`Entry::object`]) belongs to DrasiLib from the request on.
    /// The put-back of the change ends it: DrasiLib disposes it if it has called its
    /// `initialize`, and drops it. The graph cannot build it again, so the program builds a
    /// new object and sends a new request with it. A request with the ID of the one that was
    /// put back gets the earlier answer, and its object is dropped unused. A change that
    /// removes a component with such an object removes it last, so after a put-back the
    /// component goes on with it.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use drasi_lib::{contract::Component, status::ChangeEnd, Bootstrap, DrasiLib, Entry};
    /// # async fn example<Email: Component>(core: &DrasiLib, email: Email) -> drasi_lib::Result<()> {
    /// let email = Entry::object(email)
    ///     .input("big-orders")
    ///     .bootstrap(Bootstrap::None);
    /// let change = core
    ///     .add_reaction("email", email)
    ///     .all_or_nothing(Duration::from_secs(60))
    ///     .await?;
    /// if let ChangeEnd::PutBack { reason, .. } = core.settled(change.revision).await?.ended {
    ///     println!("`email` and its object are gone: {reason}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The request is refused, and nothing is opened, when `limit` is zero or no clock can
    /// hold it, when the request has a [`Self::replace`] or a [`Self::begin_again`], when it
    /// puts another kind or another ID under the name of a component, and when it changes a
    /// resource that a built component uses.
    pub fn all_or_nothing(mut self, limit: Duration) -> Self {
        self.options.change_mode = Some(ChangeMode::AllOrNothing);
        self.options.time_limit = Some(limit);
        self
    }

    /// [`Self::all_or_nothing`] with the time limit of the instance: its setting
    /// `instance.changeTimeLimitMs` when the instance was built, or 60 seconds.
    pub fn all_or_nothing_default(mut self) -> Self {
        self.options.change_mode = Some(ChangeMode::AllOrNothing);
        self.options.time_limit = None;
        self
    }

    /// What the change stops finishes its work first: the record that it works on, and every
    /// record that waits for it. This is the default. Of this word and [`Self::stop_at_once`]
    /// the last one counts.
    ///
    /// For example, `big-orders` reads `orders`, and `email` reads `big-orders`. When
    /// `big-orders` is removed, it works through the orders that wait for it, `email` sends
    /// what comes of them, and then both stop. Only `email` stays, and it is Blocked.
    ///
    /// The setting `cleanupTimeoutMs` of the instance is the limit for the work of each
    /// component. What is not finished then is lost, as it is with [`Self::stop_at_once`]. A
    /// step that fails ends the work of its component too, and what waits for it is lost.
    pub fn drain_then_stop(mut self) -> Self {
        self.options.change_stop = Some(ChangeStop::DrainThenStop);
        self
    }

    /// What the change stops ends its work at once: a step that runs is cut, and the records
    /// that wait are not processed. The word holds for every component that the change stops:
    /// one that it removes or that gets a new object, each reader that loses its sender or the
    /// OUT port that it reads, and each component that uses a resource which the change removes
    /// or changes.
    ///
    /// ```no_run
    /// # async fn example(core: &drasi_lib::DrasiLib) -> drasi_lib::Result<()> {
    /// // `big-orders` is behind by an hour, and nobody needs what it would still send.
    /// core.remove_component("big-orders").stop_at_once().await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// - A removed component loses everything that waits for it, and so do its readers: also
    ///   what it had sent before the request. A reader that stays is Blocked, and keeps its
    ///   place at each of its other senders. [`DrasiLib::preview`] lists what is lost.
    /// - A component that keeps its data and its senders loses nothing: at its next start the
    ///   record comes again whose step was cut, and then those that waited. So what that step
    ///   did outside the graph can happen twice, for example a mail that was sent already.
    /// - The word says how a component is stopped, and not when. A component that gets a new
    ///   object works on until that object is ready. An all-or-nothing change removes last, and
    ///   its put-back stops in the same way as the change.
    /// - A stop that is under way keeps its way: a later request with this word does not hurry
    ///   it. Only the setting `cleanupTimeoutMs` of the instance ends its work.
    pub fn stop_at_once(mut self) -> Self {
        self.options.change_stop = Some(ChangeStop::StopAtOnce);
        self
    }

    /// The request's idempotency ID: the same request sent again with it
    /// gets the first answer, and another request with it is refused with
    /// [`crate::DrasiError::RequestConflict`]. Default: a new ID.
    pub fn request_id(mut self, request_id: impl Into<String>) -> Self {
        self.options.request_id = Some(request_id.into());
        self
    }

    /// Refuses the request with [`crate::DrasiError::RevisionConflict`]
    /// unless the accepted configuration is at `revision`.
    pub fn expected_revision(mut self, revision: u64) -> Self {
        self.options.expected_revision = Some(revision);
        self
    }

    /// Builds a new object for the component `name`, also when the request changes nothing
    /// of it. It keeps its data, unless the settings that the request changes lose it. A
    /// component without an object gets nothing from it. It starts nothing: a component
    /// that is stopped stays stopped with its new object.
    ///
    /// The request is refused when its configuration has no component of that name, or the
    /// program supplied the object of the component ([`Entry::object`]), which the graph
    /// cannot build again.
    pub fn replace(mut self, name: impl Into<String>) -> Self {
        self.options.words.replace.push(name.into());
        self
    }

    /// The component `name` throws its data away and begins again with a new object, by its
    /// way of starting, and so does each reader after it. [`DrasiLib::preview`] lists them
    /// ([`Preview::loses`]). It starts nothing that is stopped, and it is refused as
    /// [`Self::replace`] is. After a creation that failed for good it is the way to another
    /// try: the graph builds the object and starts it, if the component is to run.
    pub fn begin_again(mut self, name: impl Into<String>) -> Self {
        self.options.words.begin_again.push(name.into());
        self
    }

    /// Sets the options from one value, for a host that builds them from
    /// data. A field that is `None` or empty leaves the option as it is;
    /// [`ApplyMode::Merge`] makes a full definition a partial one. A
    /// [`ApplyOptions::change_mode`] says the time limit too: without a
    /// [`ApplyOptions::time_limit`] it is the one of the instance.
    pub fn options(mut self, options: ApplyOptions) -> Self {
        let ApplyOptions {
            mode,
            request_id,
            expected_revision,
            replace,
            begin_again,
            change_mode,
            time_limit,
            change_stop,
        } = options;
        if change_mode.is_some() {
            self.options.change_mode = change_mode;
            self.options.time_limit = None;
        }
        if time_limit.is_some() {
            self.options.time_limit = time_limit;
        }
        if change_stop.is_some() {
            self.options.change_stop = change_stop;
        }
        if request_id.is_some() {
            self.options.request_id = request_id;
        }
        if expected_revision.is_some() {
            self.options.expected_revision = expected_revision;
        }
        self.options.words.replace.extend(replace);
        self.options.words.begin_again.extend(begin_again);
        self.options.mode = Some(mode);
        self
    }

    /// Accepts that the instance keeps its configuration no longer. An object of the program
    /// ([`Entry::object`]) is code, which no store on disk can hold, so an instance that
    /// keeps its configuration on disk refuses it without this word, with
    /// [`crate::DrasiError::WouldEndPersistence`].
    ///
    /// With the word the instance takes the object, and from that acceptance on every change
    /// of the configuration, every snapshot and every receipt is in memory only. The store on
    /// disk has the configuration as it was just before, and a new instance on it starts from
    /// there, without the object and without what came later. The keeping does not begin
    /// again in this instance, also when the component is removed or its change is put back.
    /// [`DrasiLib::status`] says it, with the last revision on disk
    /// ([`crate::status::Persistence::Ended`]). Components still keep their data on disk.
    ///
    /// The word changes nothing for a request without an object, for one that is refused, and
    /// for an instance that keeps its configuration in memory, also since an earlier object.
    /// A logged graph takes no object, with the word or without it.
    ///
    /// ```no_run
    /// # use drasi_lib::{contract::Component, status::Persistence, Bootstrap, DrasiLib, Entry};
    /// # async fn example<Email: Component>(core: &DrasiLib, email: Email) -> drasi_lib::Result<()> {
    /// let email = Entry::object(email)
    ///     .input("big-orders")
    ///     .bootstrap(Bootstrap::None);
    /// core.add_reaction("email", email).ending_persistence().await?;
    /// if let Persistence::Ended { last_on_disk } = core.status().await?.persistence {
    ///     println!("the next instance starts from revision {last_on_disk}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn ending_persistence(mut self) -> Self {
        self.options.ending_persistence = true;
        self
    }
}

/// What a request would do ([`DrasiLib::preview`]). Nothing is stored.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Preview {
    /// The change the request would make: each operation, and what a
    /// removal would throw away that its subscribers have not read
    /// (`erased_unread`).
    pub change: ConfigurationChange,
    /// What would wait, and which waits the request would make and clear:
    /// what [`DrasiLib::apply`] then answers ([`super::ApplyOutcome::findings`],
    /// `lib/spec/graph_topology.qnt`, V1).
    pub findings: super::Findings,
    /// What the change would throw away, by the name of the component. A component that
    /// loses nothing is not in it.
    pub loses: Vec<PlannedLoss>,
    /// The normal form of the definition (3.13), with each omitted `version`
    /// filled from the instance's component types: what
    /// [`DrasiLib::export_definition`] writes once the definition is applied.
    /// `None` for a request that does not give the whole graph.
    pub normal_form: Option<GraphDefinition>,
    /// Whether the instance would keep its configuration on disk no longer
    /// ([`ChangeRequest::ending_persistence`]).
    pub ends_persistence: bool,
}

/// What a change would throw away at one component ([`Preview::loses`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlannedLoss {
    /// The name of the component, which the change can remove.
    pub component: String,
    /// [`Loss::Object`]: it gets a new object, which goes on with the data. [`Loss::Data`]:
    /// it is removed, or it begins again. It begins again for its own change, and also when a
    /// component that it reads leaves, comes back or is another one under the same name. A
    /// reader of a component that begins again does so too, on the object that it has. Never
    /// [`Loss::None`].
    pub loss: Loss,
}

/// What is wrong with a full definition ([`DrasiLib::validate`]).
///
/// Faults are mistakes that the entries themselves decide, each with its
/// place. A mistake that only the plugin finds when it builds the object is
/// not here: the component fails when it is built.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Validation {
    /// Every fault, in document order.
    pub faults: Vec<DefinitionIssue>,
    /// For a definition with no fault, every wait it would have once it is
    /// applied, validated against the empty graph
    /// (`lib/spec/graph_topology.qnt`, V1): the list of what needs fixing
    /// it would then give ([`crate::status::Cause`]), while nothing fails and
    /// no component is stopped. Empty when the definition has a fault.
    pub will_wait: Vec<crate::status::Cause>,
}

impl Validation {
    /// Whether the definition has no fault and nothing in it would wait.
    pub fn is_clean(&self) -> bool {
        self.faults.is_empty() && self.will_wait.is_empty()
    }
}
