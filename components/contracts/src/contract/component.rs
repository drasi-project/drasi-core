// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::future::Future;

use super::{
    Build, ChangeStream, ComponentObject, Error, Loss, Outputs, Planned, Ports, Present, Record,
    Result, Settings, StartRequest, StateView, Step, StopMode,
};

/// Whether the data of a component stays when its object goes (Rule P10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Data {
    /// The data stays, for a later object.
    Keep,
    /// The component leaves the graph, so its data outside the graph goes too. It is the same
    /// for one that stays in the definition and whose data is erased, so that it begins again.
    ///
    /// The data can be that of an earlier object, also of an earlier process, and this object
    /// may never have started.
    Erase,
}

/// What every role shares: the settings, the ports and the six hooks (Rule
/// P2).
///
/// An author does not write this `impl`. `#[component("publisher/name")]` on
/// the `impl` of a role takes these methods out of it. A hook that has nothing
/// to do is not written.
pub trait Component: Sized + Send + Sync + 'static {
    /// The kind: `<publisher>.<role>/<name>`.
    const KIND: &'static str;
    /// The settings. Often the component itself.
    type Settings: Settings;

    /// Whether the author wrote `present_state`. The macro sets it.
    #[doc(hidden)]
    const GIVES_STATE: bool = false;

    /// Whether the author wrote `settings_changed`. The macro sets it.
    #[doc(hidden)]
    const TAKES_NEW_SETTINGS: bool = false;

    /// Makes the object. It opens nothing: `start` does.
    ///
    /// # Errors
    ///
    /// Returns an error when the object cannot be made.
    fn build(settings: Self::Settings, build: &Build) -> Result<Self>;

    /// Declares the ports, and what the component needs (Rules C1, K4).
    ///
    /// The graph asks for the ports before it reads any secret, so a setting of the
    /// type [`super::Secret`] holds a stand-in here and not its value.
    ///
    /// # Errors
    ///
    /// Returns an error for settings that no component can have.
    fn ports(_settings: &Self::Settings, _ports: &mut Ports) -> Result<()> {
        Ok(())
    }

    /// Says what a planned change throws away (Rule G6). The marks of the
    /// settings answer when it is not written.
    ///
    /// It gets the settings as the definition writes them: a setting that comes from a
    /// secret store is there with the reference to it, and not with its value. So a
    /// change of the value in the store is no change here. ([`Self::ports`] gets a
    /// stand-in in its place, because a reference may not be a value of the type.)
    ///
    /// New settings that change the names of the ports are a removal and an addition for
    /// the graph. The data goes then, whatever the answer here is.
    ///
    /// # Errors
    ///
    /// Returns an error to refuse the change.
    fn loses(change: &Planned<'_, Self::Settings>) -> Result<Loss> {
        Ok(change.from_marks())
    }

    /// Called once for each object, before its first start (Rule P2).
    fn initialize(&mut self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Called at each start, before `run` and the first step (Rule P2).
    fn start(&mut self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Called before a change that the graph makes to a running component (Rule
    /// P2).
    fn pause(&mut self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Called after a change that the graph made to a running component (Rule
    /// P2).
    fn resume(&mut self) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Called at each stop, after the drain (Rules P2, G4). With
    /// [`StopMode::Abort`] there was no drain, or it was cut: after a failure,
    /// at the time limit of a drain, and when a change says that it stops at
    /// once.
    fn stop(&mut self, _mode: StopMode) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Called once, at the end (Rule P2), also on an object that has never started. Open here
    /// what [`Data::Erase`] needs and `start` has not opened.
    fn dispose(&mut self, _data: Data) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }

    /// Takes new settings, when only settings with the mark `live` have changed. A
    /// component with such a setting must write it.
    ///
    /// The graph calls it on an object that is built and not Failed, whether or not the
    /// component runs, and never beside a step or another hook.
    ///
    /// An object that returns an error has changed nothing and still has its earlier
    /// settings: when a change is put back, the graph goes on with it. A panic damages the
    /// object.
    fn settings_changed(&self, _new: Self::Settings) -> impl Future<Output = Result<()>> + Send {
        async {
            Err(Error::permanent(
                "this kind takes no new setting on its object",
            ))
        }
    }

    /// Gives the present state of an OUT port to a reader that starts (Rule
    /// B2).
    ///
    /// The answer comes from `state` only, which is the state as it was when the
    /// reader took its place. So a component that gives a present state keeps what
    /// it gives in its state. The graph gives no snapshot of an index store: do not
    /// read the index here. Only a source whose state is in an outside system reads
    /// that system instead, and says where the data stands with
    /// [`Present::as_of`].
    fn present_state(
        &self,
        _port: &str,
        _state: &StateView,
    ) -> impl Future<Output = Result<Present>> + Send {
        async { Ok(Present::empty()) }
    }

    /// The object as the graph holds it, by its role. The macro writes it.
    #[doc(hidden)]
    fn into_object(self) -> ComponentObject;
}

/// A component that brings changes into the graph.
pub trait Source: Component {
    /// Runs while the component is Running, and pushes to its OUT ports (Rule
    /// C2). The graph drops it at an `await` before a stop or a pause.
    ///
    /// `Ok` leaves the component Running, and it sends nothing more. The
    /// refusal of a push, because the switch is off, does not fail the
    /// component. Any other error does.
    fn run(&self, out: &Outputs) -> impl Future<Output = Result<()>> + Send;
}

/// A component that turns records into records.
pub trait ContinuousModel: Component {
    /// Processes one record, as one transaction (Rule C6). An error undoes it.
    ///
    /// A record can come a second time with the same id, when a stop falls between
    /// the end of a step and the graph taking its result. The state that the graph
    /// keeps counts it once. An effect outside the graph can happen twice: see
    /// [`Reaction::step`].
    fn step(&self, record: Record, step: &mut Step<'_>) -> impl Future<Output = Result<()>> + Send;

    /// Does work beside the steps, while the component is Running. An error
    /// fails the component.
    fn run(&self) -> impl Future<Output = Result<()>> + Send {
        std::future::pending()
    }
}

/// A component that delivers records outside the graph.
pub trait Reaction: Component {
    /// Delivers one record. `Ok` says that it is delivered. An error undoes the
    /// step, and the record comes again (Rule S5).
    ///
    /// A record can come a second time with the same id, when a stop falls between
    /// the end of a step and the graph taking its result. The state that the graph
    /// keeps counts it once, but an effect outside can happen twice. Where that must
    /// not be, give [`Record::id`] to the outside system as a key that it checks,
    /// such as an idempotency key or a unique column. The reaction cannot check it
    /// alone: what it kept of the first time is undone with the step.
    fn step(&self, record: Record, step: &mut Step<'_>) -> impl Future<Output = Result<()>> + Send;

    /// Does work beside the steps, while the component is Running. An error
    /// fails the component.
    fn run(&self) -> impl Future<Output = Result<()>> + Send {
        std::future::pending()
    }
}

/// A component that gives other components their starting data (Rule B3).
pub trait BootstrapProvider: Component {
    /// Gives the changes that one IN port of a reader starts with.
    fn provide(&self, request: &StartRequest) -> impl Future<Output = Result<ChangeStream>> + Send;
}

/// A component with no ports, which runs beside the graph.
pub trait Service: Component {
    /// Runs while the component is Running.
    fn run(&self) -> impl Future<Output = Result<()>> + Send;
}
