// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Query value definitions and their errors, not expression execution.

/// Temporal constants and the format hints of temporal parse errors.
pub mod temporal_constants;
/// The values query expressions evaluate to.
pub mod variable_value;
/// The evaluation context types, re-exported from [`crate::query`].
pub mod context {
    pub use crate::query::{QueryPartEvaluationContext, QueryVariables};
}

use crate::interface::{IndexError, MiddlewareError};
use std::{
    error::Error,
    fmt::{self, Display},
};

/// An error evaluating a query expression or applying a change to a query.
#[derive(Debug)]
pub enum EvaluationError {
    /// Division or modulo by zero.
    DivideByZero,
    /// An operand has the wrong type.
    InvalidType {
        /// A description of the expected type.
        expected: String,
    },
    /// The identifier is not bound in the evaluation context.
    UnknownIdentifier(String),
    /// No function is registered under the name.
    UnknownFunction(String), // Unknown Cypher function
    /// An index store failed.
    IndexError(IndexError),
    /// A source middleware failed.
    MiddlewareError(MiddlewareError),
    /// A value could not be parsed.
    ParseError,
    /// An arithmetic result overflowed.
    OverflowError,
    /// A function failed.
    FunctionError(FunctionError),
    /// Stored evaluation state could not be read.
    CorruptData,
    /// An argument is invalid.
    InvalidArgument,
    /// The property does not exist.
    UnknownProperty {
        /// The property's name.
        property_name: String,
    },
    /// A temporal or other text value has the wrong format.
    FormatError {
        /// A description of the expected format.
        expected: String,
    },
    /// A source change's effective time is not a plausible millisecond
    /// timestamp (it appears to be in microseconds or nanoseconds).
    InvalidSourceTime {
        /// The changed element.
        reference: crate::models::ElementReference,
        /// The rejected source timestamp, in milliseconds since the Unix epoch.
        timestamp: u64,
    },
    /// A change gives an existing element a different kind (node or relation).
    ElementKindConflict {
        /// The changed element.
        reference: crate::models::ElementReference,
        /// The stored element's kind.
        existing: &'static str,
        /// The incoming element's kind.
        incoming: &'static str,
    },
    /// The source change is malformed.
    InvalidSourceChange(crate::models::SourceChangeError),
    /// The expression is valid AST that the evaluator does not implement.
    /// Neither query parser produces one; only directly built AST can.
    UnsupportedExpression(&'static str),
}

/// A function's evaluation error, with the function's name.
///
/// Equality compares only the error, not the name.
#[derive(Debug)]
pub struct FunctionError {
    /// The name of the function that failed.
    pub function_name: String,
    /// What went wrong.
    pub error: FunctionEvaluationError,
}

impl FunctionError {
    /// Returns an error of `function_name`.
    pub fn new(function_name: &str, error: FunctionEvaluationError) -> Self {
        FunctionError {
            function_name: function_name.to_string(),
            error,
        }
    }

    /// Returns an invalid-argument error for the argument at `index`.
    pub fn invalid_argument(function_name: &str, index: usize) -> Self {
        Self::new(
            function_name,
            FunctionEvaluationError::InvalidArgument(index),
        )
    }

    /// Returns an error for a wrong number of arguments.
    pub fn invalid_argument_count(function_name: &str) -> Self {
        Self::new(function_name, FunctionEvaluationError::InvalidArgumentCount)
    }

    /// Returns an arithmetic overflow error.
    pub fn overflow(function_name: &str) -> Self {
        Self::new(function_name, FunctionEvaluationError::OverflowError)
    }

    /// Returns an error for unreadable stored function state.
    pub fn corrupt_data(function_name: &str) -> Self {
        Self::new(function_name, FunctionEvaluationError::CorruptData)
    }

    /// Returns an invalid-format error with a description of the expected format.
    pub fn invalid_format(function_name: &str, expected: impl Into<String>) -> Self {
        Self::new(
            function_name,
            FunctionEvaluationError::InvalidFormat {
                expected: expected.into(),
            },
        )
    }

    /// Returns an invalid-type error with a description of the expected type.
    pub fn invalid_type(function_name: &str, expected: impl Into<String>) -> Self {
        Self::new(
            function_name,
            FunctionEvaluationError::InvalidType {
                expected: expected.into(),
            },
        )
    }
}

impl PartialEq for FunctionError {
    fn eq(&self, other: &Self) -> bool {
        self.error == other.error
    }
}

/// What went wrong in a function evaluation.
#[derive(Debug)]
pub enum FunctionEvaluationError {
    /// The argument at this index is invalid.
    InvalidArgument(usize),
    /// The function was called with a wrong number of arguments.
    InvalidArgumentCount,
    /// An index store failed.
    IndexError(IndexError),
    /// An arithmetic result overflowed.
    OverflowError,
    /// An argument has the wrong format.
    InvalidFormat {
        /// A description of the expected format.
        expected: String,
    },
    /// Stored function state (an accumulator) could not be read.
    CorruptData,
    /// An argument has the wrong type.
    InvalidType {
        /// A description of the expected type.
        expected: String,
    },
    /// Evaluating an argument failed.
    EvaluationError(Box<EvaluationError>),
}

impl PartialEq for FunctionEvaluationError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                FunctionEvaluationError::InvalidArgument(a),
                FunctionEvaluationError::InvalidArgument(b),
            ) => a == b,
            (
                FunctionEvaluationError::InvalidArgumentCount,
                FunctionEvaluationError::InvalidArgumentCount,
            ) => true,
            (FunctionEvaluationError::IndexError(a), FunctionEvaluationError::IndexError(b)) => {
                a == b
            }
            (FunctionEvaluationError::OverflowError, FunctionEvaluationError::OverflowError) => {
                true
            }
            (
                FunctionEvaluationError::InvalidFormat { .. },
                FunctionEvaluationError::InvalidFormat { .. },
            ) => true,
            (FunctionEvaluationError::CorruptData, FunctionEvaluationError::CorruptData) => true,
            (
                FunctionEvaluationError::InvalidType { .. },
                FunctionEvaluationError::InvalidType { .. },
            ) => true,
            _ => false,
        }
    }
}

impl fmt::Display for FunctionEvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FunctionEvaluationError::InvalidArgument(arg) => write!(f, "Invalid argument: {arg}"),
            FunctionEvaluationError::InvalidArgumentCount => write!(f, "Invalid argument count"),
            FunctionEvaluationError::IndexError(err) => write!(f, "Index error: {err}"),
            FunctionEvaluationError::OverflowError => write!(f, "Overflow error"),
            FunctionEvaluationError::InvalidFormat { expected } => {
                write!(f, "Invalid format, expected: {expected}")
            }
            FunctionEvaluationError::CorruptData => write!(f, "Invalid accumulator"),
            FunctionEvaluationError::InvalidType { expected } => {
                write!(f, "Invalid type, expected: {expected}")
            }
            FunctionEvaluationError::EvaluationError(err) => write!(f, "Evaluation error: {err}"),
        }
    }
}

impl fmt::Display for FunctionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Function: {}, Error: {}", self.function_name, self.error)
    }
}

impl From<IndexError> for FunctionEvaluationError {
    fn from(e: IndexError) -> Self {
        FunctionEvaluationError::IndexError(e)
    }
}

impl From<IndexError> for EvaluationError {
    fn from(e: IndexError) -> Self {
        EvaluationError::IndexError(e)
    }
}

impl From<MiddlewareError> for EvaluationError {
    fn from(e: MiddlewareError) -> Self {
        EvaluationError::MiddlewareError(e)
    }
}

impl Display for EvaluationError {
    // Match the variant and handle the display differently for each variant
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        format!("{self:?}").fmt(f)
    }
}

impl Error for EvaluationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::IndexError(error) => Some(error),
            Self::MiddlewareError(error) => Some(error),
            Self::FunctionError(error) => Some(error),
            Self::InvalidSourceChange(error) => Some(error),
            _ => None,
        }
    }
}

impl Error for FunctionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

impl Error for FunctionEvaluationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::IndexError(error) => Some(error),
            Self::EvaluationError(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}
