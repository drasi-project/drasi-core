// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Typed Host SDK failures: loading plugin libraries, plugin registries,
//! fetching plugin files and plugin lockfiles.

use std::fmt;

/// Which Host SDK operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostErrorKind {
    /// Loading, validating or registering a plugin library.
    Load,
    /// Resolving, listing, searching, downloading or verifying a plugin in a
    /// registry (OCI or a local directory), or parsing its reference.
    Registry,
    /// Fetching a plugin file from a `file://` or HTTP location.
    Fetch,
    /// Reading, writing or hashing for a plugin lockfile.
    Lockfile,
}

/// A Host SDK failure. Its text and source chain are the cause's;
/// [`Self::kind`] says which operation failed and [`Self::downcast_ref`]
/// finds a typed cause.
#[derive(Debug)]
pub struct HostError {
    kind: HostErrorKind,
    cause: anyhow::Error,
}

impl HostError {
    /// Returns an error of this kind with this cause.
    pub fn new(kind: HostErrorKind, cause: impl Into<anyhow::Error>) -> Self {
        Self {
            kind,
            cause: cause.into(),
        }
    }

    pub(crate) fn load(cause: anyhow::Error) -> Self {
        Self::new(HostErrorKind::Load, cause)
    }

    #[cfg(feature = "registry")]
    pub(crate) fn registry(cause: anyhow::Error) -> Self {
        Self::new(HostErrorKind::Registry, cause)
    }

    #[cfg(feature = "fetcher")]
    pub(crate) fn fetch(cause: anyhow::Error) -> Self {
        Self::new(HostErrorKind::Fetch, cause)
    }

    pub(crate) fn lockfile(cause: anyhow::Error) -> Self {
        Self::new(HostErrorKind::Lockfile, cause)
    }

    /// Returns which operation failed.
    pub fn kind(&self) -> HostErrorKind {
        self.kind
    }

    /// Returns the cause, with its full context chain.
    pub fn cause(&self) -> &anyhow::Error {
        &self.cause
    }

    /// Returns a typed cause anywhere in the chain, including the cause itself.
    pub fn downcast_ref<E>(&self) -> Option<&E>
    where
        E: fmt::Display + fmt::Debug + Send + Sync + 'static,
    {
        self.cause.downcast_ref()
    }

    /// Returns the cause, consuming the error.
    pub fn into_cause(self) -> anyhow::Error {
        self.cause
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.cause, formatter)
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.source()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Root;

    impl fmt::Display for Root {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("root cause")
        }
    }

    impl std::error::Error for Root {}

    #[test]
    fn the_kind_is_typed_and_the_text_and_cause_are_kept() {
        let error = HostError::new(
            HostErrorKind::Registry,
            anyhow::Error::new(Root).context("resolving plugin"),
        );
        assert_eq!(error.kind(), HostErrorKind::Registry);
        assert_eq!(error.to_string(), "resolving plugin");
        assert_eq!(format!("{error:#}"), "resolving plugin: root cause");
        assert!(error.downcast_ref::<Root>().is_some());
        assert!(std::error::Error::source(&error).is_some_and(|source| source.is::<Root>()));
    }
}
