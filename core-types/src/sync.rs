// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One policy for standard-library locks that a panic poisoned.
//!
//! A [`Mutex`] or [`RwLock`] is poisoned when a thread panics while holding
//! it. What the protected data means afterwards decides what to do:
//!
//! - **Recover** plain data that stays valid after a panic: caches, published
//!   snapshots, counters, and state whose every update is one assignment.
//!   Use [`MutexExt::lock_recover`], [`RwLockExt::read_recover`] or
//!   [`RwLockExt::write_recover`].
//! - **Fail with a typed [`Poisoned`]** for ownership or transactional state
//!   that a panic can leave half updated. Use [`MutexExt::lock_checked`],
//!   [`RwLockExt::read_checked`] or [`RwLockExt::write_checked`], naming the
//!   lock so the error says which state is unusable.
//!
//! Nothing panics on a poisoned lock.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// A lock was poisoned by a panic, so the state it protects may be half
/// updated and is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{what} lock is poisoned: a thread panicked while holding it")]
pub struct Poisoned {
    /// The state the lock protects.
    pub what: &'static str,
}

/// Poisoned-lock policy for [`Mutex`] (see the [module](self) docs).
pub trait MutexExt<T: ?Sized> {
    /// Locks, failing with [`Poisoned`] naming `what` if a panic poisoned the
    /// lock.
    fn lock_checked(&self, what: &'static str) -> Result<MutexGuard<'_, T>, Poisoned>;

    /// Locks, recovering the guard if a panic poisoned the lock. Only for data
    /// that stays valid after a panic.
    fn lock_recover(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> MutexExt<T> for Mutex<T> {
    fn lock_checked(&self, what: &'static str) -> Result<MutexGuard<'_, T>, Poisoned> {
        self.lock().map_err(|_| Poisoned { what })
    }

    fn lock_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Poisoned-lock policy for [`RwLock`] (see the [module](self) docs).
pub trait RwLockExt<T: ?Sized> {
    /// Read-locks, failing with [`Poisoned`] naming `what` if a panic poisoned
    /// the lock.
    fn read_checked(&self, what: &'static str) -> Result<RwLockReadGuard<'_, T>, Poisoned>;

    /// Write-locks, failing with [`Poisoned`] naming `what` if a panic
    /// poisoned the lock.
    fn write_checked(&self, what: &'static str) -> Result<RwLockWriteGuard<'_, T>, Poisoned>;

    /// Read-locks, recovering the guard if a panic poisoned the lock. Only for
    /// data that stays valid after a panic.
    fn read_recover(&self) -> RwLockReadGuard<'_, T>;

    /// Write-locks, recovering the guard if a panic poisoned the lock. Only for
    /// data that stays valid after a panic.
    fn write_recover(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> RwLockExt<T> for RwLock<T> {
    fn read_checked(&self, what: &'static str) -> Result<RwLockReadGuard<'_, T>, Poisoned> {
        self.read().map_err(|_| Poisoned { what })
    }

    fn write_checked(&self, what: &'static str) -> Result<RwLockWriteGuard<'_, T>, Poisoned> {
        self.write().map_err(|_| Poisoned { what })
    }

    fn read_recover(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_recover(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn poison<T: Send + Sync + 'static>(lock: Arc<T>, hold: fn(&T)) {
        let _ = std::thread::spawn(move || hold(&lock)).join();
    }

    #[test]
    fn a_poisoned_lock_is_a_typed_error_or_recovered() {
        let mutex = Arc::new(Mutex::new(1));
        poison(mutex.clone(), |mutex| {
            let _guard = mutex.lock_recover();
            panic!("poison the mutex");
        });
        assert_eq!(
            mutex.lock_checked("counter").err(),
            Some(Poisoned { what: "counter" })
        );
        assert_eq!(*mutex.lock_recover(), 1);

        let rwlock = Arc::new(RwLock::new(2));
        poison(rwlock.clone(), |rwlock| {
            let _guard = rwlock.write_recover();
            panic!("poison the rwlock");
        });
        assert_eq!(
            rwlock
                .read_checked("table")
                .err()
                .map(|error| error.to_string()),
            Some("table lock is poisoned: a thread panicked while holding it".into())
        );
        assert!(rwlock.write_checked("table").is_err());
        assert_eq!(*rwlock.read_recover(), 2);
        *rwlock.write_recover() = 3;
        assert_eq!(*rwlock.read_recover(), 3);
    }
}
