// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the calls say of the objects of a scripted component: which one it has, which settings
//! that one has, and where a component ends.

use drasi_test_graph::{Call, Hook, With};

use crate::graphs::Settings;

/// The objects of a component that were built, in this order, without those that `is_over`.
pub fn objects(calls: &[Call], name: &str, is_over: impl Fn(&Call) -> bool) -> Vec<u64> {
    let mine = || calls.iter().filter(|call| call.component == name);
    let over: Vec<u64> = { mine().filter(|call| call.hook == Hook::Dispose) }
        .filter(|call| is_over(call))
        .map(|call| call.object)
        .collect();
    let built = mine().filter(|call| call.hook == Hook::Build && call.succeeded);
    let objects = built.map(|call| call.object);
    objects.filter(|it| !over.contains(it)).collect()
}

/// The object of a component: the last one built that has no `dispose`. An exchange that fails
/// disposes the new one, and the old one stays.
pub fn object_of(calls: &[Call], name: &str) -> Option<u64> {
    objects(calls, name, |_| true).last().copied()
}

/// The objects whose `dispose` has not succeeded.
pub fn not_disposed(calls: &[Call], name: &str) -> Vec<u64> {
    objects(calls, name, |dispose| dispose.succeeded)
}

/// Whether the last hook of the component was a `dispose` that failed, while another object of it
/// is there.
pub fn is_left_at_a_dispose(calls: &[Call], name: &str) -> bool {
    let mut mine = { calls.iter().rev() }.filter(|call| call.component == name);
    let last = mine.find(|call| call.hook.is_life());
    last.is_some_and(|call| call.hook == Hook::Dispose && !call.succeeded)
        && not_disposed(calls, name).len() > 1
}

/// The settings that an object has: those of its build, and then each that it took. No call says
/// its kind.
pub fn settings_of(calls: &[Call], object: u64) -> Option<Settings> {
    let mut mine = { calls.iter().rev() }.filter(|call| call.object == object && call.succeeded);
    let settings = mine.find_map(|call| match &call.with {
        With::Build { settings, .. } | With::Settings(settings) => Some(settings),
        _ => None,
    })?;
    let number = |value: &Option<serde_json::Value>| value.as_ref().and_then(|it| it.as_u64());
    Some(Settings {
        setting: number(&settings.setting)?,
        kept: number(&settings.kept_setting)?,
        live: number(&settings.live_setting)?,
        is_other: false,
    })
}

/// Whether this call builds an object that begins again (UF5): the component had none, or one with
/// another `setting`.
pub fn begins_again(calls: &[Call], at: usize) -> bool {
    let call = &calls[at];
    let had = object_of(&calls[..at], &call.component);
    let setting = |object: u64| settings_of(&calls[..=at], object).map(|it| it.setting);
    call.hook == Hook::Build
        && call.succeeded
        && had.is_none_or(|had| setting(had) != setting(call.object))
}

/// Whether one of these calls starts an object of the component that has this `setting`. `all`:
/// every call so far.
pub fn has_started_with(calls: &[Call], all: &[Call], name: &str, setting: u64) -> bool {
    let mut calls = calls.iter();
    calls.any(|call| {
        call.component == name
            && call.hook == Hook::Start
            && settings_of(all, call.object).is_some_and(|it| it.setting == setting)
    })
}

pub fn has_worked(calls: &[Call], object: u64) -> bool {
    let mut mine = calls.iter().filter(|call| call.object == object);
    mine.any(|call| call.hook == Hook::Initialize && call.succeeded)
}

/// Whether this `dispose` is the first one of the last object of a component: no other object that is
/// more than half built is there to go on. At an exchange the new object is built before the old one
/// goes.
pub fn is_the_end(calls: &[Call], at: usize) -> bool {
    let Call {
        component, object, ..
    } = &calls[at];
    let before = &calls[..at];
    let others = objects(before, component, |_| true).into_iter();
    let mut others = others.filter(|other| other != object);
    calls[at].hook == Hook::Dispose
        && has_worked(before, *object)
        && !others.any(|other| has_worked(before, other))
}

/// The end of a component that leaves with two objects, when this `dispose` is the one of the first
/// of them: nothing begins between the two.
pub fn the_end_after(calls: &[Call], at: usize) -> Option<usize> {
    let mut later = (at + 1..calls.len()).filter(|it| {
        let (call, first) = (&calls[*it], &calls[at]);
        let is_next = matches!(call.hook, Hook::Build | Hook::Start | Hook::Dispose);
        is_next && call.component == first.component && call.object != first.object
    });
    later.next().filter(|next| is_the_end(calls, *next))
}
