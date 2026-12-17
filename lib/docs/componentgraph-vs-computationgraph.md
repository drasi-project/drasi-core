# Component Graph and Computation Graph

Drasi watches data for changes and acts when the answer to a question you care
about changes. **DrasiLib** is the form of Drasi that you build into your own
program. **Drasi Server** is a ready-made program that runs DrasiLib and that
you manage through settings files and a web interface.

A Drasi application is made of **components**, its working parts. A
**source** brings changes in from an outside system, such as a database. A
**Continuous Query** (a query for short) is a question, written in the Cypher
or GQL query language, that Drasi keeps answering as the data changes. A
**reaction** delivers changes to something outside Drasi, for example by
sending a notification when a query's answer changes. Results leave Drasi only
through reactions.

The **Component Graph** is the earlier design inside DrasiLib. It kept a record
of an application's components and the links between them, while separate
managers ran sources, queries and reactions, each in its own way. The
**Computation Graph** is the current design. It runs every component itself,
together with the connections between them, the storage they use, and their
starting and stopping. One **graph definition**, a settings document,
describes a whole **instance**: one running copy of DrasiLib, with its own
components and settings.

This document compares the [Component Graph version of DrasiLib][old-core] with
the current DrasiLib and Drasi Server. It covers the benefits and improvements,
what works differently, what was removed, which problems are fixed, and the
limits that remain. Open work is tracked in the [remaining-work
list][remaining].

Some things stay the same. The same query engine, the part of Drasi that works
out a query's answer, answers queries written in Cypher or GQL. Queries could
already save their state so that it survives a restart (that is, be
**persistent**), and each change was already processed all or nothing. Several
queries could already share one source, and each query already ran on its own.

There is one plugin model. A **plugin** is an add-on that supplies one or more
**kinds**. A kind is one implementation of a **role**, which is what a part of
an application does: the PostgreSQL change source, for example, is a kind of
source. The plugins written for the Component Graph are retired; see
[Plugins](#plugins).

## Summary

The Computation Graph replaces separate managers for sources, queries and
reactions with one system that runs any mix of steps. It gives every part one
of eight roles and every kind a name that says what it is. It refuses a
combination that cannot work before anything is stored, and it treats starting
data, delivery failures, saving and recovery the same way everywhere. Running
applications can be changed safely, saved and rebuilt, split across processes,
and watched with standard monitoring tools. Moving from the Component Graph
needs some changes, listed in
[What changes when you move](#what-changes-when-you-move-from-the-component-graph),
and some gaps remain, listed in [Current limits](#current-limits).

### At a glance

| What changed | What it means for you |
|---|---|
| **Queries feed other steps.** A query's results come out in the same form as a source's changes. | Work out a figure once, such as each room's comfort, then reuse it for floor averages, alerts and a dashboard. |
| **Steps that are not queries.** A **continuous model** keeps its state up to date from its inputs and passes changes on; a query is one kind of continuous model. A **service** does background work. | Cleaning, checking and calculating become reusable steps instead of being squeezed into a query or a reaction. |
| **One set of roles and names.** Every part plays one of eight roles, and each kind's name says who publishes it, its role and what it is. Drasi keeps the processing data it saves for components in one kind of resource, the **state store**. | You can tell what a part does from its kind's name, and you choose where every component keeps its state in one place. |
| **Combinations are checked before anything is stored.** Each kind publishes what it can provide and what it may require, and each configured component declares what it provides and requires. | A combination that cannot work is refused when you ask for it, at the place in the definition that asks for it, instead of losing or repeating data later. |
| **Queries say what they cannot answer.** A query that tries to change data, or uses a pattern Drasi cannot follow, is refused before it runs, with the reason. | A query does not run while quietly ignoring part of what you wrote. |
| **One way to handle delivery failures.** Every reaction's short outages are retried, and a chosen rule handles a change that can never be delivered. | An outage at a destination heals by itself without losing or reordering changes, and you can see that the reaction is retrying. |
| **Loading existing data is part of the application.** **Bootstrap** (loading the data that already exists, then switching to live changes) runs over its own connections, and **bootstrap providers** (which supply that data) are components in their own right. | A query added later, or restarted, starts from a consistent copy of the data while live changes keep flowing to everyone else. A query can start from another query's results. |
| **Clear lines between accepted, processed and delivered.** Ready-made building blocks handle each line. | You choose the guarantee you need at each step, and recovery after a crash restarts at the first unfinished step. |
| **A safer component lifecycle.** Components can pause, every step has a time limit, and Drasi keeps track of unfinished cleanup. | A stop that cannot finish is reported, not hidden, and can be retried. A component that crashes is set aside until it is rebuilt. |
| **Planned changes that are safe to retry.** Each change is planned from what the plugin says each setting affects, and requests can carry a revision number and a request ID. | A setting that makes saved state wrong rebuilds that state; any other setting keeps it. You can repeat a request after losing its answer without applying it twice, and an edit based on out-of-date settings is refused. |
| **One definition for the whole application.** A graph definition describes an instance. It can be applied, merged, previewed and exported, it can leave values open for each run, and every accepted change is recorded. | A restart, or a new copy of the application, rebuilds the same components, and a failing component does not erase its saved definition. |
| **Parts of an application in separate processes.** A component can name an **isolation group**, which runs in a child instance in its own process. | The definition stays one document; Drasi generates the connections between the processes. |
| **Plugins for every role.** Plugins can supply components and resources of every role, and are checked when they load. | Plugins can ship separately, and an incompatible plugin is refused when it loads instead of failing while it runs. |
| **Monitoring built in.** Standard measurements, a record of the path each change took, logs for every component, and a history of the application's state. | Operators can follow one change from its source to its destination, and can tell a quiet application from a stuck one. |
| **Many defects fixed.** | Several specific causes of wrong totals, wiped saved state, skipped changes, ignored query clauses, query crashes and hidden cleanup failures are fixed. Other known failures remain; see [Current limits](#current-limits). |

## Words used in this document

- **Drasi, DrasiLib, Drasi Server**: Drasi watches data for changes. DrasiLib
  is the form you build into your own program. Drasi Server is a ready-made
  program that runs DrasiLib.
- **Instance**: one running copy of DrasiLib, with its own components and
  settings. Drasi Server can run several instances.
- **Component Graph, Computation Graph**: the earlier and the current design of
  DrasiLib, described above.
- **Role**: what a part of an application does. There are eight roles. Five
  are component roles: source, continuous model, reaction, service and
  bootstrap provider. Three are resource roles: state store (keeps component
  state), secret store (supplies secret values) and identity provider
  (supplies credentials). Each is described below.
- **Component**: a working part of an application, with one of the five
  component roles, its own ID, its own name and its own lifecycle.
- **Resource**: something components use that is not a component: a state
  store, a secret store or an identity provider. A resource has no data
  inputs or outputs.
- **Kind, publisher**: a kind is one implementation of a role, such as the
  PostgreSQL change source or the RocksDB state store. A kind's name has three
  parts: its publisher (the owner of the name; Drasi publishes the kinds that
  come with it), its role and its own name.
- **Plugin**: an add-on that supplies one or more kinds, which can have
  different roles. A plugin can be built into your program or, except for a
  state store, loaded from a separate file.
- **Host**: with a capital H, the Host is the part of Drasi that loads plugins
  and runs their components. With a small h, a host is a program that has
  DrasiLib built into it, such as Drasi Server or your own program.
- **Source, source change**: a source brings changes in from an outside system.
  Each change it reports is a source change: something was added, changed or
  deleted.
- **Element, node, relation, label, property**: Drasi sees data as **nodes**
  (things, such as a product or a room) and **relations** (links between them,
  such as "this room is on that floor"). Both are **elements**. A **label**
  names an element's type, such as Product. **Properties** are its named values,
  such as a quantity.
- **Query, result**: a query, in full a Continuous Query, is a question that
  Drasi keeps answering as data changes. Each row of its answer is a
  **result**.
- **Cypher, GQL**: the two languages that queries are written in.
- **Continuous Model**: a component that keeps its state up to date from the
  changes on its inputs and passes changes on when that state changes. A query
  is a continuous model marked as a query. Particular kinds have their own
  names, such as Continuous Query, Continuous View or Continuous Policy.
- **Middleware**: small ready-made steps that reshape incoming data, such as
  renaming a label or decoding a value.
- **Reaction**: a component that delivers changes to a destination outside
  Drasi, such as a web address, a database or your own program. It has no
  outputs.
- **Delivery reaction**: a reaction to which the Host hands its deliveries one
  operation at a time, in order. When each input is guaranteed to arrive only
  once, the Host records every finished operation and resumes with the ones
  left. When an input may arrive more than once, the Host keeps no record: the
  reaction's own saved place at its destination recognizes repeats, and an
  input that is tried again starts again at its first operation.
- **Service**: a component that runs alongside the others and has no data
  inputs or outputs.
- **Bootstrap, bootstrap provider**: bootstrap means loading the data that
  already exists, then switching to live changes without missing or repeating
  any. A bootstrap provider is a component that supplies that existing data.
- **Snapshot**: a copy of data as it stood at one moment.
- **Starting state**: the current contents that a subscriber starts from
  before it follows live changes, such as a bootstrap provider's snapshot or a
  query's current results.
- **Producer, subscriber**: along a connection, the producer is the component
  that sends changes and the subscriber is the component that receives them.
- **Port, pipe**: a **port** is a named connection point on a component, where
  changes go in or come out. A **pipe** is the connection that carries changes
  from one port to another. It can be a holding area in memory or a saved
  queue.
- **Position, progress**: a position is a place in a source's own change
  history, such as a point in a database's change log. Progress is how far a
  subscriber has safely handled its input: a position it has confirmed and
  saved.
- **Checkpoint**: the state of a query or continuous model, saved together with
  how far it had read its inputs, so that recovery can continue from there.
- **Replay**: sending saved changes again, for example after a restart.
- **Persistent, in memory only**: persistent data is saved so that it survives
  a restart. Data kept in memory only is lost when the program stops.
- **Transaction**: a group of changes that are saved together, all or nothing.
- **State store**: a resource that keeps component state, such as the data a
  query keeps to answer its question, or a source's saved position. The memory
  store is built in; the RocksDB and Garnet stores are plugins.
- **Secret store, identity provider**: a secret store supplies secret values,
  such as passwords. An identity provider supplies identities and credentials,
  such as a sign-in token, for connecting to other systems.
- **Recovery, reset**: recovery resumes saved state after an interruption,
  without discarding it. A reset discards a component's own saved state and
  rebuilds it, because that state no longer matches its source or settings.
- **Recovery policy (Strict, AutoReset)**: what a persistent query does when its
  saved data cannot be used as it is. Strict stops and reports the problem.
  AutoReset resets the query from its starting state when that is safe.
- **At least once, exactly once**: delivery guarantees. At least once means a
  change is never lost but may arrive more than once. Exactly once means it
  arrives once.
- **Inspection**: Drasi's built-in view of a running application: its
  components, connections, status and what each component is waiting for.
- **Graph definition**: one settings document that describes an instance: its
  components, their connections, their stores and the instance's settings.
- **Parameter, reference**: a parameter is a named value that a definition
  leaves open, given for each run. A reference stands in a definition for a
  value from outside: an environment variable, a secret or a parameter.
- **Capability**: a general property that a component, a connection or a
  store provides or requires, such as "its saved data survives a restart"
  (persistence) or "it can give a new subscriber its current contents"
  (starting state).
- **Fingerprint**: a summary a plugin computes from a component's settings.
  There are two. The state fingerprint changes when a change to the settings
  makes the saved state wrong. The second fingerprint changes when the
  component must be built again, as a new copy with its new settings, although
  its saved state still fits.
- **Incarnation**: a number the graph gives each output of a component every
  time that output starts numbering its changes again.
- **Isolation group**: a named set of components that run together in a child
  instance, in a separate process.
- **Revision number, request ID**: an instance's settings carry a revision
  number that goes up with every change. A request ID is a name you give a
  request so that sending it again is safe: Drasi recognizes it and returns
  the first answer instead of acting twice.
- **Directive**: a one-time instruction sent with a request, such as "build a
  new copy of this component".
- **Configuration store, change history**: a configuration store keeps an
  instance's settings and the history of every accepted change to them.

## Building applications

### Queries can feed other queries and any other step

**Before:** A query could read only from sources. Its results came out in a
separate format that only reactions could read. To feed one query's results
into another query, you had to convert them or write your own source.

**Now:** A query's results come out as node changes, the same form that sources
use. Each result row is a node, and the values the query returns become its
properties. Adding, changing or removing a result is a change to that node. The
node's label is Result unless you choose another, such as RoomComfort. Two rows
with equal values can still be two separate results. A query can read from a
source, another query or any other continuous model.

**What this means for you:** Work out a figure once and reuse it. Queries that
build on it do not repeat its formula or the way it combines data.

**Example (Building Comfort tutorial):** calculate each room's comfort once,
then build on it:

```mermaid
flowchart LR
    S["Room, floor and building changes"] --> R["Room comfort"]
    R --> F["Floor averages"]
    F --> B["Building average"]
    R --> RA["Room alerts"]
    F --> FA["Floor alerts"]
    B --> BA["Building alerts"]
```

A dashboard can show all six outputs while a log shows only the alerts. A
corrected room score updates the floor and building averages, and a room that
becomes comfortable removes its alert. When one query reads another, it first
loads the other query's current results and then follows its changes; see
[Starting from existing data](#starting-from-existing-data). If you turn
bootstrap off for the query, it skips that first load and works only on the
changes that arrive after it connects.

### Steps that are not queries

**Before:** The Component Graph knew sources, queries, reactions, bootstrap
providers and identity providers. Middleware ran inside each query, so three
queries that needed the same cleanup each did it separately. Work that was
neither a query nor a reaction had no place.

**Now:** A query is one kind of continuous model, and a continuous model can
sit anywhere: between a source and several queries, or between a source and a
reaction with no query at all. Middleware still works inside a query, and it is
also available as a continuous model that many queries can share. Ready-made
continuous models include:

| Continuous model | What it does |
|---|---|
| Continuous Middleware | Runs the decode, map, parse, promote and relabel middleware steps once, for every subscriber; a second form also keeps the reshaped current state |
| Continuous View | Keeps a reshaped copy of its input and takes back outputs that stop matching |
| Continuous Policy | Checks each input against rules written in Rego, a language for policy rules, and keeps one decision for each input |
| Continuous Optimizer | Keeps the best answer to a planning problem you describe, such as which machine should run each job, up to date as inputs change |
| Continuous Geometry | Keeps a record for each pair of flat shapes that meet a rule you set, such as a cart's path crossing a barrier |
| Continuous Arithmetic | Adds to and multiplies a number in each change |
| Continuous Query | Runs Cypher and GQL queries, including queries your program declares in DrasiLib's own query settings |

Three more continuous models are built into DrasiLib and named by what they
do: the transaction model runs a straight line of steps as one transaction,
the middleware model runs middleware without a query, on its own or as one of
those steps, and the source time merge model puts the changes of several
sources in the order they happened. The Continuous Policy and the Continuous
Optimizer can also load their inputs' current contents at every start and give
a new subscriber their answer as its starting state.

A stateless middleware step looks at one change at a time, so it cannot take
back a row it sent earlier when a later change no longer matches. The
Continuous View remembers its output, so it can.

**What this means for you:** Cleanup, enrichment, rule checks and calculations
become reusable steps with their own logs, status and settings.

**Example (Stockroom):** the developer guide's Stockroom application keeps a
live list of products that need restocking. It adds an audit step between its
inventory source and its low-stock query. The step marks each change as checked
and passes it on; the query and its alerts do not change.

### One set of roles and names

**Before:** Plugins had short kind names, such as postgres or mock, which said
neither who published them nor what role they played.

**Now:**

- **Eight roles.** Every part plays one of the eight roles described in
  [Words used in this document](#words-used-in-this-document): five component
  roles and three resource roles. An identity provider is a resource, not a
  component.
- **Names that say what a kind is.** A kind's name has three parts: who
  publishes it, its role and its own name. The PostgreSQL change source, for
  example, is published by Drasi, plays the source role and is named for
  PostgreSQL changes. Drasi refuses a kind whose name does not have this form,
  or whose role part differs from the role it plays, when a plugin is defined,
  when a kind is registered and at the place in a definition that names it.
  An older short name is not accepted in place of a full one.
- **Plugin packages named for their role.** A plugin's package is named for
  the role and the name it supplies, such as the package of the PostgreSQL
  bootstrap provider. A package named for one role may supply kinds of that
  role only, and Drasi checks this whenever it reads the plugin. A plugin that
  supplies several roles carries no role in its name: the mock plugin supplies
  a source and a bootstrap provider. Each published plugin also has its own
  published name, separate from the kinds it supplies.
- **A query is a continuous model.** A Continuous Query is a continuous model
  marked as a query; there is no separate query role. DrasiLib adds, starts,
  stops, updates, inspects and removes a query with the same operations as
  every other continuous model, and a graph definition lists queries in its
  continuous models section. A query's logs and events report the continuous
  model role and its kind, and inspection shows which continuous models are
  queries. Any continuous model can report the measurements a query reports.
- **Every component reports its role and kind.** Events, logs, measurements
  and inspection report each component's role and the full name of its kind.
  A component that your program built itself reports no kind.
- **One resource role for saved state.** Drasi keeps the state it saves for
  components in state stores; see
  [State stores keep the state Drasi saves](#state-stores-keep-the-state-drasi-saves).

**What this means for you:** The same words mean the same thing in settings,
logs, measurements and messages, and a kind's name tells you what it does and
who publishes it. Write every kind by its full name.

### Changes say exactly what changed

**Before:** A source change could add, update or delete an element. An update
could add or overwrite properties, but a property left out kept its old value,
so there was no way to remove one property or to replace a whole element.
Adding an element that already existed counted it twice in totals.

**Now:** A source can set some properties, remove named ones, or replace the
whole element. Setting a property to an empty value, leaving it unchanged and
removing it are three different changes. Adding an element that already exists
replaces it, so replaying a product cannot raise a count from one to two.

**What this means for you:** When a product's seasonal note is removed in the
database, Drasi removes it too, and totals stay right when changes are sent
again.

### Queries say what they cannot answer

**Before:** The query engine accepted some query text that it could not run
and then ignored part of it. A query could contain SET or DELETE, which Drasi
never carried out. A MATCH after a WITH was never carried out, so its values
came back empty. A relation pattern that allowed a variable number of hops was
treated as a single hop.

Some answers were wrong:

- Comparing two pieces of text with less than or greater than always gave
  false, and swapping the two sides of a date or time comparison could change
  the answer.
- Asking whether two nodes, or two relations, were equal or not equal always
  gave false, even for the same node.
- An aggregate inside a larger expression, such as the year of the latest
  date, was not grouped, and a second aggregate there could crash the query.
- The smallest or largest value of a group became empty when a row without a
  value was added to the group. If reading the group's saved values failed,
  the query carried on as if they were not there, so its answer could
  silently go wrong.
- Counting the characters of a text, or taking part of it, counted a letter
  such as é as two characters.
- A length of time written with more than one digit after the decimal point
  was misread: 1.25 seconds became 3.5 seconds.
- A calculation that combines the items of a list into one value could not
  call any other function.
- A range of numbers with a negative step gave an empty list, and a
  whole-number result too large to hold could come out wrong.

Some unusual input crashed the query: the remainder of a whole number divided
by zero, a list position counted back past the start of the list, a part of a
text that runs past its end or that contains letters such as é, and a range
of numbers with a step of zero.

**Now:**

- A query only reads data. A query that tries to change data, with SET or
  DELETE, is refused with a message that names the clause. In a graph
  definition this happens when the definition is checked, before anything is
  saved.
- A MATCH after a WITH is refused, because Drasi matches patterns only in the
  part of a query before its first WITH.
- A relation pattern with a variable number of hops is refused with a clear
  "unsupported" error.
- Drasi finds these last two only when it builds the query, after the query's
  definition has been saved. The query is then reported failed, with the
  reason, and you correct its definition.
- Text is ordered, so less than and greater than work for text, and all four
  ordering comparisons agree with each other, including for dates and times.
- Two nodes, or two relations, are equal when they are the same element,
  whatever their properties.
- Taking part of an aggregate's result, such as the year of the latest date,
  works: the aggregate is grouped like any other. A total inside an expression
  that builds one list from another can still be wrong; see
  [Current limits](#current-limits).
- The smallest and largest value of a group keep their value when a row
  without a value is added, and a failed read of the group's saved values is
  reported as an error.
- Text functions count characters, so é counts as one. Taking part of a text
  that starts or runs past its end gives what is there, up to the end of the
  text, or an empty text; only a negative position or length is an error.
- A length of time keeps the digits after the decimal point, down to a
  billionth of a second.
- A calculation that combines the items of a list into one value can call any
  function the query can, and an aggregate inside it is an error.
- A range of numbers with a negative step counts down.
- Unusual input gives an error or an empty value instead of a crash. The
  remainder of a whole number divided by zero and a whole-number result too
  large to hold are errors, a list position counted back past the start of
  the list is empty, and a range of numbers with a step of zero is an error.

As before, queries do not support ORDER BY, LIMIT or SKIP, because a query
sends changes to its answer, not an ordered list.

**What this means for you:** A query that Drasi cannot answer as written is
refused before it runs, with the reason, instead of running and giving a
partial or wrong answer. Some of these refusals come only when the query is
built, so check that a new or changed query starts. The wrong answers listed
above are fixed, and unusual input gives an error instead of crashing the
query, so an answer you relied on may change.

### Connection points and data formats

**Before:** The connections were fixed: sources fed queries, and queries fed
reactions.

**Now:** A component can have several named ports for input and output, and one
output can feed many subscribers through separate pipes. A connection that names
only a component uses its only output, or the output it marks as its main one;
Drasi never guesses. One output cannot feed two input ports of the same
component. A component can offer more than one data format on a port, and its
settings can choose one of them. Drasi never converts between formats by
itself.

**What this means for you:** Connections are explicit, and one that cannot work
is refused instead of quietly receiving the wrong data.

### Combinations are checked before anything is stored

**Before:** A few checks ran when a component started: a persistent query
refused a source that could not send its changes again after a restart, and a
reaction that needed saved checkpoints refused storage kept in memory only.

**Now:** One set of rules decides whether a configuration can work. It uses a
small, fixed set of general **capabilities**, such as persistence (saved data
survives a restart), starting state (an output can give a new subscriber its
current contents), replay, exactly-once delivery, stable component IDs and the
two forms of storage a state store provides.

- **Each kind publishes four lists:** what every component of the kind
  provides, what one may provide depending on its settings, what every one
  requires, and what one may require. A component whose kind always requires
  something the instance cannot provide is refused where the definition names
  its kind.
- **Each configured component declares** what it provides and requires,
  from its settings, without building anything. The same declaration carries
  its fingerprints (see
  [Configuration changes are planned](#configuration-changes-are-planned-then-applied-at-a-safe-point)).
  A plugin that claims something outside its kind's lists is refused as
  faulty.
- **A plugin's own rules count too.** A plugin can refuse the settings of a
  component, a state store, a secret store or an identity provider by rules of
  its own. Drasi reports that refusal at the setting when the definition is
  checked, except for a value, such as a secret, that is known only when the
  component or store is built.
- **Requirements are asked of one provider each:** of the producer and the
  connection an input reads from, of the store a component is bound to, or of
  the instance as a whole (its configuration store, secret stores, identity
  providers and the program that hosts it).
- **The same check runs four times:** when a configuration is accepted (a
  seed, an applied, merged or previewed definition, or an edit), when the
  instance starts, when a component is built, and when a connection or store
  is bound.

When a configuration is accepted, the whole resulting configuration is
checked, so removing a store that another component needs is refused too. A
refusal names the place in the definition that asks for the missing
capability, such as the first input of the alerts reaction, and nothing is
stored. At a start, a problem that no component can fix (a missing temporary
folder, for example) refuses the start; a component that no longer matches is
not created and is reported failed, and the others start. Components your
program builds itself and hands to Drasi are checked when their connections
are bound.

**What this means for you:** A combination that cannot work is refused when
you ask for it, with a reason, instead of losing or repeating data later.
Nothing is refused unless a component, or a setting you wrote, asks for
something.

**Example:** a reaction that needs exactly-once delivery is connected to a query
kept in memory only. That query's results get new identities each time it
restarts, so the reaction could not tell a repeated result from a new one. Drasi
refuses the definition at that reaction's input. An at-least-once reaction on
the same query is accepted.

The same reaction is refused, even behind a persistent query, on a connection
that can drop changes, such as a broadcast connection or a queue that drops its
oldest changes when it is full: a dropped change could never be sent again.
Over an ordinary connection, a query or other continuous model that can send
its output again after a restart counts each change as delivered only once such
a reaction has handled it, so a crash cannot lose a change that was on its way.
The producer then goes only as fast as the reaction delivers.

### Stating the guarantees you need

**Before:** Nothing similar.

**Now:** A component can state the guarantees it needs, either for the life of
the program or across a program restart: accepted input is kept, it can be read
again, processing and progress are saved together, results are saved before
they are released, and effects at a destination are not repeated. When these
are written in a graph definition, Drasi refuses a definition whose
connections and stores cannot give them, at the place that falls short, and
checks what remains when the components are built. Drasi cannot yet check the
last of these guarantees along a path, so a definition that asks for it is
refused. Storage either survives a program
restart (persistence) or it does not; there are no finer grades.

The check looks at each connection, not only at the producer. A persistent
subscriber needs an input that can continue after a restart from where it
left off. A producer kept in memory only provides that when its connection is
a saved, lossless queue on persistent storage, so that combination is
accepted. A saved queue that keeps receipts, so that its producer can publish
again after a restart without repeating anything, needs a producer whose
output keeps its identity across restarts.

**What this means for you:** A missing guarantee is found before data is lost.
For example, a persistent query that reads a query kept in memory only, over
an ordinary connection, cannot continue after a restart from where it left
off, and Drasi refuses it.

### Independent work and control

**Before:** Each query ran on its own; other components were run by their
managers.

**Now:** Every component runs on its own, under Drasi's control, so a blocked
branch does not stop unrelated work. Branches still affect each other when they
share a producer or a shared limit on how much they can hold. Control requests,
such as stop, travel separately from data, so a busy component still receives
them. Each control link your program holds belongs to one copy of a component,
so a link to a replaced copy cannot control its replacement.

**What this means for you:** One stuck destination does not freeze unrelated
parts of the application, and you can still stop it.

### Order and timing

**Before:** A query took the change with the earliest time from all its
sources together, so a change could jump ahead of one that its own source had
sent earlier.

**Now:**

- A query keeps each producer's changes in the order they were sent, and
  chooses between producers by comparing only the next change from each.
- Components take changes in the order they arrive unless you ask them to
  compare times across inputs.
- Drasi keeps two facts apart: when an event happened, and which version of a
  result its producer sent. A newer version of a query's result can therefore
  correct an answer even when the event behind it happened earlier.
- The source time merge model puts changes in the order they happened and can
  wait for late events. You set how far behind an event may be, how long to
  wait and how much to hold. An event that arrives too late stops the step,
  goes to a separate output or is dropped and counted, as you choose. Its
  settings and storage can be saved and rebuilt like any other component.
- Every output's changes are numbered, and each numbering has an
  **incarnation**: a number the graph assigns when the numbering begins, the
  time in microseconds since 1970. The graph always assigns a higher
  incarnation than any earlier one recorded for that output, even when the
  computer's clock has gone back. Connections, saved queues and subscribers
  order a producer's changes by incarnation and then by number. A producer
  kept in memory only that restarts begins a new, higher incarnation, so a
  subscriber behind a saved queue continues past it instead of mistaking its
  new changes for old ones. A producer that keeps its output on persistent
  storage keeps its incarnation with that data.
- Destinations see the incarnation too. The HTTP reaction and the
  gRPC reaction send every delivery with an ID made of the component, its
  output, the incarnation and the number of the change, so a destination that
  removes repeated deliveries by ID never drops the changes of a producer that
  was deleted and added again.

**What this means for you:** Saved progress cannot skip an earlier change just
because two sources' clocks differ, and a sensor application can allow a short
delay for late readings. A change marked with an older time than the one Drasi
already holds for that element is ignored, and no merging step can know about
an event that has not arrived.

### Scheduled work outside queries

**Before:** Only queries could schedule work for later, for the time-based
conditions in their query text.

**Now:** A continuous model can also ask for work to happen later, and change
or cancel that request. The request is saved with the continuous model's
state, so after a restart the work still happens on time without another
incoming change. This needs persistent storage that saves all or nothing.

**What this means for you:** Delayed notifications and reminders can live in an
ordinary processing step. This does not make delivery to an outside system
exactly once.

## Starting from existing data

**Before:** A bootstrap provider ran inside the one source it belonged to, and
the Component Graph only recorded the link. Each query got existing data
through its subscription to its sources, and only sources could supply it.

**Now:** A bootstrap provider is a component with its own role and its own
bootstrap connections. These connections carry only existing data, never live
changes, and they appear in inspection like any other connection. Each
subscriber runs its own bootstrap session: it asks, the producer sends a start
marker and the records, then either a completion that says exactly which
changes the snapshot covers, or a failure with a reason. A source passes each
request on to its own bootstrap provider and completes it with the point in
its live changes where the snapshot ends.

```mermaid
sequenceDiagram
    participant P as Bootstrap provider
    participant S as Source
    participant Q as Query
    Q->>S: Ask for existing data
    S->>P: Ask for the same data
    P-->>S: Start, records, completion
    S-->>Q: Start and records
    S-->>Q: Completion with the switch-over point
    S-->>Q: Live changes after that point
```

This makes several things possible:

- **Late subscribers.** A query that subscribes while its source is running
  gets its own snapshot and switch-over point. Other subscribers keep receiving
  live changes, and the new query skips the live changes its snapshot already
  includes. A source can serve any number of subscribers independently. The
  exception is a source that pauses while it takes a new snapshot, as the
  SQLite source does; see below.
- **Catching up.** A persistent query that comes back after being stopped asks
  its source for the changes it missed. The source reads them from its own
  history, such as the database's change log, without delaying the other
  queries. If that history is gone, only the returning query takes a new
  snapshot or stops with an error, as its recovery policy says.
- **Queries as starting points.** Every query offers its current results as a
  snapshot, so another query can start from its answer.
- **Providers for one query, or for several.** A bootstrap provider can be
  connected directly to a query, and one provider can serve several queries.
- **Combined providers.** Several providers can supply one query, for example a
  PostgreSQL database snapshot and a snapshot fetched over the web. Each keeps
  its own progress and completion.
- **Checked pairs.** A source and a bootstrap provider that work as a pair,
  such as SQLite's, state how they cooperate, and Drasi checks the pair when it
  connects them.
- **Restarts.** A persistent query that finished its bootstrap resumes from the
  state it saved; it does not take a new snapshot. A query kept in memory only
  rebuilds from a new snapshot, including deletions made while it was stopped.
- **Live changes keep flowing.** Only a source that passes snapshots on and
  keeps its subscribers' saved progress holds back live changes, and only on
  its very first start, until its first snapshot completes. A stopped query
  never holds back its source or the other queries.

**What this means for you:** You can add or restart a query at any time without
stopping changes to other queries. When its snapshot marks a switch-over point,
no change is missed or repeated.

**Example (Stockroom):** if ten products are already listed as low on stock
when a low-stock-count query is added to read the low-stock query, the new query
starts with a count of ten and then follows later changes.

Two cases need care. Some snapshots carry no switch-over point at all, for
example one fetched over the web or read from a SQLite file. A change made
while such a snapshot is read can arrive twice, so keep writers quiet until the
load finishes. And a running SQLite source keeps its database file to itself,
so a late subscriber's snapshot pauses the source's live changes while it is
read, for up to the source's transaction time limit (30 seconds by default).

## Delivering results

### One way to handle delivery failures

**Before:** Each reaction had its own retry and error handling, and some had
none. Each reported failures in its own way.

**Now:** Every reaction follows the same rules when it fails to deliver a
change. The reaction says whether a failure is temporary or permanent, and
Drasi handles what happens next:

| Failure | What Drasi does | What you see |
|---|---|---|
| Temporary, or not stated | Tries the same change again. The first wait is a random time between 0.1 and 0.2 seconds; after each failure both limits double, until waits are between 15 and 30 seconds. If the destination asks for a longer wait, Drasi waits as asked, up to 10 minutes. There is no limit on attempts. Pausing or stopping the reaction ends the wait without marking the change delivered; when it resumes, it tries the same change again. | The reaction is still running, its health is Degraded, and its latest error is shown. Both clear once the change is delivered. |
| Permanent, with the stall choice (the default) | Stops at that change and delivers nothing after it. | The reaction has failed, with the destination's reason. |
| Permanent, with the skip choice | Logs the change, marks it handled without delivering it, and carries on. | A count of skipped changes. |

If a group of inputs fails permanently, Drasi retries each input on its own, so
only the input that cannot be delivered is stalled or skipped. One input can
hold several changes that arrived together; those are kept together. A
delivery reaction records a skip together with its progress, so a replay does
not send the skipped change again. A crash inside a reaction still fails it.

**What this means for you:** A destination outage heals by itself, without
losing or reordering changes. A change that can never be delivered either stops
delivery where you can see it, or is skipped and counted. Choose skip only when
losing that change is acceptable and someone watches the count.

**Example (Stockroom):** Stockroom sends low-stock alerts to a web address that
receives notifications. Stop the receiver, and the reaction shows Degraded
while it retries. Start the receiver again, and the waiting alert arrives in
order and the reaction returns to Healthy. If the receiver rejects an alert as
invalid, the reaction stops with the receiver's reason.

The HTTP reaction, which sends changes to a web address, follows these rules.
It makes one attempt for each request and leaves every retry to Drasi.
Connection failures, timeouts, server errors and answers that ask the sender to
try again later are temporary. When an overloaded or unavailable destination
says how long to wait, Drasi waits that long. Other rejections are permanent. A
setting chooses stall or skip.

### Health is separate from running

**Before:** A component had only a lifecycle state, such as Running or Error.

**Now:** A component also has a health: Healthy, Degraded, Unavailable or
Unknown. A reaction that is retrying is Running and Degraded.

**What this means for you:** Monitoring can tell a component that is working
through a problem from one that has stopped. Retries never give up on their
own, so decide when a long Degraded period counts as an incident.

### Slow subscribers are visible

**Before:** A subscriber that stopped reading, such as a stuck reaction, could
block a query. Stopping the query then waited five seconds and cut its work
off. A subscriber that fell behind in the faster broadcast mode, where all
subscribers share one stream of changes, missed changes, with only a warning in
the log.

**Now:** Each connection has its own limited holding area. By default a full
holding area slows the producer down, so nothing is lost. Control requests,
such as stop, travel separately from data, so a producer held up by a slow
subscriber still receives them, and a stop does not wait for a subscriber that
has stopped reading. A broadcast connection, which you choose for a live feed
that must keep moving, drops the oldest waiting change instead of slowing the
producer; the subscriber is then told how many changes it missed, either as an
error or, if you choose, as a logged and counted skip.

**What this means for you:** A stuck dashboard cannot stop a query from
stopping. A subscriber that must never miss a change uses an ordinary
connection or a shared saved queue, not a broadcast connection. A reaction
that needs each change exactly once is refused on a connection that can drop
changes; see
[Combinations are checked before anything is stored](#combinations-are-checked-before-anything-is-stored).

### Read the current results, then follow them

**Before:** A program could read a query's current results, but with no
position to continue from. Only reactions could read results with a position
and then replay saved results after it.

**Now:** Results leave Drasi only through reactions; there is no way to read a
query's results directly, except in tests, so a program reads them through a
reaction. An output can offer a snapshot of its current state and a combined
read-then-follow that fixes the boundary between the snapshot and the changes
after it. A reaction can ask for a snapshot input: at every start it reads its
inputs' current contents and then follows their changes from exactly that
point. The built-in reaction that hands changes to your own program can ask for
one too, when the graph definition declares it.

**What this means for you:** A viewer can show the current floor scores and keep
them up to date without losing a change made between the read and the follow.

### Reactions read any changes

**Before:** Reactions could read only query results, and a reaction's status
listed the queries it read.

**Now:** Every reaction, such as the HTTP reaction, the gRPC reaction (which
sends changes to other programs) and the SSE reaction (which sends live updates
to web browsers), accepts changes from sources, continuous models and queries
alike, and its status lists the components it reads as its inputs, whatever
their role. The HTTP reaction and the gRPC reaction each also have a delivery
form: a delivery reaction that takes inputs guaranteed to arrive only once and
whose deliveries the Host, the part of Drasi that runs plugins, records and
completes.

**What this means for you:** You can send a source's changes, or a continuous
model's output, straight to a destination without writing a query.

## Saving work and recovering after a stop

### State stores keep the state Drasi saves

**Before:** Queries kept their data in one store, chosen for each query or for
the whole server. Source, bootstrap provider and reaction plugins kept their
own values in a separate plugin store, and the HTTP source and the gRPC source
kept accepted input in a third store of their own.

**Now:**

- The state store is a resource role, and one store can hold the state of many
  components. A graph definition declares its state stores by name, and each
  component names the store it keeps its state in, with a default for the
  whole graph or for each role.
- The memory store always exists and needs no declaration; its data is lost
  when the program stops. The RocksDB store and the Garnet store are plugins,
  and a program can supply a store of its own.
- A store either keeps its saved data across a restart (it provides
  persistence) or it does not. A temporary store gets a private, empty folder
  that is removed at shutdown, so it never provides persistence.
- Every store provides both forms of storage that Drasi uses: indexed storage,
  for the structures a query keeps, and key-value storage, for the values a
  source or a reaction keeps by name. A component asks for the form it needs
  from its store, and Drasi refuses a store that lacks it where it is used.
- A source's saved record of accepted input, a reaction's record of finished
  deliveries and the saved queues between components live in a state store
  too, and the same checks apply to them.
- Some plugins also keep state in the outside systems they connect to, such as
  what a database keeps so that Drasi can read its change log, or the delivery
  progress that a database reaction keeps in its destination database.

**What this means for you:** You choose in one place where the state Drasi saves
lives, and Drasi tells you before anything runs when a component would keep
data that must survive a restart in a store that loses it.

### Separate promises for accepted, processed and delivered

"The queue accepted it", "the query saved it" and "the destination finished it"
are different promises. The Computation Graph has a ready-made building block
for each, so an application does not have to build its own.

| Boundary | Building block | Example |
|---|---|---|
| Accepting input | A source can save each input together with its request ID in a saved record of accepted input before confirming it. A full record never drops an accepted input: a submission waits for room until its deadline and is then refused, by the HTTP source with an answer that says when to try again, and by the gRPC source with an answer that says it is out of room. | A client loses the answer and sends the same request again; the input is not added twice. |
| Processing in a query | Query state, input progress and results are saved together. Saved results can be sent again without running the query again. | After a crash, a total resumes from its saved state and resends its unsent result. |
| Handing results to a queue | A receiving queue recognizes results it already accepted. Some queues can save as part of the producer's transaction. | Queue A accepted a batch but queue B did not. Recovery respects A's record of what it accepted instead of treating everything as new. |
| Finishing work at a destination | A delivery helper records each finished operation and resumes with the ones left. The Host uses it for a delivery reaction whose inputs are guaranteed to arrive only once; for inputs that may arrive more than once the Host keeps no record, and the reaction's saved place at its destination recognizes repeats. Local changes and the record of completion can be saved together. | A saved application view updates its row, its lookup list and its record of completion all or nothing. |
| Work kept in memory only | Continuous models and reactions can report what they finished without saving it. | A step reports its progress without promising that it survives a crash. |

The database reactions, which call saved routines in PostgreSQL, MySQL and
SQL Server, go one step further. Each can save a routine's work and its own
delivery progress together, in one transaction in the destination database, so
delivering a change again does not repeat work that was finished. This needs
inputs delivered exactly once and a routine that does not end the transaction
itself. In the Component Graph these reactions ran each routine with retries of
their own and kept no record of which ones had finished.

Apart from that, none of these makes every outside effect exactly once. If a
remote system carried out an action but its answer was lost, a local record
cannot show whether repeating the action is safe. Make destination writes safe
to repeat.

### Shared saved queues keep every subscriber's place

**Before:** Nothing similar for general use.

**Now:** A shared saved queue keeps one copy of each change and a separate
place for each subscriber. A subscriber that disconnects keeps its place, and
its backlog, until its connection is removed.

**What this means for you:** A fast subscriber cannot release changes that a
slow or restarting subscriber still needs. For example, if an alerts subscriber
has handled change 42 and an audit subscriber is at 39, the queue keeps changes
40 to 42 for the audit subscriber.

### Transactions that follow your work

**Before:** A query already saved its state and results together for each
change.

**Now:**

- A source can deliver one database transaction as one complete group. A stock
  transfer that takes 5 from one bin and adds 5 to another reaches the query as
  one group, so the query publishes the final totals, never a half-finished
  transfer.
- A straight line of continuous model steps can run as one transaction. Each
  step keeps its own separate state.
- A producer and its outgoing saved queues can save together, so a result cannot
  be saved by the producer but lost on its way to the queue.

**What this means for you:** You choose where all-or-nothing saving matters.
These are local boundaries, not one transaction across every query, database
and outside system. Two stores that share a name or a folder are not one
transaction.

### Persistent queries recover more safely

**Before:** When a persistent query started with a changed configuration,
DrasiLib cleared all of its saved state and rebuilt it, whatever its recovery
policy. It did the same when the saved record of the configuration could not be
read.

**Now:** Only a recognized problem with a query's own saved state can lead to an
automatic rebuild; storage errors and state owned by another component never do.
Under Strict, a changed configuration, an incomplete bootstrap, missing history
or inconsistent saved state stops the query and reports why. AutoReset, or an
explicit reset request, rebuilds the query from its starting state, and only
when the query has a way to load it.

**What this means for you:** A temporary storage problem cannot turn into an
empty application. A configuration change made through Drasi is planned from
the query's fingerprints, so a change that makes its saved state wrong
rebuilds it as part of the change (see
[Configuration changes are planned](#configuration-changes-are-planned-then-applied-at-a-safe-point)).

### How recovery is tested

Drasi's tests stop the program abruptly while accepted input is still waiting,
reopen the saved data in a new program, and check that every accepted input is
processed exactly once. In a recorded crash test of the Building Comfort
tutorial, 100,000 changes went through Drasi Server, with the gRPC source and
reaction, and the program was killed part-way. After the restart, one query
resumed at change 88,748 and replayed the remaining 11,252, and all of the
roughly 150,000 results arrived with nothing missing, repeated or out of order.
Such tests show specific setups working, not every combination of plugins,
storage and failures.

## Changing a running application

### Six lifecycle steps, each with a deadline

**Before:** Source and reaction plugins had a prepare step, which could not
report failure, plus start, stop, status and an optional clean-up step on
removal. There was no pause, and no step had a deadline or a way to cancel it.

**Now:** Every component goes through these steps:

| Step | Purpose |
|---|---|
| Prepare | Runs once before the first start. If it fails, the component is retired. |
| Start | Begins work. A failed start is followed by a stop. |
| Pause and resume | Hold work and continue it, without ending it. A component that cannot pause says so. |
| Stop | Ends work, either finishing what is in progress or abandoning it. The component can start again. |
| Retire | Releases the component for good, with a reason (shutdown, removal, replacement or failed preparation) and a choice to keep or erase its saved data. Removal always erases; a replacement erases only when a change resets a kind that cannot rebuild its own state; shutdown and failed preparation always keep. |

Each step gets a deadline and a way to cancel it. Plugins use shared pause
tools, so a finished pause means that nothing in the plugin is reading,
writing or sending. You can also hold selected components still: Drasi parks
them at a safe point, and they keep everything they own.

**What this means for you:** You can pause a component to change it, and a step
that runs past its time limit is reported instead of hanging unnoticed. A
plugin that never hands control back to the Host can still hold a step up; see
[Current limits](#current-limits).

### Drasi owns cleanup

**Before:** A query stop that timed out was still reported as Stopped, and a
cancelled stop could lose track of the query's work.

**Now:**

- A failed or interrupted stop or retirement keeps the component and its
  unfinished work, and a retry receives the same reason and choice.
- If whoever waits for a stop gives up, the stop still finishes, and a
  replacement cannot use a resource until the previous owner has cleaned up.
- Work that a component runs in the background reports its failures, and Drasi
  fails the component promptly, as a failure it can retry.
- A crash inside a lifecycle step sets that copy of the component aside; only
  a newly built copy can run again.

**What this means for you:** Cleanup problems stay visible until they are fixed.
If you stop a query and close the request that asked for it, the query is still
stopped and tracked.

### Configuration changes are planned, then applied at a safe point

**Before:** Updating a source, query or reaction replaced the running component
with a new copy.

**Now:** Every change to an instance, whether a whole definition, a merge or an
edit to one component, becomes one **configuration change**: the components it
adds, updates and removes, each update with its plan. A plan has a way to
apply the change and says what happens to the component's saved data:

| Way | How it is applied | Same copy? |
|---|---|---|
| In place | Pause, apply, resume | Yes |
| Restart | Stop, apply, start | Yes |
| Recreate | Stop, retire for replacement, build a new copy | No: a new copy with the same ID |

The plan follows from the component's **fingerprints**, which its plugin
computes from the settings when it declares the component. The plugin
decides which settings matter by marking each setting in its published
settings: changing a state setting makes the saved state wrong, changing a
setting that the second fingerprint covers means the component must be built
again though its state still fits, and a live setting can change while the
component runs:

| What changed | Plan | Can be lowered to |
|---|---|---|
| The state fingerprint: the saved state no longer fits (a query's text or inputs) | Recreate, and rebuild the data: **Rebootstrap** (rebuild from the inputs' current contents) when the plugin can rebuild its state and the component takes starting state, otherwise **Reset** | Nothing |
| Only the second fingerprint: the component must be built again with its new settings, but its state still fits | Recreate, keeping the data | Restart, when the running copy or its kind says it can |
| Neither | Recreate, keeping the data | Restart or In place, when the running copy or its kind says it can |

The running copy may only choose a cheaper way to apply the change; it never
changes what happens to the data. A kind with no fingerprints is treated
carefully: any change to its entry is a state change. The stores a component
is bound to count too, so moving a component to another store is a state
change.

**Stores, secret stores and identity providers are planned too.** A changed
state store is built again, and so is each running component that uses it. When
the change touches only settings that do not decide which data the store holds,
such as its memory budget or its sign-in details, those components keep their
data. A change to a setting that does decide it, such as where the store keeps
its data, is refused while components use the store, unless a directive in the
same request retires their data. A changed secret store or identity provider is
built again whatever changed, and so is every component that uses it, keeping
its data; the change is refused if one of those components cannot be rebuilt
that way.

A **Reset** erases the component's own state: its saved state and any outside
state its plugin keeps for it, such as a database object. It keeps what the
graph keeps for the component: its input and delivery progress, the numbering
of its output and its incarnation, a source's saved place in its outside
system's history, and its saved record of accepted input with the state saved
with that record.

**Rebuilds cascade.** When a component's data is rebuilt, the change plans its
subscribers too, down the graph and across isolation boundaries: a subscriber
that keeps state rebuilds it, one that takes starting state takes the new
contents, and one that takes changes only follows the rebuilt component from
the rebuild.

The accepted change is recorded in the instance's change history before
anything changes, so an update interrupted by a crash resumes as the same
operation. Drasi checks the plan again just before applying it and refuses a
change that now needs a bigger step. A change refused before it is applied
leaves the component as it was. A failure while restarting or replacing a
component can leave it stopped or failed instead of bringing back the old
copy, and a damaged copy is set aside. You can preview a change first: the
preview names the revision it was computed from. Send that revision with the
request to apply it, and Drasi refuses the request if the application has
changed since, so you preview again. One-time **directives** in a request can
build a new copy of named components, or restart them, even when nothing
changed, or allow the retirement of saved data that a change would remove.

**What this means for you:** Many changes apply without rebuilding the
component, a change that would leave saved state wrong rebuilds it instead of
silently keeping it, and an update interrupted by a crash resumes as the same
operation.

**Example:** updating a running query to keep more saved results applies in
place. Changing its recovery policy keeps its saved state. Changing its query
text or its inputs rebuilds its results, from its inputs' current contents
when it takes starting state and otherwise from empty, and the queries and
reactions that read it are planned in the same change.

### Removal is safe to retry

**Before:** Removing a source or a reaction cleaned up its saved data only when
the caller asked for it, so data could be left behind. A removal could not be
tied to the current settings, and a retry after a lost answer could not tell
whether the first attempt had worked.

**Now:** You can remove a component by its ID with two optional checks: an
expected revision number refuses the removal if the settings have changed, and a
request ID makes the request safe to repeat, returning the original answer even
after the component is gone. As before, a component that others read cannot be
removed on its own: remove or change its subscribers in the same change. A
component's data lives as long as the component: every deletion, whether a
removal request or an applied definition that leaves the component out, stops
the component and erases everything it holds. That includes its saved state,
progress, saved queues and delivery progress, and outside state its plugin
keeps for it, such as a database object. Stopping, pausing and shutting down
never delete saved data. A reset, AutoReset recovery, or an update that
rebuilds a component can clear that component's own saved state.

**A removed connection takes its unread changes.** If a change removes a
connection to a subscriber that stays but is not running, the changes that
subscriber has not read on that connection are erased with it. A preview lists
each such connection, so you can start the subscriber first if it must read
them.

**Data left behind is pruned.** Each persistent store keeps a record of the
owners this instance has stored data for. At every start, once the
configuration is known, Drasi lists what each store, and each plugin that keeps
outside state, holds for the instance. A background task then erases the data
of owners that no component has any more, for example after a crash part-way
through a removal. The RocksDB store and the Garnet store both list and erase
what they hold. A store your program supplies that cannot list what it holds,
or a store that cannot be read at that start, is reported, and nothing in it is
pruned. Data whose owner a store cannot tell is never pruned either. A saved
record with accepted input not yet handled, or delivery progress with
deliveries not yet confirmed, is never pruned: it is reported at every start
until an operator retires it.

**What this means for you:** Scripts and tools can retry a removal and know
exactly what happened, and removed components do not leave data behind.

### Names can change; IDs cannot

Each component has a permanent ID, which DrasiLib gives it, and a separate
name. You can rename a running component without affecting its connections or
progress. A connection made by name is tied to the component's ID when it is
made, so a later rename, or reuse of the old name, does not redirect it. Each
management action can find a component by its name or by its ID, and a name
that looks like an ID is still a name. An instance accepts IDs that you choose,
including those of components created elsewhere, only when it is created with
the setting that allows them.

Data on persistent storage is kept under the owning component's ID, so a
component must keep its ID across restarts to find its data again. A component
that owns such data, or outside state, requires **stable component IDs**, and
the instance provides them in one of three ways: a persistent configuration
store keeps every ID it allocated; the component's entry in the definition
writes its own ID; or **predictable component IDs** are turned on, as a setting
your program gives when it creates a DrasiLib instance, or for each Drasi
Server instance (off by default). A predictable ID is computed from the
instance ID, the component's name, its kind, its state fingerprint, the IDs of
its producers and the stores it is bound to. A component whose state
fingerprint is unchanged gets the same ID at the next start and finds its data
again. One whose state fingerprint changed is a new component: it rebuilds, the
components that read it get new IDs too, and the old data is pruned. With the
memory configuration store, no written ID and predictable IDs off, a component
that owns persistent data is refused.

## Running, managing and hosting

### One consistent view of the whole application

**Before:** Each manager handled its own type of component and reported status
changes separately; the Component Graph applied them a moment later. Programs
could change the Component Graph's record directly, and every instance got a
source that let queries watch Drasi's own components.

**Now:** Drasi publishes one consistent picture of the application: its
definitions, each component's state, the connections and the dependencies.
Status and lifecycle events come from that picture, so they always agree.
Programs get a view of it that can only be read, and asking about something
that is missing or cannot be read returns an error, not an empty answer. A
built-in topology source can publish that picture as data, so that a query can
watch the application's own structure; you add it where you want it, and it
never shows settings, secrets or failure messages.

### Components can wait for what they need

**Before:** Adding a query that named a missing source was refused, and a query
whose source was missing when it started failed. Adding a component waited
until it had started, and starting an instance stopped at the first source or
reaction that failed.

**Now:** A component that is declared but cannot run yet waits, and
inspection names what it is waiting for: a component, a storage resource, a
plugin for its kind, or a connection. When the missing part arrives, it
continues, without overriding an explicit stop. Through DrasiLib's programming
interface you can declare a query whose input names a component that does not
exist yet; it waits for that component. A graph definition describes the whole
instance at once, so every name in it must refer to something it declares (or,
in a merge, something the instance has), and a name that does not is refused
at that place. An invalid definition, or a processing error, is still a
failure, not a wait.

Accepted, built and ready are separate facts. Adding a component returns once
it is declared, not once it is running, so wait for it to report that it has
started. Starting an instance can report that some components failed while
others already run; stop the instance before trying again.

**Example (Building Comfort):** through the programming interface, declare the
floor query before the room query exists. Inspection shows that the floor query
is waiting for the room query, and adding the room query lets it continue.

### Time limits for whole operations

**Before:** Starting or stopping the whole application had no time limit.

**Now:** By default, starting an instance may take 10 minutes, and stopping or
shutting it down 1 minute. Each component's start may take 5 minutes, building
a component 5 seconds, creating a shared resource 30 seconds, and each owner's
cleanup 5 seconds. You can change all six in the instance settings of a graph
definition, and in your program when it creates the instance. When a limit runs
out, the unfinished work stays tracked: a failed stop leaves the unfinished
components for a retry, and shutdown reports separately whether cleanup
finished and whether errors remain.

**What this means for you:** A start or stop that runs past its limit is
reported instead of waiting forever, and a timeout never hides unfinished
cleanup. A plugin that never hands control back to the Host can still hold
an operation up.

### One graph definition per instance

**Before:** DrasiLib's saved configuration covered only queries. A separate
snapshot also recorded the settings of sources and reactions, but your program
had to supply the plugins and recreate those components itself.

**Now:**

- **One definition per instance.** A graph definition is one settings document
  that describes an instance completely: its components in one section for
  each role, their inputs and connections, their state stores, secret stores
  and identity providers, parameters, defaults and instance settings.
  Your program can seed a new instance from one, given as a value, as text or
  as a file, together with the values of its parameters for this run.
  Parameter values are never stored.
- **Values from outside.** A setting can be a reference to an environment
  variable, a secret, a parameter or the definition's own folder. Drasi
  resolves references again at every start, apply and preview, so a changed
  value takes effect at the next start, and it never stores a secret's value.
  A setting that a plugin marks as secret takes only a reference to a secret or
  an environment variable; a value typed into it is refused. A selected
  environment or parameter reference can be made permanent, as a recorded
  change; a secret never can.
- **Components written in code.** A program can also add components in code,
  each written as an ordinary definition entry. Drasi checks them when it
  creates the instance, together with everything else in the definition: an
  unknown kind, a kind of another role, an input that names no component and a
  name already in use are all refused. For a few kinds so far, a Rust program
  can use a settings type generated from the kind's published settings, so a
  misspelt setting or a wrong value is caught when the program is built.
- **Apply, merge, preview and export.** A definition is checked against the
  plugins registered in the process before anything is stored. A running
  instance can apply a whole definition (what it leaves out is removed), merge
  one (only additions and updates), or preview either without changing
  anything; each request can carry directives. An export writes the stored
  configuration back as a definition in a standard form, keeping every
  structural setting the author wrote, such as an input's choice to take
  starting state, even when it equals the default. References to secrets,
  environment variables and parameters stay references. An export that cannot
  write part of the configuration as a definition refuses and lists each part,
  instead of leaving it out. A password typed into a setting that the plugin
  does not mark as secret is stored and exported as written, so keep exports
  private.
- **One history of changes.** Every accepted request that changes the
  configuration, or carries a directive, becomes one recorded configuration
  change, with the revision it produces and the request that made it. Applying
  unchanged settings without a directive adds nothing to the history and keeps
  the revision. Your program can read the changes after a revision, and a
  built-in source can publish each change into the graph, so a query can follow
  the instance's own configuration.
- **Configuration stores.** The configuration and its change history live in a
  configuration store. The default store keeps them in memory, so the
  definition seeds every start. The redb store keeps them on disk, encrypted
  with a key your program supplies and can change. With it, the definition
  seeds only a new instance; later starts use the stored configuration, and
  every component must be one that Drasi can build again from it, so a
  component your program built itself is refused. A configuration store keeps
  settings only; it never deletes or rewinds processed data.
- **Built from definitions.** Drasi creates components from the stored
  configuration, using the plugin or code registered for each kind. A
  component that fails to build stays visible, so you can fix it and retry.
  The configuration and the record of the request that changed it are saved
  before anything is built, so a component that fails to build does not erase
  the definition you asked for. A source or a reaction that your program
  created and handed to Drasi directly cannot be updated in place: remove it
  and add the replacement.
- **Safe to retry.** Requests can carry an expected revision number and a
  request ID, so a repeated request is not applied twice and an edit based on
  out-of-date settings is refused.
- **Shared resources have owners.** Storage, bootstrap providers and saved
  queues are declared with their owners and the order in which they depend on
  each other, and cleanup follows that order. Two components share a resource
  only when they are given the same owner, not because they use the same name
  or folder.

**What this means for you:** A restart, or a new copy of the application,
rebuilds exactly what was accepted. After losing an answer, repeat the same
request and check whether it was accepted, rather than sending a new one because
a component is not running yet: accepted, built and ready are separate facts.

### Isolation groups and separate processes

**Before:** Nothing similar.

**Now:** A component in a graph definition can name an **isolation group**.
All components of one group run together in a child DrasiLib instance, in its
own process, run by an isolation host such as Drasi's instance host program; a
component without a group runs in the parent. The definition stays one
document:

- The parent checks the whole definition, assigns every name and ID, and
  records one configuration change. It sends each child only that child's
  share; a child keeps no configuration of its own.
- Where a subscriber and its producer run in different instances, Drasi
  generates a bridge pair, a bridge reaction beside the producer and a bridge
  source beside the subscriber, and connects them. Bridges are never written
  in the definition and never exported.
- A subscriber in another process still starts from its producer's current
  contents and then follows its changes, and a rebuild of the producer plans
  the subscribers in the child in the same change.
- Moving a component into, out of or between groups deletes it and creates it
  again in the other instance, with a new ID and none of its old data.
- When a child process stops unexpectedly, its components are reported failed
  in the parent, and the host starts the child again, waiting a little longer
  after each failure, and sends its share again. Changes that were on their way
  across are lost, and the subscribers that start again begin from their
  producer's contents as they are then. A connection that would need a saved
  queue across the boundary is refused.

A host can also add components of its own to an instance, for a feature it
provides. These **host-owned components** carry their owner, use names that
begin with the owner's own name, and are left out of the author's
definition, its exports and its changes. Drasi Server's live views, which its
web interface and its Visual Studio Code extension show, are one: an
SSE reaction that the Server adds and changes itself.

Bridges are part of Drasi itself, not plugins: Drasi Server and Drasi's
instance host program include them, and a program of your own registers them
before it uses isolation groups or bridges. Bridge sources and reactions can
also be written by hand to join instances in different programs or on different
machines, over encrypted connections where both sides prove who they are, and
with saved delivery where you choose it.

**What this means for you:** You can move a heavy or crash-prone part of an
application into its own process by naming a group, without rewriting the
definition. A separate process is not a security barrier, and it does not
save anything on its own.

### Drasi Server

**Before:** Drasi Server managed sources, queries and reactions listed in its
settings file, with short kind names and server-wide storage settings, and
could save changes back to that file. By default it listened on every network
address of its machine and let web pages from any other address use its
management interface.

**Now:** Drasi Server runs the same Computation Graph:

- It runs only the instances its settings list, and with none listed it starts
  with none. Each instance is a graph definition, written inline in the
  Server's settings or in its own file, with the parameter values, temporary
  folder, configuration store and predictable-ID setting of its run. The
  earlier top-level lists of sources, queries and reactions, and the
  server-wide storage settings, are refused.
- For each instance it can read, preview and apply the whole definition, list
  the configuration changes and copy the instance. It shows whether the
  instance runs, its revision, whether it has caught up with its
  configuration, and the status of each component and resource. It can add,
  replace, change and remove one component at a time; each such edit merges
  one entry into the definition and is a recorded configuration change. It
  can start and stop sources, continuous models and reactions.
- An optional configuration store for each instance keeps its accepted
  definitions encrypted, and every change can carry a request ID and an
  expected revision number.
- With its write-back setting on, which is the default, it writes each
  instance's current definition back to its settings or definition file after
  every change made through the Server.
- It listens only on its own machine unless its settings name another address.
  Its management interface has no sign-in, so open it to other machines only
  where that is safe. Web pages served from other addresses cannot use the
  management interface unless the settings list those addresses; remote and
  container setups may need these settings.
- All six time limits are instance settings in the definition.
- Live views let its web interface and its Visual Studio Code extension show a
  component's current output and its changes, through a reaction the Server
  owns.
- It can send measurements and the record of each change's path to monitoring
  tools; see [Monitoring and diagnosis](#monitoring-and-diagnosis).

## Plugins

**Before:** Separately built plugins could supply sources, reactions, bootstrap
providers, secret stores and identity providers. Each plugin ran its work on
its own private set of helpers, outside Drasi's control. A plugin published a
description of its settings, but nothing checked it. Sources and reactions
had written checklists for their authors, but there were no shared tests that
a plugin could run.

**Now:**

- **One plugin model.** The plugins written for the Component Graph are
  retired: their code is kept for reference only, is not built and cannot be
  loaded, and there is no compatibility layer that runs them. Use the current
  plugin for each system, built from the same Drasi sources as the program
  that loads it.
- **Every role.** Plugins can supply sources, continuous models, reactions,
  services, bootstrap providers, state stores, secret stores and identity
  providers. A state store plugin is built into the program; every other
  plugin can be built in or loaded from a separate file. Plugins can use
  Drasi's data formats without including its query engine (the query plugin
  and the state store plugins do include it). No plugin depends on DrasiLib,
  not even in its own tests; a test that needs a whole running application
  belongs in Drasi's own test suites, and Drasi's checks enforce this for the
  plugins it ships.
- **The Host runs the plugin's components.** A plugin's components work,
  pause and stop when Drasi says, under the same lifecycle rules as every
  other component, and the Host carries out each step. The plugin still
  manages its own network connections and timers.
- **Queries need the query plugin.** Queries run on the query plugin. A
  DrasiLib application that has queries registers it, together with its other
  plugins or on its own; an application without queries does not need it.
  Drasi Server registers every plugin it has loaded. Without the query plugin
  a query is refused: in a definition because its kind is not registered, and
  in DrasiLib's own query settings with an error that says a query
  implementation must be registered. Drasi never quietly picks another
  implementation.
- **Checked when it loads.** Each plugin carries a compatibility version. Until
  that version reaches 1.0, its first two numbers must match Drasi's, and the
  Host checks this before it uses the plugin. The Host refuses, at load time, a
  plugin that is incomplete, damaged, built for a different version or system,
  or that asks for a feature the Host does not offer. It never falls back to
  loading it some other way.
- **Named for its role.** A plugin's package is named for the role and the
  name it supplies, and Drasi refuses a kind of another role in it; see
  [One set of roles and names](#one-set-of-roles-and-names).
- **Services stated once.** A kind states once which services of the Host
  its components use, such as saved progress or snapshot reads, and receives
  only those: an optional service only when the definition provides what it
  needs, such as an identity provider for fresh credentials. Drasi refuses a
  plugin whose statements contradict each other, or whose statements and code
  disagree either way: a service or feature it states without the code for
  it, or code for one it does not state. What the plugin provides as a whole
  is checked before Drasi uses the plugin, and what each component provides
  is checked when the component is built; a component that fails the check is
  not created.
- **Settings described and named alike.** Every kind, whatever its role,
  describes each setting it accepts, and every setting name follows one
  style: words run together, each after the first starting with a capital
  letter. A plugin that breaks either rule is refused before Drasi uses it.
- **Declared, not discovered.** Each kind publishes its four capability lists,
  and the plugin answers one call that declares a configured component from its
  settings, without building it: what it provides and requires, its relations
  to other components, and its fingerprints. Drasi uses that declaration for
  the checks in
  [Combinations are checked before anything is stored](#combinations-are-checked-before-anything-is-stored)
  and for planning changes.
- **Standard tests.** Every kind of plugin has shared standard tests: sources,
  reactions, continuous models, services, bootstrap providers, on their own or
  paired with a source, state stores, secret stores and identity providers.
  Each set checks what its role must do. Depending on the role, that includes
  starting, stopping, pausing and restarting, a cancelled start, every way a
  component can be retired, including a replacement that erases its saved data,
  a repeated erase, settings that survive saving, and updates; a reaction's
  retried and batched deliveries; a bootstrap provider's snapshots and, for a
  paired one, its hand-over to its source; and a state store keeping each
  owner's data apart, reopening, and erasing one owner. Shared checks also test
  what any kind declares. The tests do not build delivery reactions, and for a
  continuous model that keeps its state through Drasi they check only what it
  declares; Drasi's own tests cover how such a model runs. The source and
  reaction tests can check a plugin built into the program or one loaded from a
  separate file; the others check a plugin built into the program.
- **Fresh credentials.** A component can receive fresh credentials from an
  identity provider at every start, instead of keeping the ones it was built
  with.
- A loaded plugin stays loaded until the program ends.

**What this means for you:** Plugins can ship on their own schedule, and an
incompatible plugin fails clearly when it loads, not while it runs. For example,
you can ship a cleanup plugin on its own, load it into Drasi Server, and connect
its output to several queries.

Ready-made plugins include:

- **Sources:** for PostgreSQL, MySQL, SQL Server and SQLite databases, several
  of them in more than one form, for example one that sends single changes and
  one that sends whole database transactions; the HTTP source and the
  gRPC source, which receive changes from other programs; an OpenTelemetry
  source for monitoring data; and counter and mock sources.
- **Bootstrap providers:** for the same four databases, both on their own and
  paired with their source, and for data fetched from a web address.
- **Reactions:** the HTTP reaction and the gRPC reaction, each also in a
  delivery form; the SSE reaction for live browser updates; and reactions for
  logs, captured test output, timing measurements, and saved database routines
  in PostgreSQL, MySQL and SQL Server.
- **Continuous models:** those listed in
  [Steps that are not queries](#steps-that-are-not-queries).
- **State stores:** RocksDB and Garnet, besides the built-in memory store.
- **Secret stores and identity providers:** a secret store that reads a file,
  and an identity provider for tests.

Bridges are not on this list because they are part of Drasi itself; see
[Isolation groups and separate processes](#isolation-groups-and-separate-processes).

Systems that had only a retired plugin have no plugin yet. They include the
Kafka, Kubernetes, Oracle, Neo4j and Dataverse sources and bootstrap providers,
several reactions such as those for Azure Storage, AWS SQS, RabbitMQ and Loki,
the keyring and Azure Key Vault secret stores, and the AWS and Azure identity
providers. The [remaining-work list](computation-graph-remaining-work.md#cw-44)
lists them all.

## Monitoring and diagnosis

**Before:** Components sent lifecycle events, with a history. Sources, queries
and reactions had their own logs. Counters for query results, reaction
checkpoints and recovery were kept in memory, and an optional timing tool
measured the time between stages. Nothing was sent to outside monitoring
tools.

**Now:**

- **Measurements and path records.** Drasi records measurements, and a record of
  the path each change took, in the format of OpenTelemetry, a common standard
  for monitoring data. It records each step: publishing from a source,
  processing in a continuous model or query, handling in a reaction, bootstrap,
  lifecycle steps and control requests. The levels are off (the default),
  basic, debug and persistence. Your program chooses where the data goes, and
  Drasi Server can send it to monitoring tools.
- **A path record that travels with each change.** When a change arrives with a
  standard path record from an outside system, that record continues through
  continuous models and queries, including plugins, to the reaction that
  handles the change. It is never saved with the data, so changes replayed
  after a restart start a new record.
- **Logs for every component.** Continuous models, reactions, services and
  bootstrap providers have their own logs too, and plugin logs keep their
  original times and say which part of the plugin wrote them. Your program can
  combine Drasi's logs with its own logging. A logging setup that conflicts
  with your program's is reported as an error, not ignored.
- **Role and kind on everything.** Measurements, logs and events name each
  component's role and kind; see
  [One set of roles and names](#one-set-of-roles-and-names).
- **Query progress.** Each query reports how far it has processed its input and
  how far it has produced output. Reading this is cheap, and Drasi Server can
  send it to monitoring tools.
- **Queue measurements.** Queues report how full they are, their highest level,
  how often adding to them had to wait, and how many changes they dropped.
- **Health and history.** Each component has a health value, and inspection
  keeps the last 256 published pictures of the application, so a monitor can
  see a failure that was followed by cleanup instead of missing it between two
  reads.
- **Detailed errors.** Errors keep their original causes, and failures from
  several components during one cleanup are kept together.

**What this means for you:** An operator can follow one change from its source
to its destination and can tell "no output" from "no progress".

**Example (Building Comfort):** a temperature change leaves a room inside the
comfortable range. The alert query produces no new result, but its progress
through its input still moves forward, so monitoring can tell it from a stuck
query. Query progress does not show that a destination finished its work.

## What changes when you move from the Component Graph

Work through this list when you move an application. Each step links to the
section that explains it.

1. **Start from fresh saved data.** Nothing the Component Graph saved is read:
   its saved query state, positions and results, and its settings files, are
   not reused, and there is no migration tool. Persistent components rebuild
   their state from their sources at their first start.
2. **Replace your plugins** with the current plugin for each system, and check
   that every system you need has one. See [Plugins](#plugins).
3. **Write every kind by its full name.** Short kind names are refused. See
   [One set of roles and names](#one-set-of-roles-and-names).
4. **Declare your state stores** and say which one each component uses, or rely
   on the default. The separate settings for query storage, plugin state and
   saved input are gone. See
   [State stores keep the state Drasi saves](#state-stores-keep-the-state-drasi-saves).
5. **Register the query plugin** in an application that has queries. See
   [Plugins](#plugins).
6. **Rewrite DrasiLib's own query settings.** List a query's inputs instead of
   its sources, with each input's component and, if needed, its output port;
   the old list of sources and its source fields are refused. Give every query
   a name. Remove the settings for the holding area used during bootstrap,
   which the query's input queue size covers, and for how a query sent results
   to its subscribers; both are refused. A query names its state store. Its old
   time limit for reading results while it loads its data no longer applies,
   because results are read through reactions.
7. **Check your queries for clauses Drasi refuses, and for answers the fixes
   change,** such as the length of a text with letters like é, or two nodes
   compared as equal. See
   [Queries say what they cannot answer](#queries-say-what-they-cannot-answer).
8. **Read results through reactions.** See
   [Read the current results, then follow them](#read-the-current-results-then-follow-them).
9. **Manage queries as continuous models,** and expect a component your program
   built itself to report no kind. See
   [One set of roles and names](#one-set-of-roles-and-names).
10. **Find components by ID or by name, and give components with saved data
    stable IDs.** With the memory configuration store, a component that keeps
    data on persistent storage needs an ID written in the definition or
    predictable component IDs. See
    [Names can change; IDs cannot](#names-can-change-ids-cannot).
11. **Update sources and reactions through definitions.** See
    [One graph definition per instance](#one-graph-definition-per-instance).
12. **Wait for readiness, and stop an instance before you retry a failed
    start.** See
    [Components can wait for what they need](#components-can-wait-for-what-they-need).
13. **Expect planned rebuilds and stricter recovery.** A persistent query never
    wipes saved state that no longer matches; under Strict it stops and says
    why. See
    [Configuration changes are planned](#configuration-changes-are-planned-then-applied-at-a-safe-point)
    and [Persistent queries recover more safely](#persistent-queries-recover-more-safely).
14. **Use the read-only view of the application, and add the topology source
    where a query should watch it.** See
    [One consistent view of the whole application](#one-consistent-view-of-the-whole-application).
15. **Rewrite Drasi Server's settings and check its network settings.** See
    [Drasi Server](#drasi-server).
16. **Turn on monitoring.** Measurements and path records are off until you
    choose a level. See [Monitoring and diagnosis](#monitoring-and-diagnosis).

## Problems the Computation Graph fixes

The sections above describe many fixes together with the behavior they
changed: ordering across sources ([Order and timing](#order-and-timing)),
repeated additions ([Changes say exactly what changed](#changes-say-exactly-what-changed)),
wiped query state ([Persistent queries recover more safely](#persistent-queries-recover-more-safely)),
stops reported as finished ([Drasi owns cleanup](#drasi-owns-cleanup)), stuck
and lagging subscribers ([Slow subscribers are visible](#slow-subscribers-are-visible)),
ignored query clauses, wrong answers and crashes in queries
([Queries say what they cannot answer](#queries-say-what-they-cannot-answer))
and delivery failures
([One way to handle delivery failures](#one-way-to-handle-delivery-failures)).
The Computation Graph also fixes these defects:

| In the Component Graph | Now |
|---|---|
| An older change could overwrite a newer one or bring back a deleted element. | Older changes are ignored and deletions are remembered, also across restarts with persistent storage. |
| A change that gave a node and a relation the same identity could crash the query. | The change is refused before anything is changed. |
| A failed instance stop still marked the instance stopped, so it could not be retried, and shutdown reported success despite failures. | Unfinished components stay available for a retry, and each component's error is reported. |
| An unreadable live change from a plugin was skipped, and later changes carried on. | Drasi reports the error instead of counting the lost change as processed. |
| After a restart, the HTTP source and the gRPC source could release saved input that a slower query still needed. | A saved record of accepted input keeps it until every subscriber has passed it. |
| A query that returned a whole node sent reactions a block of internal text. | Reactions receive the node's properties and details. |
| A query can join nodes from different sources that share a property value, such as a vehicle and its driver by number plate. When a node lost that property, its joined results stayed. | The node leaves the join and its joined results are removed, whether a change removes the property or replaces the node without it, in the memory, RocksDB and Garnet stores alike. |
| A signature copied from another plugin passed the signature check on downloaded plugins, so a plugin could seem to come from a publisher you trust. | A signature counts only when it was made for that exact plugin. |

Other known failures remain; see [Current limits](#current-limits).

## Current limits

Each open item below links its entry in the [remaining-work list][remaining],
which holds the details.

**Changes that can be missed, repeated or wrong**

- **Changes missed without an error after a re-read** ([CW-121][cw-121],
  [CW-122][cw-122], [CW-123][cw-123]). A subscriber of a producer that catches
  it up by reading its own stream again, such as a SQLite source that does not
  coordinate its snapshot, can miss changes in some stop, restart and
  replacement cases. Producers that catch up from their own history, such as
  the PostgreSQL, MySQL and SQL Server sources, are not affected.
- **Unfinished deliveries after a restart** ([CW-170][cw-170]). In a test of a
  delivery reaction reading through a saved queue, an operation that was not
  finished when the program stopped was written to its destination twice, once
  even without a restart. The cause is still being investigated. Over an
  ordinary connection, Drasi waits until each delivery is handled before
  counting it delivered, which covers this case; the example that found it has
  not been run again.
- **Some failures are handled the wrong way** ([CW-190][cw-190]). A reaction
  failure that a plugin marks as permanent in the general way, rather than as a
  failed delivery, is retried forever, and a temporary failure of a bootstrap
  provider fails its subscriber for good.
- **Some query expressions give wrong answers** ([CW-181][cw-181],
  [CW-12][cw-12]). A few expressions give a wrong result without an error, such
  as an aggregate inside a list that is built from another list, or a
  comparison of the same moment written in two time zones. Four reports of
  wrong grouped results, one of them a crash at restart, are still being
  checked.

**Saving and recovery**

- **Recovery is a choice, not a default.** Saving and recovering depend on the
  storage and plugins you choose. Test the combination you use; one working
  setup does not prove another.
- **No transaction across the whole application.** Separate queries and outside
  systems do not save together. Data connections cannot form a loop: results fed
  back in must go through a source, and stopping such an application finishes
  only a limited amount of that returning work.
- **Query chains after an abrupt stop** ([CW-109][cw-109], [CW-111][cw-111]).
  Resuming a persistent query that started from another query's results has
  no crash test yet, and longer chains of queries are tested only in part.
- **Starting state through some steps and into reactions**
  ([CW-110][cw-110]). Some steps cannot pass starting state on: the Continuous
  Arithmetic cannot, and the Continuous Middleware passes on its input's
  current contents only when it has no map step, while its stateful form keeps
  those contents itself. A reaction gets its starting state only through a
  snapshot input, not as changes.
- **Snapshots without a switch-over point, and SQLite's pause**
  ([SQ-32][sq-32]). A snapshot read from a SQLite file or fetched over the web
  does not mark where live changes begin, and a late subscriber's snapshot of
  a running SQLite source pauses its live changes; see
  [Starting from existing data](#starting-from-existing-data).
- **Scheduled work in mixed applications** ([CW-82][cw-82]). Scheduled work in a
  query and in another continuous model has been tested separately, but not
  together in one persistent application.

**Checks and reports that come late**

- **Not every requirement is checked when a definition is accepted**
  ([CW-106][cw-106]). A persistent query that starts from the results of a
  query kept in memory only is accepted, and fails only when it loads them.
- **Problems reported late at start** ([CW-150][cw-150], [CW-141][cw-141]). A
  source that refuses to start has been reported to show only as its
  subscriber's activation timeout, five minutes later, and an incompatible
  connection found at start can be reported without its cause.
- **Label choices on query inputs** ([CW-114][cw-114]) are refused only when
  the query is built, so a management request can succeed for a query that can
  never start.
- **Retrying reactions at start and shutdown** ([CW-115][cw-115]) are reported
  as failures although they recover.
- **Rule codes in messages** ([CW-147][cw-147]). Some refusals end with a short
  rule code in square brackets that no document explains yet.

**Changing a running application**

- **Rebuilds and resets** ([CW-92][cw-92], [CW-140][cw-140], [CW-144][cw-144],
  [CW-145][cw-145], [CW-151][cw-151]). A subscriber that takes changes only,
  such as a reaction that writes to an outside system, is not sent the
  difference when the component it reads is rebuilt, so the outside system can
  keep rows the rebuilt component no longer has. A reset that erases a source's
  outside state, such as what a database keeps so that Drasi can read its
  change log, keeps the saved position that pointed into it, and a reset of a
  component whose build has not finished erases nothing. Rebuilding data safely
  while other components depend on it is not yet covered for every chain, and
  rebuilds have been tested end to end only with test components, not through
  real plugins.
- **Changing an identity provider is untested** ([CW-184][cw-184]). A changed
  identity provider is planned like any other resource, but no test changes one
  yet.
- **A secret's value is not in the fingerprints** ([CW-165][cw-165]). A
  component whose secret changes behind the same reference is not rebuilt for
  it.
- **New inputs for a running component** ([CW-94][cw-94]). A component that
  connects its own inputs, such as the SSE reaction, cannot have its inputs
  changed in place; the change needs a directive that builds a new copy of it.
- **Plugin upgrades** ([CW-95][cw-95]). A component is tied to the exact build
  of the plugin that created it. A new build cannot take over existing
  components; remove them and add them again, which discards their state.
- **Isolation groups** ([CW-142][cw-142], [CW-75][cw-75]). A component
  recreated inside a running child instance stops sending changes. The
  isolation host runs only on Unix-like systems and is not a security barrier.
- **Bootstrap providers and services cannot be started or stopped on their
  own** ([CW-146][cw-146]); Drasi Server refuses such requests.
- **Batches of components built in code** ([CW-116][cw-116]). A DrasiLib batch
  cannot add a bootstrap provider that your program built; Drasi must create
  the provider from its definition. A reaction your program adds in a batch
  cannot ask for a snapshot input.
- **A query reads one output of each producer** ([CW-162][cw-162]). A query
  cannot read two outputs of the same producer, such as a merged stream and
  its late changes; it refuses the second input.

**Plugins and connectors**

- **Not every system has a plugin yet** ([CW-44][cw-44], [CW-118][cw-118]).
  The systems that had only a retired plugin, listed under [Plugins](#plugins),
  have none yet.
- **Standard plugin tests** ([Source X-02][source-x-02], [CW-186][cw-186],
  [CW-187][cw-187]). Every plugin that ships with Drasi runs its role's
  standard tests for each of its kinds except the delivery reactions, which the
  tests do not build. Only a few run them loaded from a separate file, and a
  loaded run gives the plugin none of Drasi's services. For a continuous model
  that keeps its state through Drasi, the tests check only what it declares,
  and they do not yet check every promise a plugin makes about its data, such
  as catching a subscriber up; see [Plugins](#plugins).
- **SQL Server** ([MS-30][ms-30]). The SQL Server source has not been
  tested against a real SQL Server.
- **Matching builds** ([CW-73][cw-73]). The plugin compatibility version is
  not final yet, so build Drasi and its plugins from the same sources.
  Packages for this version are not published yet.
- **Code in the same process.** Plugin code that never lets the Host check on
  it cannot always be stopped safely inside the same program, and a loaded
  plugin cannot be unloaded.

**Size, scale and readiness**

- **Very large single results** ([CW-76][cw-76]). The query plugin can
  process an item up to 64 megabytes, but cannot read back a single result
  record larger than 16 megabytes.
- **Whole-node results** ([CW-108][cw-108]). The fix that returns a whole
  node's properties still needs its full test run and a check through Drasi
  Server.
- **Waiting for each delivery** ([CW-192][cw-192]). A query or other continuous
  model that feeds a reaction needing each change exactly once, over an
  ordinary connection, waits for the reaction to handle each change before the
  next, so it goes only as fast as the reaction. How much that costs has not
  been measured yet.
- **Stopping very large graphs** ([CW-107][cw-107]). Stopping thousands of
  components at once can miss each component's 5-second cleanup limit; raise
  the limit if that happens.
- **Deep or large input** ([NET-10][net-10], [NET-11][net-11],
  [CW-19][cw-19], [CW-29][cw-29]). The HTTP source and the gRPC source limit
  message size but not, for every format, how deeply data is nested, so very
  deeply nested data can stop the program. They have no single limit on the
  memory held by waiting requests, and some saved queues and results have no
  limit on the memory they use.
- **Dependencies with security advisories** ([CW-66][cw-66]). Drasi still uses
  a few pieces of outside software with published security warnings, in ways
  the warnings do not affect, with safeguards where needed.
- **Programming interfaces are not final** ([CW-69][cw-69]). DrasiLib's
  programming interface still exposes more than it should and may change before
  a stable release.
- **No general speed or production-readiness claim.** Sharing a calculation
  removes repeated work in that application; it does not promise a level of
  speed. Each plugin also has its own open items, listed in the
  [remaining-work list][remaining].

## Where to learn more

- [Developer guide][developer]: the book for building with DrasiLib. It builds
  the Stockroom application step by step, including
  [composing a processing pipeline][dg-compose],
  [the component lifecycle][dg-lifecycle],
  [monitoring and diagnosis][dg-observe],
  [connecting outside systems][dg-connect],
  [saving query state][dg-durable],
  [loading existing data][dg-bootstrap],
  [saving and replaying results][dg-replay],
  [finishing work at destinations][dg-complete],
  [transactions][dg-transactions],
  [saving and restoring an application][dg-save],
  [changing a running application][dg-change],
  [separate processes][dg-isolate],
  and writing plugins of every role, from
  [a source plugin][dg-source] to
  [testing, packaging and publishing a plugin][dg-publish].
- Reference pages: the [graph definition format][ref-definition],
  [capabilities and the checks they drive][ref-capabilities],
  [errors and refusals][ref-errors], [settings][ref-settings],
  [the plugin catalogue][ref-plugins], [the plugin interface][ref-interface],
  [data formats, ports and pipes][ref-ports], [saved queues][ref-queues],
  [merging sources by time][ref-merge], [the transaction model][ref-transaction],
  [monitoring names][ref-monitoring], and the [words Drasi uses][glossary] and
  [how its names are formed][identifiers].
- [Maintainers guide][maintainers]: how the Computation Graph is built, with a
  [map from the Component Graph design][mg-map],
  [component descriptions and connection checks][mg-descriptions],
  [reaction delivery failures][mg-reactions],
  [how chained persistent queries resume][mg-chain],
  [recovery boundaries][mg-recovery],
  [graph definitions and changes][mg-definitions],
  [plugin hosting][mg-plugins] and
  [inspecting a running system][mg-inspection].
- [Remaining-work list][remaining]: every open item, with its evidence.

[old-core]: https://github.com/drasi-project/drasi-core/tree/261b8d40d35ce203a7f4aaae0028956d76a8def4
[remaining]: computation-graph-remaining-work.md
[developer]: developer-guide/README.md
[maintainers]: computation-graph-maintainers-guide.md
[glossary]: ../../docs/glossary.md
[identifiers]: ../../docs/identifiers.md
[dg-compose]: developer-guide/README.md#5-compose-a-processing-pipeline
[dg-lifecycle]: developer-guide/README.md#7-own-the-runtime-lifecycle
[dg-observe]: developer-guide/README.md#8-observe-and-diagnose-the-application
[dg-connect]: developer-guide/README.md#9-connect-external-systems
[dg-durable]: developer-guide/README.md#10-make-query-state-durable
[dg-bootstrap]: developer-guide/README.md#11-join-snapshots-to-live-input
[dg-replay]: developer-guide/README.md#12-retain-input-and-replay-output
[dg-complete]: developer-guide/README.md#13-complete-business-work
[dg-transactions]: developer-guide/README.md#14-preserve-transactions
[dg-save]: developer-guide/README.md#17-save-and-restore-an-application
[dg-change]: developer-guide/README.md#18-change-a-running-application
[dg-isolate]: developer-guide/README.md#19-package-and-isolate-extensions
[dg-source]: developer-guide/README.md#20-write-a-source-plugin
[dg-publish]: developer-guide/README.md#25-test-package-sign-and-publish-a-plugin
[ref-definition]: ../../docs/reference/graph-definition.md
[ref-capabilities]: ../../docs/reference/capabilities.md
[ref-errors]: ../../docs/reference/errors.md
[ref-settings]: ../../docs/reference/settings.md
[ref-plugins]: ../../docs/reference/plugins.md
[ref-interface]: ../../docs/reference/plugin-interface.md
[ref-ports]: ../../docs/reference/schemas-ports-pipes.md
[ref-queues]: ../../docs/reference/pipe-qos.md
[ref-merge]: ../../docs/reference/time-merge.md
[ref-transaction]: ../../docs/reference/transaction-model.md
[ref-monitoring]: ../../docs/reference/telemetry.md
[mg-map]: computation-graph-maintainers-guide.md#appendix-map-from-the-component-graph-design
[mg-descriptions]: computation-graph-maintainers-guide.md#component-descriptions-and-connection-checks
[mg-reactions]: computation-graph-maintainers-guide.md#reaction-delivery-failures
[mg-chain]: computation-graph-maintainers-guide.md#chained-persistent-queries
[mg-recovery]: computation-graph-maintainers-guide.md#recovery-is-a-chain-of-completion-boundaries
[mg-definitions]: computation-graph-maintainers-guide.md#live-changes-and-persisted-desired-state
[mg-plugins]: computation-graph-maintainers-guide.md#plugin-hosting-without-a-second-executor
[mg-inspection]: computation-graph-maintainers-guide.md#inspection-and-diagnosing-a-running-system
[cw-12]: computation-graph-remaining-work.md#cw-12
[cw-19]: computation-graph-remaining-work.md#cw-19
[cw-29]: computation-graph-remaining-work.md#cw-29
[cw-44]: computation-graph-remaining-work.md#cw-44
[cw-66]: computation-graph-remaining-work.md#cw-66
[cw-69]: computation-graph-remaining-work.md#cw-69
[cw-73]: computation-graph-remaining-work.md#cw-73
[cw-75]: computation-graph-remaining-work.md#cw-75
[cw-76]: computation-graph-remaining-work.md#cw-76
[cw-82]: computation-graph-remaining-work.md#cw-82
[cw-92]: computation-graph-remaining-work.md#cw-92
[cw-94]: computation-graph-remaining-work.md#cw-94
[cw-95]: computation-graph-remaining-work.md#cw-95
[cw-106]: computation-graph-remaining-work.md#cw-106
[cw-107]: computation-graph-remaining-work.md#cw-107
[cw-108]: computation-graph-remaining-work.md#cw-108
[cw-109]: computation-graph-remaining-work.md#cw-109
[cw-110]: computation-graph-remaining-work.md#cw-110
[cw-111]: computation-graph-remaining-work.md#cw-111
[cw-114]: computation-graph-remaining-work.md#cw-114
[cw-115]: computation-graph-remaining-work.md#cw-115
[cw-116]: computation-graph-remaining-work.md#cw-116
[cw-118]: computation-graph-remaining-work.md#cw-118
[cw-121]: computation-graph-remaining-work.md#cw-121
[cw-122]: computation-graph-remaining-work.md#cw-122
[cw-123]: computation-graph-remaining-work.md#cw-123
[cw-140]: computation-graph-remaining-work.md#cw-140
[cw-141]: computation-graph-remaining-work.md#cw-141
[cw-142]: computation-graph-remaining-work.md#cw-142
[cw-144]: computation-graph-remaining-work.md#cw-144
[cw-145]: computation-graph-remaining-work.md#cw-145
[cw-146]: computation-graph-remaining-work.md#cw-146
[cw-147]: computation-graph-remaining-work.md#cw-147
[cw-150]: computation-graph-remaining-work.md#cw-150
[cw-151]: computation-graph-remaining-work.md#cw-151
[cw-162]: computation-graph-remaining-work.md#cw-162
[cw-165]: computation-graph-remaining-work.md#cw-165
[cw-170]: computation-graph-remaining-work.md#cw-170
[cw-181]: computation-graph-remaining-work.md#cw-181
[cw-184]: computation-graph-remaining-work.md#cw-184
[cw-186]: computation-graph-remaining-work.md#cw-186
[cw-187]: computation-graph-remaining-work.md#cw-187
[cw-190]: computation-graph-remaining-work.md#cw-190
[cw-192]: computation-graph-remaining-work.md#cw-192
[ms-30]: computation-graph-remaining-work.md#ms-30
[net-10]: computation-graph-remaining-work.md#net-10
[net-11]: computation-graph-remaining-work.md#net-11
[source-x-02]: computation-graph-remaining-work.md#source-x-02
[sq-32]: computation-graph-remaining-work.md#sq-32
