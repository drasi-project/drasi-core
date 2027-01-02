// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one choice for the whole graph, `graph` of the definition, written in code.

use super::{DrasiLibBuilder, Graph};
use crate::definition::{DefinitionError, GraphDefinition};

impl DrasiLibBuilder {
    /// Says whether the graph logs the data that flows: `graph` of the
    /// definition that the instance is seeded from. Without it a graph is a
    /// memory graph, [`Graph::memory`].
    ///
    /// It joins the definition as an entry of [`Self::with_source`] does,
    /// whichever is called first, or makes one when none is given. `build`
    /// refuses it beside a `graph` in the definition, and another kind than
    /// the one of the configuration that the instance keeps already. A
    /// logged graph needs a store that keeps the configuration
    /// ([`Self::with_configuration_store`]).
    ///
    /// ```
    /// use drasi_lib::{DrasiLib, Graph};
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> anyhow::Result<()> {
    /// let core = DrasiLib::builder().with_graph(Graph::memory()).build().await?;
    /// # core.shutdown().await.result?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_graph(mut self, graph: Graph) -> Self {
        self.graph = Some(graph);
        self
    }
}

/// Writes `graph` into `definition`, or into an empty definition when there is none. One that
/// has a `graph` already is refused.
pub(super) fn merge(
    definition: Option<GraphDefinition>,
    graph: Option<Graph>,
) -> Result<Option<GraphDefinition>, DefinitionError> {
    let Some(graph) = graph else {
        return Ok(definition);
    };
    // `GraphDefinition::new`, not the default: the default's format version is 0.
    let mut definition = match definition {
        Some(definition) => definition,
        None => GraphDefinition::new(),
    };
    if definition.graph.is_some() {
        return Err(DefinitionError::single(
            "graph",
            "the graph definition already has `graph`: write it there or with `with_graph`, not both",
        ));
    }
    definition.graph = Some(graph.into());
    Ok(Some(definition))
}
