// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Wider example graphs for the runs that the tests of this crate replay. The
// models lib/spec/lcg.qnt and lib/spec/graph_flow_logged.qnt are imported as
// they are, with other constants than their own example graphs have, because
// those are too small for some situations: a step in the middle of a chain
// that waits for `disk` (L6), late records on `disk` at a crash, and a crash
// while the flow has not followed a removal (LG3, LG5). `make_runs.py` makes
// the runs. These graphs are for the simulator only: no check runs on them,
// and they add nothing to a model.

// The chain `orders` (0) -> `big-orders` (1) -> `email` (2), a reaction. The
// buffers are small, `disk` may be four steps behind, and the Source Times
// are not in order.
module logged_deep {
  import lcg(
    N = 3, CONNECTIONS = Set((0, 0, 1), (1, 0, 2)), SIZE = Map((0, 0) -> 2, (1, 0) -> 1),
    NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0, READ_AHEAD = 2,
    CHANGES = Map(0 -> 5, 1 -> 0, 2 -> 0), TIME = Map((0, 1) -> 1, (0, 2) -> 4, (0, 3) -> 2, (0, 4) -> 3, (0, 5) -> 5), SKIPS = Set(),
    OFF_AT_FIRST = Set(), TARGETS = Set(1), COMMANDS = Set("drain", "start"), MAX_COMMANDS = 2, MAX_FAILURES = 1, MAX_RESTARTS = 2,
    GROWS = Set(), SIZES = Set(1), MAX_RESIZES = 1, MAX_STARTS = 3,
    AHEAD = 4, REACTIONS = Set(2)
  ).* from "../../../lib/spec/lcg"
}

// `orders` (0) and `email` (1), a reaction. The user makes up to four
// requests: a new object for a component, or its removal.
module graph_flow_logged_removals {
  import graph_flow_logged(
    N = 2, CONNECTIONS = Set((0, 0, 1)), SIZE = Map((0, 0) -> 1), NO_BOOTSTRAP = Set(), FROM_PROVIDER = Set(), WINDOW = 0,
    CHANGES = Map(0 -> 1, 1 -> 0), TIME = Map((0, 1) -> 1), AHEAD = 1, REACTIONS = Set(1),
    AUTO_START = Set(0, 1), USES = Set(), RETRY_LIMIT = 0, WAYS = Set("Drain"), MAX_REQUESTS = 4, MAX_FAULTS = 0,
    REQUESTS = Set("replace", "remove"), OFF_AT_FIRST = Set(), COMMANDS = Set(), MAX_COMMANDS = 0, MAX_CRASHES = 1
  ).* from "../../../lib/spec/graph_flow_logged"
}

// `orders` (0) and `payments` (1) -> `big-orders` (2), a join with a window ->
// `email` (3), a reaction that starts empty. The user also sets the switches.
module graph_flow_logged_wide {
  import graph_flow_logged(
    N = 4, CONNECTIONS = Set((0, 0, 2), (1, 0, 2), (2, 0, 3)), SIZE = Map((0, 0) -> 1, (1, 0) -> 2, (2, 0) -> 1),
    NO_BOOTSTRAP = Set(3), FROM_PROVIDER = Set(), WINDOW = 1, CHANGES = Map(0 -> 3, 1 -> 3, 2 -> 0, 3 -> 0),
    TIME = Map((0, 1) -> 1, (0, 2) -> 5, (0, 3) -> 3, (1, 1) -> 2, (1, 2) -> 1, (1, 3) -> 4), AHEAD = 2, REACTIONS = Set(3),
    AUTO_START = Set(0, 1, 2, 3), USES = Set(), RETRY_LIMIT = 2, WAYS = Set("Drain", "Abort"), MAX_REQUESTS = 5, MAX_FAULTS = 1,
    REQUESTS = Set("stop", "start", "replace", "remove"), OFF_AT_FIRST = Set(), COMMANDS = Set("start", "stop", "drain"),
    MAX_COMMANDS = 3, MAX_CRASHES = 1
  ).* from "../../../lib/spec/graph_flow_logged"
}
