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
//! - **Recover and mark the owner damaged** where cleanup or fencing must
//!   still run on state a panic may have left half updated. Use
//!   [`MutexExt::lock_recover_marking`]: it calls the owner's `mark` (for
//!   example a quarantine) before returning the guard, so later operations
//!   report the damage.
//! - **Fail with a typed [`Poisoned`]** for ownership or transactional state
//!   that a panic can leave half updated. Use [`MutexExt::lock_checked`],
//!   [`RwLockExt::read_checked`] or [`RwLockExt::write_checked`], naming the
//!   lock so the error says which state is unusable.
//!
//! Exclusive access (`get_mut`, `into_inner`, for example in `Drop`) follows
//! the same two policies: [`MutexExt::get_mut_recover`],
//! [`MutexExt::into_inner_recover`] and their [`RwLockExt`] twins, or
//! [`MutexExt::get_mut_checked`] and [`RwLockExt::get_mut_checked`].
//!
//! Nothing panics on a poisoned lock, and nothing skips its work because a
//! lock is poisoned: the work either recovers the data or fails. Recovery
//! does not log. The panic that poisoned the lock is reported where it
//! happened (by the worker's observer or the panic hook), and a lock stays
//! poisoned, so a record per access would repeat on every later access.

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

    /// Locks, recovering the guard if a panic poisoned the lock after calling
    /// `mark`, which records that the owner is damaged.
    fn lock_recover_marking(&self, mark: impl FnOnce()) -> MutexGuard<'_, T>;

    /// Borrows the data exclusively, failing with [`Poisoned`] naming `what`
    /// if a panic poisoned the lock.
    fn get_mut_checked(&mut self, what: &'static str) -> Result<&mut T, Poisoned>;

    /// Borrows the data exclusively, recovering it if a panic poisoned the
    /// lock. Only for data that stays valid after a panic.
    fn get_mut_recover(&mut self) -> &mut T;

    /// Takes the data, recovering it if a panic poisoned the lock. Only for
    /// data that stays valid after a panic.
    fn into_inner_recover(self) -> T
    where
        Self: Sized,
        T: Sized;
}

impl<T: ?Sized> MutexExt<T> for Mutex<T> {
    fn lock_checked(&self, what: &'static str) -> Result<MutexGuard<'_, T>, Poisoned> {
        self.lock().map_err(|_| Poisoned { what })
    }

    fn lock_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_recover_marking(&self, mark: impl FnOnce()) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| {
            mark();
            poisoned.into_inner()
        })
    }

    fn get_mut_checked(&mut self, what: &'static str) -> Result<&mut T, Poisoned> {
        self.get_mut().map_err(|_| Poisoned { what })
    }

    fn get_mut_recover(&mut self) -> &mut T {
        self.get_mut().unwrap_or_else(PoisonError::into_inner)
    }

    fn into_inner_recover(self) -> T
    where
        T: Sized,
    {
        self.into_inner().unwrap_or_else(PoisonError::into_inner)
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

    /// Borrows the data exclusively, failing with [`Poisoned`] naming `what`
    /// if a panic poisoned the lock.
    fn get_mut_checked(&mut self, what: &'static str) -> Result<&mut T, Poisoned>;

    /// Borrows the data exclusively, recovering it if a panic poisoned the
    /// lock. Only for data that stays valid after a panic.
    fn get_mut_recover(&mut self) -> &mut T;

    /// Takes the data, recovering it if a panic poisoned the lock. Only for
    /// data that stays valid after a panic.
    fn into_inner_recover(self) -> T
    where
        Self: Sized,
        T: Sized;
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

    fn get_mut_checked(&mut self, what: &'static str) -> Result<&mut T, Poisoned> {
        self.get_mut().map_err(|_| Poisoned { what })
    }

    fn get_mut_recover(&mut self) -> &mut T {
        self.get_mut().unwrap_or_else(PoisonError::into_inner)
    }

    fn into_inner_recover(self) -> T
    where
        T: Sized,
    {
        self.into_inner().unwrap_or_else(PoisonError::into_inner)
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
        let mut marked = false;
        assert_eq!(*mutex.lock_recover_marking(|| marked = true), 1);
        assert!(marked);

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

    #[test]
    fn exclusive_access_follows_the_same_policy() {
        let mutex = Arc::new(Mutex::new(1));
        poison(mutex.clone(), |mutex| {
            let _guard = mutex.lock_recover();
            panic!("poison the mutex");
        });
        let mut mutex = Arc::try_unwrap(mutex).expect("sole owner");
        assert_eq!(
            mutex.get_mut_checked("counter").err(),
            Some(Poisoned { what: "counter" })
        );
        *mutex.get_mut_recover() = 2;
        assert_eq!(mutex.into_inner_recover(), 2);

        let rwlock = Arc::new(RwLock::new(3));
        poison(rwlock.clone(), |rwlock| {
            let _guard = rwlock.write_recover();
            panic!("poison the rwlock");
        });
        let mut rwlock = Arc::try_unwrap(rwlock).expect("sole owner");
        assert!(rwlock.get_mut_checked("table").is_err());
        *rwlock.get_mut_recover() = 4;
        assert_eq!(rwlock.into_inner_recover(), 4);
    }
}
