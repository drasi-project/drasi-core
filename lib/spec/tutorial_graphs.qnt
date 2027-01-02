// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// The graphs of the tutorials, as examples for `graph_flow.qnt`.
//
// This file adds no rule. It gives `graph_flow.qnt`, the model of the states
// and the flow together, the graphs that the tutorials of Drasi Server build
// (the repository `learning-drasi-server`, folder `tutorials`), so that the
// rules are checked on graphs that people run, and not only on the two or
// three components of the examples in `graph_flow.qnt`.
//
// What it describes:
// - Each graph has the sources, the queries and the reactions of a tutorial,
//   with the tutorial's connections. A component has the tutorial's name.
// - The bootstrap provider of a source is not a component here. In the flow a
//   source has no way of starting, and a provider is not a sender
//   (`mcg.qnt`, rule A10).
// - A reaction that prints changes and shows no starting rows starts empty
//   (B1): `log-reaction`, `console-log` and `discord-alerts`. Every other
//   component starts from its inputs (B2), as a query and a dashboard of the
//   tutorials do.
// - What the user does in a graph is what the tutorials do to a running
//   graph, and more: a component is added at any time, in any order, and is
//   removed, replaced, stopped and started. A component can fail.
//
// What a tutorial does and this file does not have:
// - A stop and a new start of the server. In a graph that logs none of its
//   data, every component starts again by its way after a restart of the
//   process (`mcg.qnt`, rule M1), which is the start of the graph that every
//   example here has. A graph whose queries go on where they were is a
//   logged graph (`lcg.qnt`).
// - What a query computes, its timers, and what a reaction sends outside.
//
// DrasiLib symbols: none of its own. The graphs are those of the files
// `tutorials/*/server-config.yaml` of `learning-drasi-server`, read on
// 2027-01-01.
//
// Bounds: three to twelve components, one or two changes for each source,
// and a small number of requests, failures and commands, given in each
// example. The checker tries every run of the small examples
// (`// check:`). On the large ones it would not end, so they have long
// random runs (`// run:`), which `simulate.py` carries out. Each line of
// random runs has a fixed seed, and the simulator then uses one thread: on
// the largest graphs that is two to five runs in a second, so the counts
// are those that end in well under the hour that `simulate.py` allows.
module tutorial_graphs {
  type Connection = (int, int, int)             // (sender, OUT port of the sender, reader)

  // A buffer of the given size for the OUT port of every sender.
  pure def buffers(graph: Set[Connection], room: int): (int, int) -> int =
    graph.map(k => (k._1, k._2)).mapBy(p => room)
  // The changes that the outside gives each source: `each` for a source,
  // none for any other component.
  pure def changesOf(n: int, sources: Set[int], each: int): int -> int =
    0.to(n - 1).mapBy(c => if (sources.contains(c)) each else 0)
  // The Source Time of each change: the sources take turns.
  pure def timesOf(sources: Set[int], each: int): (int, int) -> int =
    tuples(sources, 1.to(each)).mapBy(k => (k._2 - 1) * sources.size() + sources.filter(o => o < k._1).size() + 1)

  // Getting Started, step 3. A chain.
  // 0 my-postgres, 1 all-messages, 2 log-reaction.
  pure val CHAIN: Set[Connection] = Set((0, 0, 1), (1, 0, 2))

  // Getting Started, step 4. `log-reaction` reads `all-messages` twice: at
  // once, and through `hello-world-senders`.
  // 0 my-postgres, 1 all-messages, 2 hello-world-senders, 3 log-reaction.
  pure val TRIANGLE: Set[Connection] = Set((0, 0, 1), (1, 0, 2), (1, 0, 3), (2, 0, 3))

  // High Risk Containers. Two sources meet in a join, one of them through a
  // query.
  // 0 k8s, 1 pod-containers, 2 devops, 3 high-risk-containers, 4 dashboard,
  // 5 discord-alerts.
  pure val CONTAINERS: Set[Connection] = Set((0, 0, 1), (1, 0, 3), (2, 0, 3), (3, 0, 4))
  pure val CONTAINERS_WITH_ALERTS: Set[Connection] = CONTAINERS.union(Set((3, 0, 5)))

  // Getting Started, the whole graph.
  // 0 my-postgres, 1 location-tracker, 2 all-messages, 3 inactive-senders,
  // 4 hello-world-senders, 5 message-counts, 6 messages-with-location,
  // 7 log-reaction.
  pure val GETTING_STARTED: Set[Connection] = Set(
    (0, 0, 2), (0, 0, 3), (2, 0, 4), (2, 0, 5), (2, 0, 6), (2, 0, 7), (4, 0, 7), (1, 0, 6))

  // Building Comfort. The longest path: a source, four queries, a reaction.
  // 0 building-facilities, 1 room-comfort, 2 floor-comfort-level-calc,
  // 3 building-comfort-level-calc, 4 room-alert, 5 floor-alert,
  // 6 building-alert, 7 dashboard, 8 console-log.
  pure val BUILDING_COMFORT: Set[Connection] = Set(
    (0, 0, 1), (1, 0, 2), (2, 0, 3), (1, 0, 4), (2, 0, 5), (3, 0, 6),
    (1, 0, 7), (2, 0, 7), (3, 0, 7), (4, 0, 7), (5, 0, 7), (6, 0, 7),
    (4, 0, 8), (5, 0, 8), (6, 0, 8))

  // Curbside Pickup. Two sources, each with two queries of its own, and a
  // join of the two sources that two more queries read.
  // 0 retail-ops, 1 physical-ops, 2 orders-preparing, 3 orders-ready,
  // 4 vehicles-parking, 5 vehicles-curbside, 6 pickup-state, 7 delivery,
  // 8 delay, 9 dashboard.
  pure val CURBSIDE: Set[Connection] = Set(
    (0, 0, 2), (0, 0, 3), (0, 0, 6), (1, 0, 4), (1, 0, 5), (1, 0, 6), (6, 0, 7), (6, 0, 8),
    (2, 0, 9), (3, 0, 9), (4, 0, 9), (5, 0, 9), (7, 0, 9), (8, 0, 9))

  // OTel Observability. Three sources and two joins, one after the other.
  // 0 slo, 1 k8s, 2 otel, 3 current-health, 4 checkout-health, 5 slo-alert,
  // 6 slo-alert-notices, 7 service-dependencies, 8 checkout-heartbeat,
  // 9 missing-heartbeat, 10 dashboard, 11 console-log.
  pure val OBSERVABILITY: Set[Connection] = Set(
    (0, 0, 5), (1, 0, 3), (2, 0, 3), (2, 0, 7), (2, 0, 8), (3, 0, 4), (3, 0, 5), (3, 0, 10),
    (5, 0, 6), (5, 0, 10), (5, 0, 11), (8, 0, 9), (8, 0, 10), (7, 0, 10), (7, 0, 11),
    (9, 0, 10), (9, 0, 11), (4, 0, 10), (6, 0, 10))
}

// Getting Started, step 3. The user removes one component, or gives it a new
// object. A removed component can be added again, as a reaction that reads
// the rows of a query for a time is.
// check: tutorial_chain invariant allTheRulesHold holds
// check: tutorial_chain temporal everyStopReturns holds
// check: tutorial_chain temporal theGraphComesToRest holds
// check: tutorial_chain temporal aWaitEndsWhenItsCauseIsFixed holds
// check: tutorial_chain invariant noWorkIsDone violated -- witness: every component is Running and has processed everything
// check: tutorial_chain invariant noSenderGoesOnWithoutARemovedReader violated -- witness: `all-messages` is removed, and `my-postgres` pushes all its changes
module tutorial_chain {
  import tutorial_graphs.*
  import graph_flow(
    N = 3, CONNECTIONS = CHAIN, SIZE = buffers(CHAIN, 1), NO_BOOTSTRAP = Set(2), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = changesOf(3, Set(0), 2), TIME = timesOf(Set(0), 2),
    AUTO_START = 0.to(2), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("remove", "replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).* from "./graph_flow"
}

// Getting Started, step 4. The user gives one component a new object, as the
// tutorial does for `log-reaction` when its inputs change. The source gets
// one change here, so that the checker tries every run in a short time.
// check: tutorial_triangle invariant allTheRulesHold holds
// check: tutorial_triangle temporal everyStopReturns holds
// check: tutorial_triangle temporal theGraphComesToRest holds
// check: tutorial_triangle temporal aWaitEndsWhenItsCauseIsFixed holds
// check: tutorial_triangle invariant noWorkIsDone violated -- witness
// check: tutorial_triangle invariant noWorkIsDoneWithASecondObject violated -- witness: a component has a new object, and the work is done again
module tutorial_triangle {
  import tutorial_graphs.*
  import graph_flow(
    N = 4, CONNECTIONS = TRIANGLE, SIZE = buffers(TRIANGLE, 1), NO_BOOTSTRAP = Set(3), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(4, Set(0), 1), TIME = timesOf(Set(0), 1),
    AUTO_START = 0.to(3), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).* from "./graph_flow"
}

// The same with two changes of the source. The checker needs about nine
// minutes for every run of this one (6.2 million states), so it has random
// runs.
// run: tutorial_triangle_two_changes allTheRulesHold holds 20000 300
// run: tutorial_triangle_two_changes noWorkIsDone violated 20000 300 -- witness
// run: tutorial_triangle_two_changes noWorkIsDoneWithASecondObject violated 20000 300 -- witness
module tutorial_triangle_two_changes {
  import tutorial_graphs.*
  import graph_flow(
    N = 4, CONNECTIONS = TRIANGLE, SIZE = buffers(TRIANGLE, 1), NO_BOOTSTRAP = Set(3), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(4, Set(0), 2), TIME = timesOf(Set(0), 2),
    AUTO_START = 0.to(3), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 1, MAX_FAULTS = 0,
    REQUESTS = Set("replace"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).* from "./graph_flow"
}

// High Risk Containers. The components are added, built and started in any
// order, and each source gets one change.
// check: tutorial_containers invariant allTheRulesHold holds
// check: tutorial_containers invariant noWorkIsDone violated -- witness
// run: tutorial_containers allTheRulesHold holds 20000 400
module tutorial_containers {
  import tutorial_graphs.*
  import graph_flow(
    N = 5, CONNECTIONS = CONTAINERS, SIZE = buffers(CONTAINERS, 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(5, Set(0, 2), 1), TIME = timesOf(Set(0, 2), 1),
    AUTO_START = 0.to(4), USES = Set(), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 0, MAX_FAULTS = 0,
    REQUESTS = Set(), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0
  ).* from "./graph_flow"
}

// High Risk Containers with `discord-alerts`. `devops` is built with the
// store. The user makes up to three requests of any kind and two commands
// for a switch, and a component can fail twice.
// run: tutorial_containers_with_alerts allTheRulesHold holds 20000 400
// run: tutorial_containers_with_alerts noWorkIsDone violated 20000 400 -- witness
module tutorial_containers_with_alerts {
  import tutorial_graphs.*
  import graph_flow(
    N = 6, CONNECTIONS = CONTAINERS_WITH_ALERTS, SIZE = buffers(CONTAINERS_WITH_ALERTS, 2), NO_BOOTSTRAP = Set(5), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(6, Set(0, 2), 2), TIME = timesOf(Set(0, 2), 2),
    AUTO_START = 0.to(5), USES = Set(2), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 2,
    REQUESTS = Set("start", "stop", "pause", "restart", "replace", "remove", "retry", "resource"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).* from "./graph_flow"
}

// Getting Started, the whole graph. `my-postgres` is built with the store.
// The same requests, commands and failures.
// run: tutorial_getting_started allTheRulesHold holds 20000 400
// run: tutorial_getting_started noWorkIsDone violated 20000 400 -- witness
// run: tutorial_getting_started noWorkIsDoneWithASecondObject violated 20000 400 -- witness
module tutorial_getting_started {
  import tutorial_graphs.*
  import graph_flow(
    N = 8, CONNECTIONS = GETTING_STARTED, SIZE = buffers(GETTING_STARTED, 2), NO_BOOTSTRAP = Set(7), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(8, Set(0, 1), 2), TIME = timesOf(Set(0, 1), 2),
    AUTO_START = 0.to(7), USES = Set(0), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 2,
    REQUESTS = Set("start", "stop", "pause", "restart", "replace", "remove", "retry", "resource"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).* from "./graph_flow"
}

// Building Comfort. The same requests, commands and failures.
// run: tutorial_building_comfort allTheRulesHold holds 10000 400
// run: tutorial_building_comfort noWorkIsDone violated 10000 400 -- witness
module tutorial_building_comfort {
  import tutorial_graphs.*
  import graph_flow(
    N = 9, CONNECTIONS = BUILDING_COMFORT, SIZE = buffers(BUILDING_COMFORT, 2), NO_BOOTSTRAP = Set(8), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(9, Set(0), 2), TIME = timesOf(Set(0), 2),
    AUTO_START = 0.to(8), USES = Set(0), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 2,
    REQUESTS = Set("start", "stop", "pause", "restart", "replace", "remove", "retry", "resource"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).* from "./graph_flow"
}

// Curbside Pickup. Both sources are built with the store. The same
// requests, commands and failures.
// run: tutorial_curbside allTheRulesHold holds 5000 400
// run: tutorial_curbside noWorkIsDone violated 5000 400 -- witness
module tutorial_curbside {
  import tutorial_graphs.*
  import graph_flow(
    N = 10, CONNECTIONS = CURBSIDE, SIZE = buffers(CURBSIDE, 2), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(10, Set(0, 1), 2), TIME = timesOf(Set(0, 1), 2),
    AUTO_START = 0.to(9), USES = Set(0, 1), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 2,
    REQUESTS = Set("start", "stop", "pause", "restart", "replace", "remove", "retry", "resource"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).* from "./graph_flow"
}

// OTel Observability. The same requests, commands and failures.
// run: tutorial_observability allTheRulesHold holds 3000 400
// run: tutorial_observability noWorkIsDone violated 3000 400 -- witness
module tutorial_observability {
  import tutorial_graphs.*
  import graph_flow(
    N = 12, CONNECTIONS = OBSERVABILITY, SIZE = buffers(OBSERVABILITY, 2), NO_BOOTSTRAP = Set(11), FROM_PROVIDER = Set(), WINDOW = 1,
    CHANGES = changesOf(12, Set(0, 1, 2), 1), TIME = timesOf(Set(0, 1, 2), 1),
    AUTO_START = 0.to(11), USES = Set(0), RETRY_LIMIT = 1, WAYS = Set("Drain"), MAX_REQUESTS = 3, MAX_FAULTS = 2,
    REQUESTS = Set("start", "stop", "pause", "restart", "replace", "remove", "retry", "resource"), OFF_AT_FIRST = Set(),
    COMMANDS = Set("start", "stop", "drain"), MAX_COMMANDS = 2
  ).* from "./graph_flow"
}
