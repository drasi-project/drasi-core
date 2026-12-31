// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Mutex;

use drasi_core_types::sync::MutexExt;

/// The value of a setting with the mark `live`, for an object that runs while it gets a
/// new one: `settings_changed` sets it, and the work of the component reads it each time
/// that it needs it.
#[derive(Debug, Default)]
pub struct Live<T>(Mutex<T>);

impl<T: Clone> Live<T> {
    /// A cell with its first value.
    pub const fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    /// The value now.
    pub fn get(&self) -> T {
        self.0.lock_recover().clone()
    }

    /// Puts another value in the place of the old one.
    pub fn set(&self, value: T) {
        *self.0.lock_recover() = value;
    }
}
