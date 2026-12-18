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

//! The one place where the store's failures become [`IndexError`]s.
//!
//! Every Redis or Garnet failure goes through [`redis`], which decides
//! whether the graph retries it. Every other failure is one of the store's
//! own, such as undecodable data, and goes through [`permanent`], which
//! accepts only error types that cannot come from the server.

use drasi_core::interface::IndexError;
use redis::{ErrorKind, RedisError};

/// Classifies a Redis or Garnet failure.
///
/// An I/O failure (a refused, dropped or timed-out connection) and a server
/// that is not ready yet (loading its data, a cluster failing over) are
/// [`IndexError::ConnectionFailed`], which the graph retries by building the
/// owner's bundle again, and so its connection. Anything else, such as a
/// refused command, failed authentication or a reply of an unexpected type,
/// is [`IndexError::Other`], which the graph treats as permanent.
pub(crate) fn redis(error: RedisError) -> IndexError {
    if is_transient(&error) {
        IndexError::connection_failed(error)
    } else {
        IndexError::other(error)
    }
}

fn is_transient(error: &RedisError) -> bool {
    error.is_io_error()
        || matches!(
            error.kind(),
            ErrorKind::BusyLoadingError
                | ErrorKind::TryAgain
                | ErrorKind::ClusterDown
                | ErrorKind::MasterDown
                | ErrorKind::ClusterConnectionNotFound
        )
}

/// A failure of the store's own that retrying cannot cure, such as data that
/// cannot be decoded or an invalid scope: [`IndexError::Other`].
pub(crate) fn permanent(error: impl Permanent) -> IndexError {
    IndexError::other(error)
}

/// The error types [`permanent`] accepts. [`RedisError`] is not one of them,
/// so a server failure cannot bypass [`redis`].
pub(crate) trait Permanent:
    sealed::Sealed + std::error::Error + Send + Sync + 'static
{
}

impl<E: sealed::Sealed + std::error::Error + Send + Sync + 'static> Permanent for E {}

mod sealed {
    pub(crate) trait Sealed {}

    impl Sealed for std::io::Error {}
    impl Sealed for std::string::FromUtf8Error {}
    impl Sealed for std::num::ParseIntError {}
    impl Sealed for serde_json::Error {}
    impl Sealed for prost::DecodeError {}
    impl Sealed for drasi_contracts::sync::Poisoned {}
    impl Sealed for drasi_core::graph::BlockingFailures {}
    impl Sealed for drasi_core::graph::QueryExecutionError {}
    impl Sealed for drasi_state_store_common::storage_models::stored_value::StoredValueError {}
    impl Sealed for crate::session_state::SessionStateError {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn io(kind: io::ErrorKind) -> RedisError {
        RedisError::from(io::Error::from(kind))
    }

    #[test]
    fn connection_and_timeout_failures_are_transient() {
        for error in [
            io(io::ErrorKind::ConnectionRefused),
            io(io::ErrorKind::ConnectionReset),
            io(io::ErrorKind::ConnectionAborted),
            io(io::ErrorKind::NotConnected),
            io(io::ErrorKind::BrokenPipe),
            io(io::ErrorKind::UnexpectedEof),
            io(io::ErrorKind::TimedOut),
            io(io::ErrorKind::WouldBlock),
            io(io::ErrorKind::Other),
            RedisError::from((ErrorKind::BusyLoadingError, "loading")),
            RedisError::from((ErrorKind::TryAgain, "try again")),
            RedisError::from((ErrorKind::ClusterDown, "cluster down")),
            RedisError::from((ErrorKind::MasterDown, "master down")),
            RedisError::from((ErrorKind::ClusterConnectionNotFound, "no node")),
        ] {
            let description = error.to_string();
            assert!(
                matches!(redis(error), IndexError::ConnectionFailed(_)),
                "{description}"
            );
        }
    }

    #[test]
    fn refused_commands_and_bad_replies_are_permanent() {
        for error in [
            RedisError::from((ErrorKind::ResponseError, "ERR unknown command")),
            RedisError::from((ErrorKind::TypeError, "incompatible type")),
            RedisError::from((ErrorKind::ParseError, "bad reply")),
            RedisError::from((ErrorKind::AuthenticationFailed, "WRONGPASS")),
            RedisError::from((ErrorKind::InvalidClientConfig, "bad URL")),
            RedisError::from((ErrorKind::ExecAbortError, "EXECABORT")),
            RedisError::from((ErrorKind::ReadOnly, "READONLY")),
            RedisError::from((ErrorKind::ExtensionError, "OOM", "out of memory".into())),
        ] {
            let description = error.to_string();
            assert!(
                matches!(redis(error), IndexError::Other(_)),
                "{description}"
            );
        }
    }

    /// The store's own failures, built through [`permanent`], stay
    /// permanent whatever they say.
    #[test]
    fn the_stores_own_failures_are_permanent() {
        assert!(matches!(
            permanent(io::Error::other("unexpected reply")),
            IndexError::Other(_)
        ));
        assert!(matches!(
            permanent("x".parse::<u64>().unwrap_err()),
            IndexError::Other(_)
        ));
    }

    /// No source file but this one builds an [`IndexError`] from an error
    /// value, so a new call site cannot map a Redis failure by hand.
    #[test]
    fn failures_are_built_only_here() {
        fn visit(directory: &std::path::Path, offenders: &mut Vec<String>) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, offenders);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && !path.ends_with("src/failure.rs")
                {
                    let source = std::fs::read_to_string(&path).unwrap();
                    for (number, line) in source.lines().enumerate() {
                        if [
                            "IndexError::other",
                            "IndexError::connection_failed",
                            "IndexError::Other(",
                            "IndexError::ConnectionFailed(",
                        ]
                        .iter()
                        .any(|constructor| line.contains(constructor))
                        {
                            offenders.push(format!("{}:{}", path.display(), number + 1));
                        }
                    }
                }
            }
        }
        let mut offenders = Vec::new();
        visit(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut offenders,
        );
        assert!(
            offenders.is_empty(),
            "map failures through crate::failure: {offenders:?}"
        );
    }
}
