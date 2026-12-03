// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Choosing a reaction's output template: one rule for every templating reaction.
//!
//! A reaction configures `routes`, keyed by output alias, and an optional
//! `defaultTemplate`. Each holds optional `added`, `updated` and `deleted`
//! templates. For one change of one output, [`select`] looks, per
//! operation, at:
//!
//! 1. the route named by the full output alias;
//! 2. the route named by the alias's last dotted segment (`orders` for
//!    `east.orders`);
//! 3. `defaultTemplate`.
//!
//! The first of them that configures the operation wins, even when its
//! template is empty: an explicitly empty template is a choice the reaction
//! interprets (call nothing, or send its own default payload), never a
//! reason to fall through to the next candidate. A route that does not
//! configure the operation falls through.
//!
//! [`validate_routes`] uses the same candidates: a route key is valid when it
//! is the full alias or the last dotted segment of at least one output.

use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

/// The route keys an output alias selects, in precedence order: the full
/// alias, then its last dotted segment when the alias has one.
pub fn route_keys(alias: &str) -> impl Iterator<Item = &str> {
    let segment = alias.rsplit_once('.').map(|(_, segment)| segment);
    std::iter::once(alias).chain(segment)
}

/// A route table keyed by output alias or last dotted segment.
pub trait Routes<R> {
    /// Returns the route configured under `key`, if any.
    fn route(&self, key: &str) -> Option<&R>;
}

impl<R, S: BuildHasher> Routes<R> for HashMap<String, R, S> {
    fn route(&self, key: &str) -> Option<&R> {
        self.get(key)
    }
}

impl<R> Routes<R> for BTreeMap<String, R> {
    fn route(&self, key: &str) -> Option<&R> {
        self.get(key)
    }
}

/// The template one operation of one output renders with, or `None` when no
/// candidate configures the operation. `operation` picks the operation's
/// template from a route (`added`, `updated` or `deleted`).
pub fn select<'a, R, S: ?Sized>(
    routes: &'a impl Routes<R>,
    default: Option<&'a R>,
    alias: &str,
    operation: impl Fn(&'a R) -> Option<&'a S>,
) -> Option<&'a S> {
    route_keys(alias)
        .filter_map(|key| routes.route(key))
        .chain(default)
        .find_map(operation)
}

/// Whether a route (not the default) applies to `alias`.
pub fn has_route<R>(routes: &impl Routes<R>, alias: &str) -> bool {
    route_keys(alias).any(|key| routes.route(key).is_some())
}

/// A route key that no output selects.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "route '{route}' does not match any output alias, fully or by its last dotted segment \
     (outputs: {aliases:?})"
)]
pub struct UnmatchedRoute {
    /// The route key that matches no output.
    pub route: String,
    /// The output aliases the route was checked against.
    pub aliases: Vec<String>,
}

/// Every route key must be selected by at least one output alias, under the
/// rule [`select`] applies, so a configured route can always fire.
pub fn validate_routes<'a>(
    routes: impl IntoIterator<Item = &'a str>,
    aliases: impl IntoIterator<Item = &'a str>,
) -> Result<(), UnmatchedRoute> {
    let aliases: Vec<&str> = aliases.into_iter().collect();
    for route in routes {
        if !aliases
            .iter()
            .any(|alias| route_keys(alias).any(|key| key == route))
        {
            let mut aliases: Vec<String> =
                aliases.iter().map(|alias| (*alias).to_owned()).collect();
            aliases.sort();
            return Err(UnmatchedRoute {
                route: route.to_owned(),
                aliases,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Route {
        added: Option<&'static str>,
        deleted: Option<&'static str>,
    }

    fn added(route: &Route) -> Option<&'static str> {
        route.added
    }

    fn deleted(route: &Route) -> Option<&'static str> {
        route.deleted
    }

    fn routes() -> HashMap<String, Route> {
        HashMap::from([
            (
                "east.orders".to_owned(),
                Route {
                    added: Some("full"),
                    ..Route::default()
                },
            ),
            (
                "orders".to_owned(),
                Route {
                    added: Some("segment"),
                    deleted: Some(""),
                },
            ),
        ])
    }

    #[test]
    fn full_alias_then_last_segment_then_default_per_operation() {
        let routes = routes();
        let default = Route {
            added: Some("default"),
            deleted: Some("default delete"),
        };
        let pick = |alias, operation: fn(&Route) -> Option<&'static str>| {
            select(&routes, Some(&default), alias, |route| {
                operation(route).map(|template| template as &str)
            })
        };
        assert_eq!(pick("east.orders", added), Some("full"));
        assert_eq!(pick("west.orders", added), Some("segment"));
        assert_eq!(pick("orders", added), Some("segment"));
        assert_eq!(pick("other", added), Some("default"));
        // `east.orders` has no delete; the segment route's empty delete wins
        // over the default: an empty template ends the lookup.
        assert_eq!(pick("east.orders", deleted), Some(""));
        assert_eq!(pick("other", deleted), Some("default delete"));
        // Only the last segment is a candidate, never a longer suffix.
        assert_eq!(pick("a.east.orders", added), Some("segment"));
        assert_eq!(
            select(&routes, None, "other", |route: &Route| route.added),
            None
        );
        assert!(has_route(&routes, "west.orders") && !has_route(&routes, "other"));
        let btree: BTreeMap<String, Route> = routes.into_iter().collect();
        assert_eq!(
            select(&btree, None, "x.orders", |route: &Route| route.added),
            Some("segment")
        );
    }

    #[test]
    fn validation_accepts_exactly_the_routes_selection_can_reach() {
        let aliases = ["east.orders", "sensors"];
        for route in ["east.orders", "orders", "sensors"] {
            assert_eq!(validate_routes([route], aliases), Ok(()), "{route}");
        }
        // A deeper dotted suffix never resolves, so it is refused.
        for route in ["a.east.orders", "east", "b.sensors", "ghost"] {
            let error = validate_routes([route], aliases).expect_err(route);
            assert_eq!(error.route, route);
            assert_eq!(error.aliases, ["east.orders", "sensors"]);
        }
        let aliases = ["a.b.c"];
        assert!(validate_routes(["b.c"], aliases).is_err());
        assert_eq!(validate_routes(["c", "a.b.c"], aliases), Ok(()));
    }
}
