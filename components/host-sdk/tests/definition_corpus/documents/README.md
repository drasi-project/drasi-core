# The graph definition corpus

The definitions the `definition_corpus` tests read. Their contract is the
repository's [graph definition reference](../../../../../docs/reference/graph-definition.md)
and [managed configuration reference](../../../../../docs/reference/managed-configuration.md).
The documents are maintained here: change them here, with the tests.

## Where they came from

The documents under `drasi-core/`, `drasi-server/` and
`learning-drasi-server/` are copies of the 117 example definitions of the
ideal seeds in `lib/docs/ideal-seeds/`, one per DrasiLib instance of the sample
programs and configurations of those three repositories, at the same relative
paths. Each document's header comments name the program or configuration it
describes. The seeds predate the current graph definition format; each copy
was brought into line with it, keeping its intent:

- Plugin settings: derived settings left out (a reaction's `outputs` aliases;
  an alias that differs from the input's name is the input's `as`);
  settings renamed or regrouped to the plugins' current schemas (for example
  the HTTP reaction's `routes` under `outputTemplates`, the PostgreSQL
  source's `publication`, middleware settings in camelCase); retry counts left
  out, because a reaction makes one delivery attempt and the graph retries.
- References: `${seed:dir}` is `${definition:dir}`; a secret setting takes a
  `${secret:...}` or `${env:...}` reference without a default, so literals and
  defaults there became environment references; a reference where the
  graph's shape is written (an instance `id`), nested in another reference,
  or one that leaves its setting out, was replaced by its value.
- Inputs: an input's `nodes`, `relations` and `pipeline` are under its
  `config`; `bootstrap: false` on an input is `initialState: false`; inputs
  listed per port are entries with `toPort`.
- Durable sources: a `qos` pipe with `recovery: {kind: admission}` is the
  source's `admission`, and the pipe keeps only `subscriber` and `start`;
  `maxEnvelopeBytes` is `maxEntryBytes`.
- Bootstrap: a PostgreSQL snapshot provider named on its source without
  settings is the source's paired provider,
  `drasi.bootstrap-provider/postgres-coordinated-changes`, with `coordinatedSnapshot:
  true` on the source; a slot name of a managed slot is left out.
- Application components: the `drasi.source/application`,
  `drasi.continuous-model/application` and `drasi.reaction/application` kinds
  take no `config`; the settings the program builds a component with are a
  comment above it.
- Renamed kinds: `drasi.source/counter`,
  `drasi.bootstrap-provider/postgres-coordinated-changes`.
- Left out: `enabled` and inputs chosen by pattern; a component that
  existed only when a variable was set is left out, as in the program's
  default run.

A document's own notes say what changed where the change is not one of these.

## The other documents

- `coverage/`: definitions that use the fields no example uses,
  `normal-form.yaml`, whose fields are written in spellings an export does
  not write (explicit defaults, a secret that names the only secret store),
  so that the round-trip laws check each, and `standard-models.yaml`, in
  which the Continuous Policy and the Continuous Optimizer start behind a
  query that already holds rows.
- `built-ins/`: one definition for each built-in kind that a definition
  can name in this release.
- `refusals/`: invalid definitions. Each names, in comments, the document
  location and a fragment of the message of every problem it is refused with
  (`# expect: <location> :: <fragment>`, `<document>` for the document
  itself), and the application components the program supplies when they
  differ from the declared ones (`# applications: a, b`).
- `run-values.yaml`: the environment variables and parameter values of the
  run every document compiles in.

## Tiers

1. Every valid document loads and matches the definition schema.
2. Every document whose kinds the test host registers compiles: the host
   registers every plugin of this workspace, the built-in kinds and stand-ins
   for the kinds of one application (the stockroom, move-a-wall and GPU
   cluster lab demos). Together these documents use every field of the
   schema, apart from those the coverage test excludes with a reason. The
   documents left to tier 1 are listed, with the reason, in
   [`corpus.rs`](../corpus.rs); [`coverage.rs`](../coverage.rs) checks field
   coverage and records each exclusion.
3. The library examples `builder.yaml` and `with-rocksdb-index.yaml`, the
   developer guide's `stockroom.state.yaml`, the GPU cluster lab (ignored,
   see below), `coverage/standard-models.yaml` and each built-in kind's
   document seed an instance and run ([`run.rs`](../run.rs)).

Every tier 2 document also round-trips through export
([`laws.rs`](../laws.rs)):
exporting the state it seeds gives its normal form, an export seeds an
instance that exports it again, and an export compiles to the stored state
it came from, allowing for allocated IDs and their derived identities.
Exact and authored-ID exports check the distinction between an ID's value
and whether the author wrote it. Applying the default export of the current
configuration without directives, as either a whole graph or a merge, is an
empty change and keeps the definition revision. See
[Round-trip guarantees](../../../../../docs/reference/graph-definition.md#round-trip-guarantees).

The configuration change ([`diff.rs`](../diff.rs)) is checked over tier 2 as well:
an export compiled against the state it came from is an empty change, every
pair of tier 2 states obeys the laws of a change, and single-edit variants
of each document (adding, removing and renaming components, editing their
settings, inputs, pipes and policies, stores, defaults, instance settings and
references) change exactly the records each edit should.

The [refusal tests](../refusals.rs) check invalid documents separately.
They require exactly the expected set of document locations and check each
expected message fragment, not just that compilation failed. An optional
`# host: ...` comment changes the test host facts: `memory-configuration-store`,
`no-temporary-directory` or `child-instances`.

## Out of this version

Application components with more than one port of a direction are not part
of this version: an application source has the one output port `out`, an
application continuous model the ports `in` and `out`, and an application
reaction the one input port `in`. See
[Application components](../../../../../docs/reference/graph-definition.md#application-components).

The GPU cluster lab's document is the definition the lab runs. It compiles
in tier 2 with a stand-in for the lab's one kind, and its tier 3 test stays
ignored (its PostgreSQL source and paired provider need a PostgreSQL
server).

The apply/no-op tests build seeded instances without starting their components.
They skip a document listed in `laws::UNRUNNABLE_TELEMETRY` only if the builder
rejects its telemetry: the test process lacks the required host metric
registration or distributed trace adapter. Compile-level export and diff
checks still cover those documents.

## Renamed copies

drasi-core's naming check (`make check-code-names`) refuses one word that
some Drasi Server example names begin with. Those copies are named
`examples/server-*.yaml` here, and the word is replaced by "server" inside
the copies, including in comments that name a Drasi Server file. Each such
copy still names its source example in its first comment line, in that
replaced form.
