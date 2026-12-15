# Drasi Core documentation

The documentation for the Drasi platform is at https://drasi-docs.azurewebsites.net/,
with its source in the [drasi-project/docs repository](https://github.com/drasi-project/docs).
This folder and the guides beside the code document drasi-core itself.

## Documentation homes

drasi-core's documentation has three homes, each with one job. Put new
material in the home that fits it and link to it from the others.

| Home | Job |
|---|---|
| [Developer guide](../lib/docs/developer-guide/README.md) | The definitive book for drasi-lib: building, composing, operating and recovering applications, using the plugins that connect a graph to external systems, and writing plugins of every type through testing, packaging and publishing |
| [Technical reference](reference/README.md) | Lookup material: the graph definition format, settings, capabilities, errors, telemetry names, the plugin interface, the plugin catalogue and the API entry points |
| [Maintainers guide](../lib/docs/computation-graph-maintainers-guide.md) | The internals: runtime ownership, lifecycle, recovery, plugin services and code navigation, for engineers changing drasi-core |

The standards beside the plugin code are the checklists a plugin of each type
must meet: [sources](../components/sources/STANDARD.md),
[bootstrap providers](../components/bootstrap-providers/STANDARD.md),
[continuous models](../components/continuous-models/STANDARD.md) and
[reactions](../components/reactions/STANDARD.md).

## Vocabulary

[Glossary](glossary.md): the words for components and their roles (source,
bootstrap provider, continuous model, query, reaction, delivery reaction,
subscriber) and for position, progress, checkpoint and cursor.

[Identifier grammar](identifiers.md): the form of factory kinds, protocol
identifiers, schema IDs and contract IDs, and when a stored identifier may change.

## Planning and review

The [remaining-work document](../lib/docs/computation-graph-remaining-work.md)
is the single active list of known issues, investigations, qualification gaps
and suggested improvements across drasi-core and its consumers, with
priorities, scope and completion criteria.

The [runtime architecture review](../lib/docs/runtime-architecture.md)
holds DrasiLib and graph ownership diagrams, a production-type inventory, a
runtime cardinality matrix and a namespace LOC heatmap, and says how to
regenerate and compare them.

## Contributing

The [contributor guides](contributing/how-to.md) cover prerequisites,
building, the code layout, writing code, tests, pull requests and reviews.

Release operators: [repairing signatures on existing plugin releases](contributing/plugin-signature-repair.md).
