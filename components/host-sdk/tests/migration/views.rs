// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Results views (`drasi.reaction/test-results-view`), reactions that declare their
//! input a snapshot input: added beside a running producer, a view starts
//! from the producer's current contents and then follows its changes, with
//! no gap and no duplicate; it starts from them again after it or its
//! producer is restarted, recreated or replaced. [`Run::check`] compares
//! every view with the oracle after each check.

use std::time::Duration;

use drasi_contracts::configuration_change::Directive;
use drasi_lib::definition::GraphDefinitionExt;
use drasi_test_components::control::ViewEvent;

use crate::cases::{base, finish, seeded};
use crate::findings::judge;
use crate::lab::Configuration;
use crate::run::{view_held, Run};
use crate::spec::Store;

async fn both<F, Fut>(name: &str, case: F) -> anyhow::Result<()>
where
    F: Fn(Store) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let mut failures = Vec::new();
    for store in [Store::Memory, Store::Durable] {
        if let Err(error) = judge(name, Some(store), case(store).await) {
            failures.push(format!("{store:?}: {error:#}"));
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n\n"));
    Ok(())
}

/// The changes a view applied from `events`, as element ID and image
/// after, beside what recorder `twin` received from `mark` on.
fn changes_since(
    run: &Run,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<ViewEvent>,
    twin: &str,
    mark: usize,
) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let mut applied = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            ViewEvent::Changed { element, after, .. } => applied.push(format!(
                "{} {:?}",
                element.1,
                after.map(|after| after.properties)
            )),
            other => anyhow::bail!("the view had a {other:?} while it followed changes"),
        }
    }
    let received = run
        .lab
        .recording(twin)?
        .received()?
        .into_iter()
        .skip(mark)
        .map(|received| {
            format!(
                "{} {:?}",
                received.element,
                received.after.map(|after| after
                    .into_iter()
                    .map(|(name, value)| (name, value.to_string()))
                    .collect::<std::collections::BTreeMap<_, _>>())
            )
        })
        .collect();
    Ok((applied, received))
}

/// Views added to a seeded graph beside its recorders. A view of the
/// source and one of the total start from their current contents; one of
/// the map-filter, which keeps no state, starts empty. Each then applies
/// exactly the changes its recorder twin receives, one step at a time.
async fn views_added_beside_running_producers(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run
        .model
        .spec
        .clone()
        .view("rows-view", "rows")
        .view("sums-view", "totals")
        .view("kept-view", "evens");
    run.merge(&["rows-view", "sums-view", "kept-view"]).await?;
    run.check_views().await?;
    let sums = run.lab.view("sums-view")?;
    let totals = run.lab.id("totals")?;
    anyhow::ensure!(
        sums.version() == 1 && view_held(&sums.results()?, &totals) == run.model.contents("totals"),
        "the total's view did not start from one snapshot of its groups: {} events",
        sums.version()
    );
    let kept = run.lab.view("kept-view")?;
    anyhow::ensure!(
        kept.results()?.values().all(|held| held.is_empty()),
        "the map-filter's view did not start empty: {:?}",
        kept.results()?
    );
    let mut followed = Vec::new();
    for (view, twin) in [
        ("rows-view", "raw"),
        ("sums-view", "sums"),
        ("kept-view", "kept"),
    ] {
        followed.push((
            view,
            twin,
            run.lab.view(view)?.subscribe()?,
            run.lab.recording(twin)?.len(),
        ));
    }
    for _ in 0..10 {
        run.emit("rows", 1).await?;
        run.check().await?;
    }
    for (view, twin, mut events, mark) in followed {
        let (applied, received) = changes_since(&run, &mut events, twin, mark)?;
        anyhow::ensure!(
            applied == received,
            "view `{view}` applied\n{applied:#?}\nbut `{twin}` received\n{received:#?}"
        );
    }
    let evens = run.lab.id("evens")?;
    let kept_held = view_held(&kept.results()?, &evens);
    let recorded: std::collections::BTreeMap<_, _> = run
        .lab
        .recording("kept")?
        .state()?
        .into_iter()
        .map(|((_, element), image)| (element, image))
        .filter(|(element, _)| kept_held.contains_key(element))
        .collect();
    anyhow::ensure!(
        kept_held.len() == recorded.len()
            && kept_held.iter().all(|(element, image)| {
                recorded
                    .get(element)
                    .is_some_and(|recorded| recorded.properties == image.properties)
            }),
        "the map-filter's view holds {kept_held:?}, not what its recorder holds"
    );
    finish(run).await
}

/// A view with `bootstrap: none` receives changes only.
async fn a_view_without_bootstrap_follows_changes_only(store: Store) -> anyhow::Result<()> {
    let mut run = seeded(store).await?;
    run.model.spec = run.model.spec.clone().view("late", "totals");
    if let Some(view) = run.model.spec.views.get_mut("late") {
        view.no_bootstrap = true;
    }
    run.merge(&["late"]).await?;
    let late = run.lab.view("late")?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    anyhow::ensure!(
        late.results()?.values().all(|held| held.is_empty()),
        "a view with `bootstrap: none` started from {:?}",
        late.results()?
    );
    let mut events = late.subscribe()?;
    let mark = run.lab.recording("sums")?.len();
    run.emit("rows", 5).await?;
    run.check().await?;
    let (applied, received) = changes_since(&run, &mut events, "sums", mark)?;
    anyhow::ensure!(
        applied == received,
        "applied\n{applied:#?}\nreceived\n{received:#?}\nevents {:#?}\n{}",
        late.events()?,
        run.lab.states()
    );
    finish(run).await
}

/// `restart` and then `replace` of `name`, with steps during each, in the
/// base graph with a view of the source and one of the total.
async fn directives_beside_views(store: Store, name: &str) -> anyhow::Result<()> {
    let mut run = seeded_with_views(store).await?;
    for directive in [
        Directive::Restart(vec![name.into()]),
        Directive::Replace(vec![name.into()]),
    ] {
        let requested = run.during("rows", 5)?;
        run.apply(vec![directive.clone()])
            .await
            .map_err(|error| error.context(format!("{directive:?}")))?;
        run.emit_requested("rows", requested).await?;
        if matches!(directive, Directive::Replace(_)) && run.replace_rebuilds(name) {
            run.rebuilt(name).await?;
        }
        run.check()
            .await
            .map_err(|error| error.context(format!("after {directive:?}")))?;
    }
    finish(run).await
}

/// A view recreated by a change of `onPermanentFailure` starts from the
/// current contents again.
async fn a_view_is_recreated(store: Store) -> anyhow::Result<()> {
    let mut run = seeded_with_views(store).await?;
    let mut definition = run.spec().to_json();
    definition["reactions"]["sums-view"]["config"]["onPermanentFailure"] =
        serde_json::json!("skip");
    let definition = drasi_lib::definition::GraphDefinition::from_yaml(&definition.to_string())?;
    let requested = run.during("rows", 5)?;
    let change = run
        .lab
        .apply(
            &definition,
            drasi_lib::management::ApplyMode::Replace,
            Vec::new(),
        )
        .await?;
    crate::cases::ensure_plan(&change, "sums-view", "Recreate/Preserve")?;
    run.emit_requested("rows", requested).await?;
    run.check().await?;
    finish(run).await
}

/// The base graph with a view of the source and one of the total, seeded
/// and checked after 20 steps.
async fn seeded_with_views(store: Store) -> anyhow::Result<Run> {
    let spec = base(store)
        .view("rows-view", "rows")
        .view("sums-view", "totals");
    let mut run = Run::seed(&spec, Configuration::for_spec(&spec)).await?;
    run.emit("rows", 20).await?;
    run.check().await?;
    Ok(run)
}

/// The total is rebuilt from its input (`scale`): its view starts from the
/// rebuilt groups.
async fn a_views_total_rebuilt(store: Store) -> anyhow::Result<()> {
    let mut run = seeded_with_views(store).await?;
    run.model
        .spec
        .totals
        .get_mut("totals")
        .expect("totals")
        .scale = 3;
    let change = run.apply(Vec::new()).await?;
    crate::cases::ensure_plan(&change, "totals", "Recreate/Rebootstrap")?;
    // Its subscribers are rebuilt with it: the view from the rebuilt contents.
    crate::cases::ensure_plan(&change, "sums-view", "Recreate/Preserve")?;
    run.rebuilt("totals").await?;
    run.check_views().await?;
    finish(run).await
}

/// The source's `keys` and `groups` change at a restart.
async fn a_views_source_restarted_with_new_settings(store: Store) -> anyhow::Result<()> {
    let mut run = seeded_with_views(store).await?;
    let source = run.model.spec.sources.get_mut("rows").expect("rows");
    source.keys = 12;
    source.groups = 4;
    let change = run.apply(Vec::new()).await?;
    crate::cases::ensure_plan(&change, "rows", "Restart/Preserve")?;
    finish(run).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_views_total_is_rebuilt() -> anyhow::Result<()> {
    both("a_views_total_is_rebuilt", a_views_total_rebuilt).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_views_source_restarts_with_new_settings() -> anyhow::Result<()> {
    both(
        "a_views_source_restarts_with_new_settings",
        a_views_source_restarted_with_new_settings,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn views_start_from_their_producers_current_contents() -> anyhow::Result<()> {
    both(
        "views_start_from_their_producers_current_contents",
        views_added_beside_running_producers,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_without_bootstrap_receives_changes_only() -> anyhow::Result<()> {
    both(
        "a_view_without_bootstrap_receives_changes_only",
        a_view_without_bootstrap_follows_changes_only,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("a_view_is_restarted_and_replaced", |store| {
        directives_beside_views(store, "sums-view")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_views_total_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("a_views_total_is_restarted_and_replaced", |store| {
        directives_beside_views(store, "totals")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_views_source_is_restarted_and_replaced() -> anyhow::Result<()> {
    both("a_views_source_is_restarted_and_replaced", |store| {
        directives_beside_views(store, "rows")
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_is_recreated_from_the_current_contents() -> anyhow::Result<()> {
    both(
        "a_view_is_recreated_from_the_current_contents",
        a_view_is_recreated,
    )
    .await
}
