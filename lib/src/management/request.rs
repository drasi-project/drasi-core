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
//! # Ok(())
//! # }
//! ```
//!
//! Every change in this version is best effort: DrasiLib carries the change
//! out one component at a time and puts nothing back.

use std::{marker::PhantomData, sync::Arc};

use drasi_contracts::configuration_change::{ConfigurationChange, Directive};

use super::{ApplyMode, ApplyOptions, HostChange, PermanentValues};
use crate::application::{ApplicationConstructor, ResultsView};
use crate::builder::Entry;
use crate::definition::{ComponentEntry, DefinitionIssue, GraphDefinition, RoleSection};
use crate::graph::ComponentBatch;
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
        code: Option<Arc<dyn ApplicationConstructor>>,
    },
    /// One existing entry, read at a revision, edited and sent back at it.
    Update {
        name: String,
        edit: Box<dyn FnOnce(Entry) -> Entry + Send>,
    },
}

/// The options of a request, written as words in the call.
#[derive(Default)]
pub(crate) struct RequestOptions {
    pub(crate) request_id: Option<String>,
    pub(crate) expected_revision: Option<u64>,
    pub(crate) directives: Vec<Directive>,
    pub(crate) mode: Option<ApplyMode>,
    pub(crate) provided: Option<ComponentBatch>,
}

/// A request on its way to DrasiLib: options are chained on it, and
/// `.await` sends it. `T` is what it answers: an [`super::ApplyOutcome`]
/// for [`DrasiLib::apply`] and its shortcuts, a [`Preview`] for
/// [`DrasiLib::preview`], a [`ResultsView`] for
/// [`DrasiLib::add_results_view`].
#[must_use = "a request does nothing until it is awaited"]
pub struct ChangeRequest<'a, T> {
    pub(crate) lib: &'a DrasiLib,
    pub(crate) action: Action,
    pub(crate) options: RequestOptions,
    pub(crate) view: Option<ResultsView>,
    pub(crate) answer: PhantomData<fn() -> T>,
}

impl<'a, T> ChangeRequest<'a, T> {
    pub(crate) fn new(lib: &'a DrasiLib, action: Action) -> Self {
        Self {
            lib,
            action,
            options: RequestOptions::default(),
            view: None,
            answer: PhantomData,
        }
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

    /// Adds a one-time directive, naming components by name.
    pub fn directive(mut self, directive: Directive) -> Self {
        self.options.directives.push(directive);
        self
    }

    /// Adds one-time directives, naming components by name.
    pub fn directives(mut self, directives: impl IntoIterator<Item = Directive>) -> Self {
        self.options.directives.extend(directives);
        self
    }

    /// Sets the options from one value, for a host that builds them from
    /// data. A field that is `None` or empty leaves the option as it is;
    /// [`ApplyMode::Merge`] makes a full definition a partial one.
    pub fn options(mut self, options: ApplyOptions) -> Self {
        let ApplyOptions {
            mode,
            request_id,
            expected_revision,
            directives,
        } = options;
        if request_id.is_some() {
            self.options.request_id = request_id;
        }
        if expected_revision.is_some() {
            self.options.expected_revision = expected_revision;
        }
        self.options.directives.extend(directives);
        self.options.mode = Some(mode);
        self
    }

    /// Hands DrasiLib objects the program built in its own code (supplied
    /// objects), with their connections. DrasiLib runs their lifecycle as
    /// it runs any component's, and cannot build them again, so an instance
    /// that holds one cannot be exported. In this version the batch goes in
    /// a request of its own: the request must be a partial definition with
    /// nothing in it (`Request::merge(GraphDefinition::new())`). The batch's
    /// components carry their own IDs, which the instance accepts only with
    /// [`crate::RuntimeConfig::allow_external_component_ids`].
    pub fn provide(mut self, batch: ComponentBatch) -> Self {
        self.options.provided = Some(batch);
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
