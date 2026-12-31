# DrasiLib as a unit: the rules

This page says what a host can expect from DrasiLib when it treats DrasiLib
as one box. A host is Drasi Server, Agent Activator or a program of its
own. Two models hold these rules, `../drasilib_unit.qnt` and
`../unit_change.qnt`, and the owner of the design accepted both on
29 December 2026.

Claude wrote the page on 20 December 2026 as a draft for the owner. The same
day the owner answered six questions, A to F, agreed with every rule that
was marked as Claude's suggestion, and added rule 51: those are rules 33 to
51, and the numbers of the earlier rules did not change. On 29 December 2026
the owner answered the questions that the tests of the models raised: the
new rules are 58 to 61, and the owner's words are lines 92, 94, 95, 96 and
99 of `decisions.md`.

The example is the usual one: the source `orders` feeds the query
`big-orders`, which feeds the reaction `email`. `big-orders` keeps its data
in the store `disk`.

Each rule has a mark:

- **Today**: the code did this on 20 December 2026. Claude read it in the
  code or in its rules file, and did not run a test for each one.
- **Decided**: the owner decided this, in the API review or in the messages
  of 20 December.
- **New**: the code did not do this on 20 December 2026, and no model that
  was accepted then said it.

## 1. The instance

1. **New.** A graph exists only inside one DrasiLib instance, and it lives
   as long as that instance. Nothing else builds or runs a graph. (The
   owner decided in the API review that the stand-alone graph is not a public
   API. This rule goes one step further: the graph is never run a second
   time.)
2. **Today.** An instance is built, then started and stopped any number of
   times, then shut down. A shut-down instance cannot start again.
3. **Today.** Building an instance accepts its first definition and builds
   the components. Starting it starts the components that are to run.
   Stopping it stops every component and keeps the built objects. Shutting
   it down stops and disposes every component and closes the stores.
4. **Today.** A start that leaves a component failed returns an error that
   names each failed component. The other components run. A component that
   waits for another part is not an error.
5. **Today.** With a store that keeps the configuration on disk, a new
   process builds the instance again from that store. A change that was
   accepted and not finished is finished after the restart.

## 2. A change

6. **Decided.** Every change of the graph arrives as a definition: the
   whole graph, or a part of it with entries to add, update and remove.
   Start, stop and retry of one component are operations. They are not
   changes, they get no revision, and they are not stored. After a failed
   creation a start is refused, and the retry is the request. An operation
   that asks for what is already so is answered with success and changes
   nothing. (2026-12-31)
7. **Today.** DrasiLib checks a definition before it stores anything. A
   definition with a fault is refused whole, with every fault and its place.
   Nothing is stored and no revision is used.
8. **Decided.** A definition is refused only for a fault that its own
   entries decide. It is never refused because another component is absent
   or not ready: that component is accepted and waits.
9. **Today.** An accepted definition is stored in one step, together with a
   new revision number and a journal entry. The journal entry is the
   difference from the configuration before it. Journal entries are never
   changed.
10. **Today.** The difference is worked out record by record. The stored
    configuration is a set of records: the instance, each store or
    provider, each component and each connection. A record is added, updated or removed. A
    component is known by its ID, not its name, so a new name with the same
    ID is only a rename.
11. **Today.** The same request sent twice is accepted once. A definition
    that changes nothing gets no new revision. A request can name the
    revision that it expects, and it is refused when the configuration has
    moved on.
12. **Today, decided.** A preview does all of this and stores nothing. It
    returns the change and what a removal would throw away. The owner
    decided that it also says what would wait.

## 3. Carrying out a change

13. **Today.** For each record that changed, the graph makes a plan. A new
    component is built. A removed component is stopped and disposed, and its
    data is erased. An updated component takes the update in one of three
    ways: in place while it is paused, with a restart, or as a new object.
14. **Today.** A change can reach components that it does not name. When
    `big-orders` must rebuild its data, a component after it that keeps
    data built from `big-orders` is rebuilt too. The preview lists them.
15. **Today.** The graph carries out the plan in the order that the data
    needs: producers are built before their subscribers, and subscribers
    stop before their producers.
16. **Decided.** While the graph has a step that it can take by itself, the
    instance is Changing. After that it is Settled. Settled does not mean
    that all is well: the list of what needs fixing says what is not.
17. **Decided.** A component that cannot reach the accepted configuration
    is in error. This includes a component that refuses an update. It shows
    a failed state with the cause, and the rest of the graph goes on. (Rule
    50 is the one case where the component keeps running.) A component at
    rest, Stopped or Blocked, goes to Failed directly, with no hook. The
    object that did not take the update still has the old configuration, so
    the graph does not start it again. The way out is a new definition for
    that component, a replacement, or a removal. The failed update does not
    hold back the next definition.

## 4. Best effort, or all-or-nothing

18. **Decided.** Each request says which of the two it is.
19. **Today, decided.** Best effort: the change is carried out one component
    at a time. A component that cannot get there is left waiting, failed or
    stopped, with its cause. Nothing is put back. This is the only way that
    the code has today.
20. **New, decided.** All-or-nothing: the changes of the request are one
    bundle. The graph prepares as much as it can first, and then applies the
    bundle. If any part fails, DrasiLib puts the previous configuration back
    by itself.
21. **New, decided.** The promise is about the configuration only. The
    previous configuration is put back. The components are not promised to
    be as they were: a component can end failed or stopped, because data and
    outside systems have moved on. A change that `email` has already sent is
    not taken back. A component that could not be built before the change is
    as it was: its creation is still failed, and a retry is the way out.
    (2026-12-31)
22. **New, agreed.** Putting the configuration back is a new revision
    with its own journal entry, which says that it reverses the entry before
    it. The journal then shows both. Journal entries cannot be changed
    today, and other components may already have read the first entry.
23. **New, agreed.** "Prepare" means every step that can fail and
    that does not touch a running component: the checks of rule 7, the
    build of each new object as a staged object (rule 35), and a question
    to each running object about whether it can take its update.
33. **Decided (the owner's answer to A).** Only a failure puts the configuration
    back. A wait does not: the change stays, and the component that waits
    starts when the part that it waits for arrives. The caller may also give
    a time limit. If the graph has not finished the change when the limit
    passes, the configuration goes back.
34. **Decided (the owner's answer to B).** The graph carries out the removals of
    the bundle last, after every other step has succeeded. Once the removals
    begin, the change is not put back, because erased data cannot be put
    back.

52. **Decided (2026-12-20).** Every all-or-nothing change has a time
    limit. If the caller gives none, DrasiLib uses a default. The host can
    also withdraw an open change: the previous configuration goes back when
    it asks. So an all-or-nothing change that waits always has an end.
53. **Decided (2026-12-20).** While an all-or-nothing change is open,
    DrasiLib refuses every other definition and says that a change is in
    progress. A request that withdraws the open change is accepted.
54. **Decided (2026-12-20).** In an all-or-nothing change DrasiLib keeps the
    object that a switch replaced, stopped, until the whole change is
    applied. If the change goes back, DrasiLib switches back to that same
    object. This replaces rule 42 for an all-or-nothing change: the old
    object is disposed when the change ends, not after its own switch.
55. **Decided (2026-12-20).** After a component has the settings of an
    all-or-nothing change, any failure of that component before the change
    ends puts the change back. A component that was already Failed before
    DrasiLib began to apply the change does not fail it: it stays Failed,
    in the list of what needs fixing. An old object whose `stop` keeps
    failing does fail the change, because the switch cannot take place.
56. **Decided (2026-12-20).** A new process that finds an unfinished
    all-or-nothing change in the store puts it back, if its removals had
    not begun. If they had begun, the new instance finishes it. For a
    best-effort change rule 5 stands: the new instance finishes it.
57. **Decided (2026-12-20).** A component that an all-or-nothing change adds
    gets its node at once. The node holds the prepared object as its staged
    object and is Pending, with the reason "waits for its change". The
    object is not started before the change is applied. If the change goes
    back, the node is removed.
58. **Decided (2026-12-29).** The preparation of an all-or-nothing change
    is isolated from the running graph. Nothing of the change reaches the
    graph before DrasiLib applies it. A component that is in the graph and
    is not built yet is a part of the running graph: while the change is
    prepared, the graph builds it from the settings from before the change.
    It gets the settings of the change with the other components, when
    DrasiLib applies the change. So in rule 55 a component that fails with
    its old settings, at any time before DrasiLib applies the change, was
    "already Failed".
59. **Decided (2026-12-29).** Rule 33 is about an object that cannot be
    built because a part is absent. A component that is built, and that
    waits because its producer is not in the graph, does not keep a change
    open: the change has ended as applied, the component is Blocked, and it
    waits like any component whose producer is absent.
60. **Decided (2026-12-29).** Rule 54 holds for a damaged object too. The
    object that a switch replaced is kept, also when a failure had damaged
    it. If the change goes back, the damaged object is the object of the
    component again, and the component is Failed as it was before the
    change. It goes there directly from Stopped or Blocked, with no hook.
    The object is never started again: a start request replaces
    it, as before the change.
61. **Decided (2026-12-29).** A component has a standard method through
    which it is asked what gets lost by a planned change. If the component
    answers that it can keep its data, it keeps its data: its new object
    goes on from where the old object stopped. If it cannot, it begins
    again, with a new epoch. The answer holds for the whole change, so a
    put-back follows it too. DrasiLib has the method today as the
    assessment of an update (`assess`; the answers are Preserve,
    Rebootstrap and Reset).

All-or-nothing may come in a later version. The model will hold it from the
start, so that nothing built before then blocks it.

## 5. The active object and the staged object

The code builds one object at a time today: it stops and disposes the old
object, and then it builds the new one. The component design that the owner
accepted before says the same. Rules 35 to 38 change that.

35. **Decided (the owner's answer to C).** A node of the graph can hold two objects
    of one component: the active object and a staged object. They are not
    peers. The graph never runs both, and it never makes the staged object
    live beside the active one.
36. **Decided.** The staged object is the place where the graph builds the
    new object when an update needs one. It is built and configured. It is
    not started, it has no connections, and it takes no data.
37. **Decided.** The node has one step that changes over, the switch: stop
    the active object, make the staged object the active one, and start it.
38. **Decided.** All of this is inside the graph. A host sees one component
    with one state, and no call of DrasiLib names a staged object.
39. **New, agreed.** The state of the component is the state of the
    active object. A staged object does not change it.
40. **New, agreed.** The staged object does not open the data of the
    component before the switch. Until then the active object holds it, as
    `big-orders` holds its data in `disk`. The model will check that two
    objects of one component never hold its data at the same time.
41. **New, agreed.** If the new object fails after the switch has
    stopped the old one, an all-or-nothing change puts the configuration
    back (rule 20), and a best-effort change leaves the component failed
    with the cause (rule 17). Rule 50 covers a build that fails before the
    switch.
42. **New, agreed.** After a switch that succeeds, the graph disposes
    the old object. The data of the component stays, as it does today when
    an object is replaced.
43. **New, agreed.** The graph uses the staged object for
    every update that needs a new object, in a best-effort change too, and
    not only in an all-or-nothing change.

51. **New, decided.** A staged object is not persisted, and an export of
    the definition does not hold it. Staging is only a convenient place on
    the node to keep an object while it is created and prepared, so that
    the graph needs no other structure for it.
50. **New, decided (the owner's answer to F).** In a best-effort change, when the
    staged object cannot be built, the active object keeps running with its
    old settings. The component is on the list of what needs fixing, with
    the cause. The accepted configuration stays accepted. A host can read
    that the component runs, but not with the accepted settings. This is
    only for a new object that cannot be built. A running object that
    refuses its own update stays an error of that component (rule 17).

## 6. Snapshots, export, and going back by hand

24. **Today.** A host can store the current configuration under a name, as
    a snapshot. Any number of snapshots can exist, and both kinds of
    configuration store keep them (in memory and on disk). A snapshot holds
    configuration only, never data. It cannot be changed. A host can list
    the snapshots, read one and delete one.
25. **Today, decided.** A host can apply any snapshot again at any point.
    It is an ordinary change of the whole graph: checked, accepted with a
    new revision, and carried out.
26. **Today, decided.** A host can export the current configuration as a
    definition at any point. The export holds no secret values. Another
    instance that is built from it gets the same components.
27. **New, agreed.** A host can also export a snapshot as a
    definition without applying it first. Today an export reads only the
    current configuration.
28. **New.** Applying a snapshot is a request like any other, so it also
    says whether it is best effort or all-or-nothing (rule 18).

## 7. Objects that the program supplies

29. **Today.** Most components are built by DrasiLib from an entry, through
    the plugin of the entry's kind. DrasiLib can build such a component
    again at any time.
30. **Decided.** A program can also hand DrasiLib an object that it built
    itself. This goes through the same request path as a definition.
31. **Today.** DrasiLib cannot build a supplied object again, and an
    instance that holds one cannot be exported. Today an instance that keeps
    its configuration on disk refuses a supplied object. Rule 47 changes
    that.
44. **Decided.** The program hands the object over configured and not
    started. From then on the graph controls its lifecycle, as for every
    other component: the graph initializes it, starts it, stops it and
    disposes it. The program does not make these calls itself. (Today the
    graph already makes these calls on a supplied object. Nothing can check
    from outside that the program left the object unstarted, so this is a
    rule for the program.)
45. **Decided.** DrasiLib cannot create a supplied object again from
    configuration. So an instance that holds one does not persist its
    configuration. This holds for the whole instance and not only for that
    component: one supplied object is enough, because its connections to
    the other components cannot be kept either.
46. **Decided (the owner's answer to D).** What is not kept is the configuration.
    Components can still keep data in a store on disk, and a connection can
    still keep changes on disk, as today.
47. **New, decided (the owner's answer to E).** An instance that keeps its
    configuration on disk accepts a supplied object. From that point it
    stops keeping its configuration. Every later change, whether it is
    another supplied object or a change from a definition, changes only the
    configuration that the instance holds in memory.
48. **New, decided.** The store on disk keeps the configuration as it was
    just before the object was handed over. When the instance is disposed
    and a new one is built from the store, it starts from that point.
49. **New, agreed.** These follow from rules 47 and 48:
    - Keeping does not start again in the same instance, also when the
      supplied object is removed later.
    - A host can read that the instance no longer keeps its configuration,
      and which revision is the last one on disk.
    - The journal entries and the snapshots that are made after that point
      are in memory only.
    - A component that a later change adds can still keep data on disk
      (rule 46). The stored configuration does not have that component.
      The next instance that is built from the store erases that data, as
      DrasiLib erases the data of a removed component today.

## 8. What a host reads

32. **Decided.** The revision, Changing or Settled, and the list of what
    needs fixing. The state of each component, with its failure. A stream of
    these as they change.

## What goes away if rule 1 stands

**Decided (2026-12-20).** Nothing is cut now. A test may still build a graph
directly to test behaviour. No time goes to tests of scenarios that have no
purpose for a real host, such as a graph that is run a second time.

These exist only because tests run the graph without DrasiLib:

- A graph whose loop ends and runs again with the same objects.
- A graph that is taken down by itself while a build is under way, and the
  states that this shows.
- Several take-down attempts on a bare graph after a stop that timed out.

## Questions

All six questions are answered. The owner's answers are rules 33 to 38 (A, B, C),
rule 46 (D), rules 47 and 48 (E) and rule 50 (F).

The six questions that the model raised are answered too (2026-12-20): they
are rules 52 to 57.

The questions that the tests of the models raised are answered
(2026-12-29): they are rules 58 to 61.
