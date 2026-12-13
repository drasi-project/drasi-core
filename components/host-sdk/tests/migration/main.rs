// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Migration suites over the deterministic test components
//! (`drasi-test-components`): a graph is seeded from a definition, its
//! sources are driven a step at a time, and every recorder is compared with
//! an oracle that simulates the graph from the sources' script. The
//! configuration is then changed (a whole definition, a merge, a partial
//! edit, a removal, a rename, directives, a stop, a crash), more steps are
//! driven, and the recorders are compared again. Results views beside the
//! recorders are compared with the producers' current contents.

mod cases;
mod crash;
mod findings;
mod lab;
mod oracle;
mod run;
mod spec;
mod views;
mod walk;
