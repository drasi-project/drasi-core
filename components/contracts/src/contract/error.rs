// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{any::Any, fmt, future::Future, time::Duration};

use tokio::time::Instant;

use crate::telemetry::TelemetryError;

/// The result of what an author writes.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error of a component: what went wrong, and if it can pass by itself.
///
/// `?` makes one from any error of a library, as an error that can be tried
/// again. Two errors say themselves if they can pass: the refusal of a push, and the one of
/// a metric ([`super::Build::metrics`]), whose wrong name stays wrong.
///
/// To try again is right for a connection that broke, and wrong for data that stays
/// as it is: a line that is not a number is no number at the next try either, so
/// the record would come again and again. Say so with [`Error::permanent`]:
///
/// ```
/// # use drasi_contracts::contract::{Error, Result};
/// # async fn read_line() -> std::io::Result<String> { Ok("7".into()) }
/// # async fn total() -> Result<f64> {
/// let line = read_line().await?; // the connection broke: try again
/// let total = line.parse::<f64>().map_err(Error::permanent)?; // it stays wrong
/// # Ok(total)
/// # }
/// ```
///
/// It does not implement `std::error::Error`, as `anyhow::Error` does
/// not, and `?` cannot take that one: [`Error::from_anyhow`] does.
#[derive(Clone)]
pub struct Error(Box<Inside>);

/// It is behind one pointer, because every `Result` of the contract has room for it.
#[derive(Clone)]
struct Inside {
    message: String,
    faults: Vec<Fault>,
    retryable: bool,
    wait: Option<Duration>,
    push: Option<PushError>,
}

impl Error {
    /// An error that can pass: the graph tries again, up to its limit.
    pub fn retryable(why: impl fmt::Display) -> Self {
        Self::new(why.to_string(), true)
    }

    /// An error that stays: trying again cannot help.
    pub fn permanent(why: impl fmt::Display) -> Self {
        Self::new(why.to_string(), false)
    }

    fn new(message: String, retryable: bool) -> Self {
        Self(Box::new(Inside {
            message,
            faults: Vec::new(),
            retryable,
            wait: None,
            push: None,
        }))
    }

    /// A permanent error about one place in the definition of the component, as its user
    /// wrote it: `config.joins[1].keys` for a setting, `inputs.orders` for an input.
    /// [`Faults`] names several at once.
    pub fn at(place: impl Into<String>, why: impl fmt::Display) -> Self {
        Self::of_faults(vec![Fault::new(place, why)])
    }

    fn of_faults(faults: Vec<Fault>) -> Self {
        let texts: Vec<_> = faults.iter().map(|fault| fault.text.as_str()).collect();
        let mut error = Self::new(texts.join("; "), false);
        error.0.faults = faults;
        error
    }

    /// Makes one from the error of a library that uses `anyhow`, with its causes. It
    /// can be tried again, as one that `?` makes. The refusal of a push and the one of a
    /// metric keep their kind:
    ///
    /// ```
    /// # use drasi_contracts::contract::{Error, Result};
    /// # fn open(_: &str) -> anyhow::Result<u64> { Ok(7) }
    /// # fn build() -> Result<u64> {
    /// let database = open("orders").map_err(Error::from_anyhow)?;
    /// # Ok(database)
    /// # }
    /// ```
    pub fn from_anyhow(error: anyhow::Error) -> Self {
        match error.downcast::<PushError>() {
            Ok(push) => push.into_error(),
            Err(other) => {
                let metric = other.downcast_ref::<TelemetryError>();
                Self::new(format!("{other:#}"), !metric.is_some_and(stays_wrong))
            }
        }
    }

    /// What is wrong with the definition of the component, one entry for each place. It
    /// is empty for an error that is about something else.
    pub fn faults(&self) -> &[Fault] {
        &self.0.faults
    }

    /// Names the soonest time to try again, counted from now.
    #[must_use]
    pub fn after(mut self, wait: Duration) -> Self {
        self.0.wait = Some(wait);
        self
    }

    /// The refusal of a push that this error came from, if it did.
    pub fn as_push(&self) -> Option<&PushError> {
        self.0.push.as_ref()
    }

    /// Returns whether trying again can help.
    pub fn is_retryable(&self) -> bool {
        self.0.retryable
    }

    /// How long to wait before the next try, when the author named it.
    pub fn wait(&self) -> Option<Duration> {
        self.0.wait
    }
}

/// One thing that is wrong with the definition of a component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    place: String,
    reason: String,
    /// The text for a person who reads only the message of the error.
    text: String,
}

impl Fault {
    fn new(place: impl Into<String>, reason: impl fmt::Display) -> Self {
        let (place, reason) = (place.into(), reason.to_string());
        let text = match setting_of(&place) {
            Some((name, true)) => format!("`{name}`: {reason}"),
            Some((name, false)) => format!("`{name}`, at `{place}`: {reason}"),
            None => format!("{place}: {reason}"),
        };
        Self {
            place,
            reason,
            text,
        }
    }

    /// A fault whose text for a person is not the usual one.
    pub(super) fn with_text(place: String, reason: String, text: String) -> Self {
        Self {
            place,
            reason,
            text,
        }
    }

    /// The place in the definition, such as `config.joins[1].keys` or `inputs.orders`.
    pub fn place(&self) -> &str {
        &self.place
    }

    /// What is wrong there.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// The name of the setting that a place is in, and whether the place is all of it.
fn setting_of(place: &str) -> Option<(&str, bool)> {
    let inside = place.strip_prefix("config.")?;
    let end = inside.find(['.', '[']).unwrap_or(inside.len());
    Some((&inside[..end], end == inside.len()))
}

/// Collects what is wrong with a definition, so that its user sees all of it at once:
///
/// ```
/// # use drasi_contracts::contract::{Faults, Result};
/// # fn check(colour: &str, low: u64, high: u64) -> Result<()> {
/// let mut faults = Faults::default();
/// if colour.is_empty() {
///     faults.add("config.colour", "the text is empty");
/// }
/// if low > high {
///     faults.add("config.range.low", format!("{low} is above `high`, {high}"));
/// }
/// faults.into_result()
/// # }
/// # assert_eq!(check("", 2, 1).unwrap_err().faults().len(), 2);
/// ```
#[derive(Debug, Default)]
pub struct Faults(Vec<Fault>);

impl Faults {
    /// Adds a fault at a place, as its user wrote it: [`Error::at`].
    pub fn add(&mut self, place: impl Into<String>, why: impl fmt::Display) {
        self.push(Fault::new(place, why));
    }

    pub(super) fn push(&mut self, fault: Fault) {
        self.0.push(fault);
    }

    /// Takes the value of a check, or its faults. An error that names no place ends the
    /// whole check.
    ///
    /// # Errors
    ///
    /// Returns an error that names no place.
    pub fn take<T>(&mut self, checked: Result<T>) -> Result<Option<T>> {
        match checked {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.0.faults.is_empty() => Err(error),
            Err(error) => {
                self.0.extend(error.0.faults);
                Ok(None)
            }
        }
    }

    /// Ends the check.
    ///
    /// # Errors
    ///
    /// Returns a permanent error with every fault, when there is one.
    pub fn into_result(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::of_faults(self.0))
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = if self.0.retryable {
            "retryable"
        } else {
            "permanent"
        };
        write!(f, "{} ({kind})", self.0.message)
    }
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for Error {
    fn from(error: E) -> Self {
        let mut error = Some(error);
        // The type decides, so that a `PushError` keeps its kind through `?`.
        if let Some(push) = (&mut error as &mut dyn Any)
            .downcast_mut::<Option<PushError>>()
            .and_then(Option::take)
        {
            return push.into_error();
        }
        let metric = (&error as &dyn Any).downcast_ref::<Option<TelemetryError>>();
        let metric = metric.and_then(Option::as_ref);
        Self::new(
            error.as_ref().map(with_causes).unwrap_or_default(),
            !metric.is_some_and(stays_wrong),
        )
    }
}

/// Whether trying again cannot help: the name, the unit or a label of the metric is wrong, or
/// telemetry cannot do it at all.
fn stays_wrong(error: &TelemetryError) -> bool {
    match error {
        TelemetryError::Invalid(_)
        | TelemetryError::Conflict(_)
        | TelemetryError::Unsupported(_) => true,
        TelemetryError::Capacity(_)
        | TelemetryError::Poisoned(_)
        | TelemetryError::Retired
        | TelemetryError::RecorderPanicked => false,
    }
}

/// The text of an error with the causes that it does not already name.
fn with_causes<E: std::error::Error>(error: &E) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        let next_text = next.to_string();
        if !text.contains(&next_text) {
            text.push_str(": ");
            text.push_str(&next_text);
        }
        cause = next.source();
    }
    text
}

/// Why a push was refused. The port keeps nothing and tries nothing again
/// (Rule F3).
#[derive(Debug, Clone, thiserror::Error)]
pub enum PushError {
    /// The switch of the component is off, with the reason (Rule F3).
    #[error("the switch is off: {0}")]
    SwitchedOff(String),
    /// The component does not run: the push came from a clone of `Outputs`
    /// after `run` ended.
    #[error("the component is not running")]
    NotRunning,
    /// The record does not have the form that the port promises (Rule C3).
    #[error("{place}: {reason}")]
    DoesNotFit {
        /// The part of the record that does not fit.
        place: String,
        /// Why it does not fit.
        reason: String,
    },
    /// The component declares no OUT port of this name.
    #[error("the component has no OUT port `{port}`")]
    NoSuchPort {
        /// The name that the component gave.
        port: String,
    },
    /// The position of the push in the log of the outside system does not go on
    /// from the ones before it ([`super::Push::as_of`]).
    #[error("`{port}`: {}", wrong_position(*last, *position))]
    WrongPosition {
        /// The OUT port.
        port: String,
        /// The position of the last push to the port. None when its pushes have
        /// none.
        last: Option<u64>,
        /// The position of this push.
        position: Option<u64>,
    },
    /// A value that the push stores in the state cannot be written.
    #[error("the value of `{key}` cannot be stored: {reason}")]
    NotStorable {
        /// The key of the value.
        key: String,
        /// Why it cannot be written.
        reason: String,
    },
    /// One step pushed twice to one OUT port (Rule C6).
    #[error("`{port}`: a step sends at most one record to each OUT port")]
    SecondPush {
        /// The OUT port.
        port: String,
    },
    /// The store did not take the record.
    #[error("{0}")]
    Store(Error),
}

fn wrong_position(last: Option<u64>, position: Option<u64>) -> String {
    match (last, position) {
        (Some(last), Some(position)) => format!(
            "the position {position} is before {last}, the last one: a position never goes down"
        ),
        (Some(last), None) => format!(
            "a push needs its position in the log, as the ones before it: the last one was {last}"
        ),
        (None, Some(position)) => {
            format!("this push has the position {position}, and the ones before it had none")
        }
        (None, None) => "a push has no position".to_owned(),
    }
}

impl PushError {
    fn into_error(self) -> Error {
        let mut error = match &self {
            Self::SwitchedOff(_) | Self::NotRunning => Error::retryable(&self),
            Self::DoesNotFit { .. }
            | Self::NoSuchPort { .. }
            | Self::SecondPush { .. }
            | Self::WrongPosition { .. }
            | Self::NotStorable { .. } => Error::permanent(&self),
            Self::Store(error) => error.clone(),
        };
        error.0.push = Some(self);
        error
    }
}

const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Does `work` again until it succeeds, for at most `limit`, and returns what it
/// returned.
///
/// It waits a little longer each time, and at least as long as
/// [`Error::after`] says. It ends at success, at a permanent error or at the
/// limit, with the last error.
///
/// # Errors
///
/// Returns the permanent error of `work`, or its last error at the limit.
pub async fn retry<T, F: Future<Output = Result<T>> + Send>(
    limit: Duration,
    mut work: impl FnMut() -> F + Send,
) -> Result<T> {
    let started = Instant::now();
    let mut wait = FIRST_WAIT;
    let mut last = None;
    loop {
        let left = limit.saturating_sub(started.elapsed());
        let error = match tokio::time::timeout(left, work()).await {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(error)) if !error.is_retryable() => return Err(error),
            Ok(Err(error)) => error,
            Err(_) => {
                return Err(last.unwrap_or_else(|| {
                    Error::retryable(format!("no answer within {} ms", limit.as_millis()))
                }))
            }
        };
        let pause = error.wait().unwrap_or_default().max(wait);
        if pause >= limit.saturating_sub(started.elapsed()) {
            return Err(error);
        }
        last = Some(error);
        tokio::time::sleep(pause).await;
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}
