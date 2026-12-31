# Review of `lib/spec/overhaul/call-sites.md`

How this was done: I read the page, the two rules pages, `decisions.md`, `plan.md`, `choices.md`, the accepted API page, the reference of the graph definition, and parts of the code of the query, the two HTTP plugins, the Postgres source, the plugin SDK and the ABI. I ran no build, no test and no model check. Every statement about "compiles" is from reading. Line counts of skeletons are counts of the skeleton. Estimates are marked as estimates.

"Line N" means a line of Part 1 of `decisions.md`. "Rule N" is a rule of the unit page. "Fix N" points at the list in section 8.

The short verdict: the shape is right (one contract, settings struct, `run` and `step`, one `push`, state through the step). Ten points must change before code follows. Four of them are in the contract itself: when `run` ends, who gives the position of a present state, what an unmarked setting means, and what `ports` can see.

## 1. The page against the rules

### 1.1 Section by section

| Page | Statement | Rule | Result |
|---|---|---|---|
| 1 | Work methods take `&self`; state goes into the state | C6 "all as one transaction" | Agrees. "The compiler now says so" (choice 3) is too strong: a field with a lock inside can still change. |
| 1.1 | The graph drops `run` when the switch goes off | F1 "Plumbing and flow are separate"; F3 "refused with the reason"; line 12 "the error back to the source explains why. Then it is down to the source what to do." | **Against.** A dropped `run` gets no error and decides nothing. Fix 1. |
| 1.1 | `push` never waits for a reader; a logged push returns when stored | S3, L3, L6 | Agrees. |
| 1.1 | `.keep` is stored with the push, both or neither | C6, L1 | Agrees. |
| 1.2 | At most one record for each OUT port in a step | C6 "zero or one record to each OUT port" | Agrees for a step. A source has one push for one port, so a cause that touches two ports is not one step. Fix 12. |
| 1.2 | The filter drops deletes | none | The text says that an order never changes. A newcomer will copy the code, not the text. Use an example that handles a delete. |
| 1.3 | `Ok(())` is delivered; an error undoes the step and the graph retries | C6, P8 | Agrees. A reply 400 becomes retryable through `?`; retries cannot help it. |
| 1.3 | `record.id()` is the same when the record comes again | C9, A6, M1 | True inside one epoch only. After a complete restart, or a restart of a memory graph, the epoch is new and so is the id. The page must say so. |
| 1.4 | The provider's data has no transform | B3 "it is not transformed" | Agrees. But a record of a provider has no IN port. Fix 6. |
| 1.4 | A bad number goes through `?` | P8 | Becomes retryable. A bad line is permanent. The page's own example shows the trap. |
| 1.5 | "The graph fixes the position" | B4 "It gives the position in the sender's buffer that matches the state": "it" is the sender's side | Right for state in the component's own store. **Wrong for state in an outside system.** Fix 2. |
| 1.6 | `would_lose`, `size`, `resize`, `readers` | S7, S8, S9 | Agrees. |
| 1.7 | A due notice comes through a port | C10, lines 47, 52, 53 | Agrees. |
| 1.8 | Six hooks; the graph sets the state | P3, requirement 11 | Agrees. |
| 1.9 | No mark: new object, data kept | G6 "In every other case a new object in a graph that logs nothing begins again"; rule 61 "If it cannot, it begins again" | **Against.** Silence is counted as "I can keep it". The code of today also does the opposite: `ChangeClass` in `components/contracts/src/component/fingerprint.rs` says "An unmarked field counts as `state`". Fix 3. |
| 1.9 | `loses(&self, new)` | G6 "Before a planned change the component is asked"; line 96; rule 23 "a question to each running object about whether it can take its update" | Sees settings only, not the old ones by name, not inputs or transforms, and has no "no". Fix 4. |
| 2 | The kit runs the real graph | requirement 1 | Agrees. |
| 3.1 | `on_change` stands under "supply an object of the program's own" | rules 30, 45, 47; L5 | If it is an object, a logged graph refuses it and persistence ends. The accepted API page makes it an entry plus code. Fix 7. |
| 3.1 | `update_component("big-orders", .. setting("min", 200.0))` | none | `big-orders` is a query in the example above it. A query has no `min`. |
| 3.1 | `set_flow` | F2, G3, A13, LG5 | Agrees. It must say that the switch is stored: A13 "After a restart of the process each switch is as the user left it". Rule 6 says that operations "are not stored". The two rules pages do not agree in words. See 1.3. |
| 3.1 | `withdraw` answers `()` | rule 22 "Putting the configuration back is a new revision" | The host does not get the new revision. The accepted page returns it. |
| 4.2 | Memory or logged for the whole graph | M1, L1 | Agrees. |
| 4.3 | Three ways to start | B1, B2, B3 | Agrees. |
| 4.4 | Buffer, transforms and schema on a port | C2, C3, C4, K2 | Agrees. A schema has no form in code. |
| 4.5 | `shop.orders` | C1 | Ambiguous, see section 6. |
| 4.6 | The keys that go | K2, K6, C2, P4 | Agrees, but the list is not complete, see section 6. |
| 5 | "The four roles" | none | Choice 24 has a fifth role with a trait that section 5 does not show. |
| 5 | "What a step had not finished is undone" | C6 | True for a step. Not true for a source whose push was dropped while it waited for the store: the record can be on the buffer already (my reading of L1 and L3; no rule says it in words). |

### 1.2 The reverse: a rule that somebody must act on, and the page gives no way

| Rule | What is missing |
|---|---|
| S4 "The graph identifies slow readers" | A host sees `behind` and `doing`, but not the graph's judgement. Add `slow: bool` to `Reader`, or a finding. |
| P8 "One setting gives the number of retries" | No key in the YAML, no word in the builder. Add `instance.retryLimit`. |
| P3, rule 60: a damaged object is never started again | Nobody can say "I am damaged". Define it: a panic, or a hook that was cut off. |
| P10: a person's request | `retry_component` and `start_component` are there. `directive(restart)` says the same a second time. |
| C3 | An author cannot declare a schema for an OUT port in code. |
| C7, K4, K5 | An author cannot say that the component keeps state, needs an index store, or needs a secret store or an identity. |
| C9, rule 10 | `Build` has the name only. A component is "known by its ID, not its name". A database slot named by the component name is lost at a rename. |
| S3 | A person must start a reader that is in error. The page shows it only inside a test. Show the host's call and where the input that caused it is read. |
| B5 | A reader that loads can fall off the sender's buffer. With 1000 records this is a real case. The page does not say it. |
| B6, B7 | Which request makes a complete restart on purpose? No call and no directive has that name. |
| A8 | A present state can be given up while its stream is open. An author must know that dropping the stream is the signal to clean up. |
| Rule 32 | The stream of changes is there (`watch`). Fine. |
| Rules 45, 47 | `.ending_persistence()` is in the table, but the `Entry::object` example does not use it. In an instance with a store on disk it must say what happens without it. |
| L2 | `stepsBehind` serves it. Section 8 of the page does not list it. |

### 1.3 A tension between the two rules pages (for the primary, not a fault of this page)

Rule 6 says that start, stop and retry "are not stored". A13 and LG5 say that a switch is as the user left it after a restart, so it is stored. Both can be true: a switch command is not a change of the graph and has no revision, but its value is kept. The call sites page should say exactly that sentence.

### 1.4 Each row of the page's section 8

The twelve requirements:

| # | Row holds? |
|---|---|
| 1 | Not for `Entry::object`, which is in the process only. Say so. |
| 2 | Yes, with one repeat: `type Settings = Self` and `build` that returns its argument are the same three lines in every small component. |
| 3 | Yes. |
| 4 | Yes. `Outputs::push` awaits and `Step::push` does not; the reason is given. |
| 5 | Yes for `step`. |
| 6 | Yes, except the index: section 3(a). |
| 7 | Not for an outside state: Fix 2. |
| 8 | Yes. |
| 9 | Yes. |
| 10 | Yes. |
| 11 | Yes. |
| 12 | Yes. |

The rules table:

| Row | Holds? |
|---|---|
| C1, C2, C4, C5, C8, C10, S7, S8, S9, L3, L6, M1, K2 | Yes. |
| C3 | Half. The YAML has it, the code has no schema call. `DoesNotFit` becomes retryable through `?`. |
| C6 | For a step, yes. For a source with two ports, no. |
| C7 | Half: used, never declared. |
| C9 | Yes, with the limit about epochs. |
| B1, B2, B3 | B1 yes. B2 no for a database (Fix 2) and choice 12 adds to it. B3 no with several IN ports (Fix 6). |
| F2 | Yes, add "stored". |
| F3 | No, as long as `run` is dropped first (Fix 1). |
| P3 | Half: no word for a damaged object. |
| L5 | Yes for `Entry::object`; unclear for `on_change`. |
| Missing rows | S3, S4, S5, B4 to B7, F1, P8, P10, L1, L2, G3, G6, rule 61, A13, C10 for a query. |

Stage 2 of the plan also asks for the code of today beside each example, with line counts, and for the questions that could not be settled. The page has a table of three counts, and no questions.

## 2. The 25 choices

(a) does a line of `decisions.md` or a rule settle it. (b) general behaviour, or a special case. (c) verdict.

| # | (a) | (b) | (c) |
|---|---|---|---|
| 1 `run` dropped at switch off | Yes, against it: line 12, F1, F3 | Special: ties a task to the switch | **Change.** `run` lives while the component is Running. |
| 2 `SwitchedOff` from `run` is no failure | F3 supports it | General | Keep. With 1 changed it gets its meaning: `run` is called again when the switch is on. |
| 3 `&self` | C6 | General | Keep. Soften "the compiler says so". |
| 4 `.keep` | L1, C6 | General | Keep the idea. Name `with_state`. Allow an empty push. |
| 5 Source awaits, step does not | L3 | General | Keep. |
| 6 Several changes are one record | Line 21, C6 | General | Keep. |
| 7 One word `step` | No | General | Keep. |
| 8 No batch | C6 "reads one record" | General | Keep now. **Owner** at his review, question 1. |
| 9 Kind without the role | No | General | Keep. |
| 10 The settings struct is the component | Requirement 2 | General | Keep. Let the macro write `type Settings` and `build` when both are absent. |
| 11 Position fixed at return | B4 is against it for an outside state | Only right for one case | **Change.** Fix 2. |
| 12 Default runs `step` over inputs | No rule has it; B2 and B4 do not fit | Special, and it gives changes twice | **Change** to an empty state. |
| 13 `notify_at` for all | Requirement 9; line 83 | General | Keep. Say "every component with a `step`". A source has none. Say that the same key replaces. |
| 14 `Loses` by marks | Rule 61, G6, line 96 | The marks are general; the default is wrong | **Change** the default and the signature. |
| 15 No background work | No | Too narrow for a reaction that serves clients | **Change:** an optional `run(&self)` for a model or reaction. |
| 16 `Entry::object` | Rule 30 "the same request path" | General | Keep. Show `.ending_persistence()`. |
| 17 Program input and results are kinds | L5 | General | Keep. Put `on_change` here. Name the kinds. |
| 18 `set_flow` | F2, G3 | General | Keep. Say that the value is stored. |
| 19 One key `graph` | M1 | General | Keep the key. **Change the shape** to one map. |
| 20 `stateStore` refused when logged | L1 | General | Keep. Cover `defaults.stateStore`. |
| 21 Map `ports` | K2, C1 | General | Keep. |
| 22 `middleware`, `input_pipeline` | C4 | Two words for one thing | **Change** to `transforms(input, [..])`. |
| 23 1000 / 0 / 0 | No | General | Keep, to be measured. Say what 1000 means for a load. |
| 24 `Service` | No | Special role | Fold into 15: a component with only `run`. |
| 25 Contract in `drasi-plugin-sdk` | Plan 5.1 says `drasi-contracts` | | **Change.** Fix 10. |

### 2.1 The hard ones

**1 and 2.** The example: `shop` is an HTTP source. A user turns its switch off. With choice 1 the graph drops `run`, and the listener goes with it. A caller gets "connection refused". It does not learn why, and it cannot be told when to come back. The source of today answers 503 with `Retry-After` when it is paused. So the page is worse than today, and its third fact in section 5 ("matches it and gives the caller the reason") can never happen.

The simple rule: *the graph calls `run` when the component starts, and drops it when the component stops. The switch only changes the answer to a push.* The Counter example stays as it is, line for line: at the next push it gets `SwitchedOff`, `?` ends `run`, the component does not fail, and the graph calls `run` again when the switch is on. The page must also say:

- `run` returns `Ok(())`: the source has nothing more to send. It stays Running. (`OrderFeed` ends so when the socket closes. For that example an error is better: the socket closed, connect again.)
- `run` returns another error: the component fails, and P8 counts the retries.
- `Outputs` is `Clone`. A push from a clone after `run` ended is refused: `PushError::NotRunning`.
- A push that was dropped while it waited for the store may be on the buffer. An outside caller must treat it as unknown.

**12.** Which real graphs would an empty default hurt? Only a component with inputs, whose author wrote no `present_state`, with a reader that wants a present state.

| Graph | Hurt by an empty default? |
|---|---|
| source to query to reaction | No. A query has `present_state`. |
| source with relabel, promote, map, decode, then query | No. These are transforms on a port now. |
| source to view, geometry, policy or optimizer, then reaction | No. These keep their output today, so `present_state` is short. |
| source to scheduler to query | The scheduler keeps its state. No. |
| source to arithmetic to query | Yes. It keeps no output. |
| the page's own `AtLeast` in `rush-orders` to `all-orders` | Yes. `all-orders` starts empty. |

So it hurts a stateless custom filter or a stateless computation in front of a component with state. The author has a remedy: keep the output and write `present_state`, or write the filter as a transform or a query. The price of the default of the page is larger. It reads all inputs a second time for each new reader. It runs a `step` that can ask for notices. It gives some changes twice, which breaks B4. Today's code already gives an empty starting state here ("A producer with no state of its own ... gives an empty starting state", `lib/AGENTS.md`). Take the empty default, and make it visible: `ComponentInfo.gives_state: bool`, and the preview says "`all-orders` starts empty from `rush-orders`". This follows line 83.

**8.** C6 settles it for now. But S3 changed the price since C6 was written. A reaction that makes one call of 50 ms for each record handles 20 records a second. At 100 records a second it falls off a buffer of 1000 records after about 12 seconds, and is then in error until a person starts it. The HTTP reaction of today sends batches for this reason. This is a question for the owner.

**13.** Right. It is one general way, and requirement 9 asks for it.

**16 and 17.** Right. `Entry::object` needs care in Rust: `Entry` is data today (`Clone`, converts to `ComponentEntry`). An object cannot live in it. `Entry::object(x)` must return another type that has the same setters. The code has the pattern already: `IntoEntry` and `ApplicationEntry` in `lib/src/builder/query.rs` and `lib/src/application/entry.rs`.

**20.** Right by L1. But `defaults: { stateStore: disk }` in a logged graph is the same fault at another place. Refuse it there too, or it is silently without effect.

**24.** I found no component in this repository that uses the `service` role apart from the SDK, its tests and fixtures. The rules do not name it. With an optional `run` on every role it is not needed as a separate trait.

**25.** The plan (5.1) puts the contract where the kit "can be used by the unit tests of `drasi-lib` and by a plugin alike", which is `drasi-contracts`. The kit of the page has `graph.core()`, so it needs `drasi-lib`. Then unit tests in `lib/src` cannot use it, and a versioned dev-dependency makes a publish cycle that CI refuses. The author still names one crate, because `drasi-plugin-sdk` re-exports the traits.

## 3. Four real components on paper

These skeletons use the page's contract, with the corrected parts marked `// NEW`. Helpers that are plain Rust are left out.

### 3(a) The query component

```rust
#[derive(Settings)]
pub struct QuerySettings {
    query: String,
    #[setting(default = Language::Cypher)]
    language: Language,
    #[setting(default)]
    joins: Vec<Join>,
    #[setting(default = "Result", keeps_data)]                      // NEW mark
    result_label: String,
}

pub struct Query { plan: Plan, evaluator: Evaluator, index: IndexHandle }

#[component("drasi/query")]
impl ContinuousModel for Query {
    type Settings = QuerySettings;

    fn ports(settings: &QuerySettings, ports: &mut Ports) -> Result<()> {   // NEW
        let plan = Plan::parse(settings)?;
        ports.inputs();                                             // one for each input of the definition
        ports.output("out").schema(plan.columns());                 // NEW
        ports.notice("due");
        ports.needs(Need::Index);                                   // NEW
        Ok(())
    }

    fn build(settings: QuerySettings, build: &Build) -> Result<Self> {
        let plan = Plan::parse(&settings)?;
        let index = build.index();                                  // NEW: owned handle, usable only in a step
        let evaluator = Evaluator::new(&plan, index.clone());       // the engine keeps it for its whole life
        Ok(Self { plan, evaluator, index })
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut rows = RowChanges::default();
        if record.port() == "due" {
            while let Some(due) = self.index.pop_due(step.graph_time()).await? {
                rows.add(self.evaluator.due(due).await?);
            }
        } else {
            for change in record.changes() {
                let element = self.plan.element(record.port(), change)?;
                rows.add(self.evaluator.process(element, step.graph_time()).await?);
            }
        }
        let mut out = Vec::new();
        for row in rows.net() {
            let mut kept = step.state().map("rows");                // NEW: a named map
            match &row.after {
                Some(after) => kept.put(&row.key, after).await?,
                None => kept.remove(&row.key).await?,
            }
            out.push(row.into_change(&self.plan.label));            // needs before and after
        }
        match self.index.next_due().await? {
            Some(at) => step.notify_at("due", "next", at).await?,   // same key: the time is replaced
            None => step.withdraw_notice("due", "next").await?,
        }
        step.push("out", out)?;
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<ChangeStream> {
        let label = self.plan.label.clone();
        Ok(state.map("rows").entries::<ResultRow>().map_ok(move |(_, r)| r.as_insert(&label)).boxed())
    }

    fn loses(change: &Planned<'_, QuerySettings>) -> Result<Loses> { // NEW
        Ok(if Plan::same_data(change)? { Loses::Object } else { Loses::Data })
    }
}
```

71 lines.

What the contract lacks:

- An owned index handle. `Step::index() -> &mut Index` ends with the step, but the evaluator is built once and holds `Arc` index objects. The plugin of today solves this with a handle that is *bound* to each transaction (`indexed.rs`). The engine is out of scope of the plan, so the handle must stay.
- `Index` is described as "elements of a graph, by id and relation". The evaluator also needs slots, archive versions, results, sorted sets and a queue of future elements. The ABI has about 48 requests for this today.
- `ports` cannot see the query text or the inputs.
- A row change has no old value. `RowChange::Updated { before, after }` in the host API needs one.
- A failed step undoes the index, but not a cache inside the evaluator. The plugin must drop such a cache at an error.

What it has that nothing needs here: the six hooks.

Lines: the plugin of today has 2,037 lines in `src`, 253 of them tests. My estimate on the new contract is 700 to 900, because the index adapter (about 300 lines) stays unless the host gives the engine's own interfaces.

### 3(b) A database source with a position and a present state

```rust
#[derive(Settings)]
pub struct DatabaseSettings {
    host: String,
    database: String,
    tables: Vec<String>,
    #[setting(secret)]                                              // NEW
    password: Option<String>,
}

pub struct Database {
    settings: DatabaseSettings,
    identity: Option<Identity>,
    slot: String,
    client: Option<Client>,
    asks: Mailbox<Ask>,                                             // present_state asks, run answers
}
struct Ask { reach: Lsn, reply: oneshot::Sender<Position> }

#[component("drasi/database")]
impl Source for Database {
    type Settings = DatabaseSettings;

    fn ports(settings: &DatabaseSettings, ports: &mut Ports) -> Result<()> {
        ports.output("changes");
        ports.accepts(Need::Identity);                              // NEW
        Ok(())
    }

    fn build(settings: DatabaseSettings, build: &Build) -> Result<Self> {
        let slot = format!("drasi_{}", build.component_id.short());  // NEW: the ID, not the name
        Ok(Self { settings, identity: build.identity.clone(), slot, client: None, asks: Mailbox::new() })
    }

    async fn start(&mut self) -> Result<()> {
        let login = login(&self.settings, self.identity.as_ref()).await?;  // fetched fresh at each start
        let client = Client::connect(&self.settings, login).await?;
        client.ensure_slot(&self.slot, &self.settings.tables).await?;
        self.client = Some(client);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let client = self.client.as_ref().ok_or_else(|| Error::permanent("not started"))?;
        let from: Lsn = out.state().get("lsn").await?.unwrap_or_default();
        let mut log = client.stream(&self.slot, from).await?;
        let mut at = from;
        let mut waiting: Vec<Ask> = Vec::new();
        loop {
            waiting.extend(self.asks.drain());
            for ask in waiting.extract_if(.., |ask| ask.reach <= at) {
                let _ = ask.reply.send(out.position("changes"));    // NEW: a place in the buffer
            }
            tokio::select! {
                () = self.asks.arrived() => {}
                next = log.next() => {
                    let commit = next?;                             // a commit, or a keep-alive with a position
                    out.push("changes", commit.changes()?).with_state("lsn", commit.end).await?;
                    at = commit.end;
                    log.confirm(at);                                // only after the graph has it
                }
            }
        }
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.client = None;
        Ok(())
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        if data == Data::Erase {
            drop_slot(&self.settings, self.identity.as_ref(), &self.slot).await?;
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {   // NEW result type
        let client = self.client.as_ref().ok_or_else(|| Error::permanent("not started"))?;
        let snapshot = client.snapshot().await?;                    // a read transaction at one log position
        let place = self.asks.ask(snapshot.lsn()).await?;           // run has reached that position
        Ok(Present::at(place, snapshot.rows(&self.settings.tables)))
    }
}
```

83 lines, without the login, the reading of the log and the conversion of values.

What the contract lacks:

- **The place that goes with an outside state.** With choice 11 the graph takes the end of the buffer when `present_state` returns. The snapshot is at log position S. `run` has pushed up to R. If R is before S, the changes from R to S are in the snapshot *and* come again: a row goes back in time, and a deleted row can come back for a moment. If the pushes are held during the call, `run` can never reach S, and an author who waits for it stops for ever.
- The fix is small: `Outputs::position(port) -> Position`, and `Present::at(position, stream)`. `run` takes the position between two of its own pushes, so it is exact, and nothing is held. The graph gives the reader a position in the buffer when it calls `present_state`, and moves it forward to the answer. So no record that the reader needs can leave the buffer without the reader being in error (B5). When the author gives no position, the graph takes it, as now: `Present::from(stream)`.
- `present_state` runs beside `run`, not "between two pushes". The page must allow this for a source.
- An empty push that stores a value. A quiet table still moves the log position. "An empty list sends nothing" must add "and stores what goes with it".
- The component's ID, a secret mark, an identity.
- A schema that the source finds in the outside system. The host has `component_schema`, and the contract has no method that feeds it.
- An identity for one retry after a rejected login. The source of today has it. An author can do it in `start`.

What it does not need: `pause`, `resume`, `initialize`.

Lines: the source of today has 7,527 lines with tests, by the count in the plan. Reading the protocol and converting values stay. The coordinator, the progress view and the pairing with a snapshot provider go. I estimate a third less. I did not measure this.

### 3(c) An HTTP source that tells its caller why

```rust
#[derive(Settings)]
pub struct HttpSettings {
    listen: SocketAddr,
    #[setting(secret)]                                              // NEW
    token: Option<String>,
    #[setting(default = 1_048_576)]
    max_body: usize,
}

pub struct Http { settings: HttpSettings, listener: Option<TcpListener> }

#[component("drasi/http")]
impl Source for Http {
    type Settings = HttpSettings;

    fn ports(_: &HttpSettings, ports: &mut Ports) -> Result<()> {
        ports.output("events");
        Ok(())
    }

    fn build(settings: HttpSettings, _: &Build) -> Result<Self> {
        Ok(Self { settings, listener: None })
    }

    async fn start(&mut self) -> Result<()> {
        self.listener = Some(TcpListener::bind(self.settings.listen).await?);   // a port in use fails the start
        Ok(())
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.listener = None;
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let listener = self.listener.as_ref().ok_or_else(|| Error::permanent("not started"))?;
        serve(listener, |request| self.answer(request, out)).await
    }
}

impl Http {
    async fn answer(&self, request: Request, out: &Outputs) -> Response {
        if !allowed(&request, self.settings.token.as_deref()) {
            return Response::status(401);
        }
        let changes = match read_changes(request, self.settings.max_body).await {
            Ok(changes) => changes,
            Err(problem) => return Response::json(400, &problem.to_string()),
        };
        match out.push("events", changes).await {
            Ok(()) => Response::status(204),
            Err(PushError::SwitchedOff(why)) => Response::json(503, &why).header("Retry-After", "5"),
            Err(PushError::DoesNotFit { place, reason }) => Response::json(422, &format!("{place}: {reason}")),
            Err(PushError::NotRunning) => Response::status(503),    // NEW
            Err(PushError::Store(_)) => Response::status(503),
            Err(PushError::NoSuchPort | PushError::SecondPush) => Response::status(500),
        }
    }
}
```

59 lines.

What the contract lacks:

- With choice 1 as it is, the arm `SwitchedOff` is dead code. With the fix this is the whole component, and it is simple.
- `serve` must borrow `self` and `out` for each connection. The usual server libraries want `'static` handlers in spawned tasks. With `Outputs: Clone` and the settings in an `Arc` this works, but then the author owns the tasks, and they must end when `run` is dropped. The page should say it in one sentence: "Work that you spawn must end when `run` ends; use a `JoinSet`, which stops its tasks when it is dropped."
- A client that sends the same request twice. The `admission` receipts of today go away. The author can do it with `out.state().get(request_id)` and `.with_state(request_id, ())`. Two requests at once can both pass the check. The page should say that this service has gone, or give `push(..).once(key)`. I would say that it has gone, by C9 and requirement 4, and let the owner see it.
- `settings_changed(&mut self)` needs all work to end first. So a new token closes the listener. The source of today changes tokens and limits in place while it runs.

What it has that nothing needs: `PushError::SecondPush` and `NoSuchPort` for a source. A `Source` push has no second push.

Lines: 4,647 today with tests (count in the plan). I estimate 1,500 to 2,000 with webhooks, signatures, limits and tests kept.

### 3(d) A reaction with a client, a secret, an identity and batches

```rust
#[derive(Settings)]
pub struct PostSettings {
    url: String,
    #[setting(secret, keeps_data)]                                  // NEW
    token: Option<String>,
    #[setting(default = 5000, keeps_data)]
    timeout_ms: u64,
    #[setting(default, keeps_data)]
    routes: HashMap<String, Route>,                                 // by the name of the IN port
}

pub struct Post { settings: PostSettings, templates: Templates, identity: Option<Identity>, http: Option<Client> }

#[component("drasi/http")]
impl Reaction for Post {
    type Settings = PostSettings;

    fn ports(settings: &PostSettings, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        ports.accepts(Need::Identity);                              // NEW
        for route in settings.routes.keys() {
            ports.expects_input(route)?;                            // NEW, or the check is left to `start`
        }
        Ok(())
    }

    fn build(settings: PostSettings, build: &Build) -> Result<Self> {
        let templates = Templates::compile(&settings.routes)?;
        Ok(Self { templates, settings, identity: build.identity.clone(), http: None })
    }

    async fn start(&mut self) -> Result<()> {
        self.http = Some(Client::builder().timeout(Duration::from_millis(self.settings.timeout_ms)).build()?);
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let http = self.http.as_ref().ok_or_else(|| Error::permanent("not started"))?;
        let body = self.templates.render(record.port(), record.changes()).map_err(Error::permanent)?;
        let mut post = http
            .post(&self.settings.url)
            .header("Idempotency-Key", record.id().to_string())
            .body(body);
        if let Some(token) = &self.settings.token {
            post = post.bearer_auth(token);
        }
        if let Some(identity) = &self.identity {
            post = identity.sign(post).await?;                      // Identity is not described on the page
        }
        let answer = post.send().await?;
        match answer.status() {
            status if status.is_success() => Ok(()),
            status if status.as_u16() == 429 || status.is_server_error() =>
                Err(Error::retryable(status).after(wait_from(&answer))),   // NEW: `after`
            status => Err(Error::permanent(status)),
        }
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.http = None;
        Ok(())
    }
}
```

63 lines.

What the contract lacks:

- **Batches.** The reaction of today puts many inputs into one request (`batchEndpoint`, `maxBatchBytes`). Here one call is made for each record. A record can hold several changes, so one source transaction is still one call.
- A pause that the outside asks for (429 with a time). Today: `DeliveryFailure::transient_after(error, delay)`. Without it the graph retries too early and uses up its limit.
- A choice for a record that can never be delivered. Today: `PermanentFailurePolicy`, stop or skip. With the page every permanent error makes the reaction Failed. A skip is `Ok(())` after a log line, written by the author. Say it on the page.
- The page's `Webhook` posts all starting data, because the default way to start is from the inputs. That surprises an author of an email or webhook reaction. The accepted API page has `on_change` without starting rows by default. Section 1.3 must say it in one line.

Lines: 4,393 today with tests. I estimate 1,200 to 1,500; templates and routes stay.

## 4. Compile and plugin boundary

| Point | Finding |
|---|---|
| `async fn` in a trait | A public trait with `async fn` has no `Send` bound on the future, so the graph cannot move it between threads. It cannot be called through `dyn` either. Write the trait with `-> impl Future<Output = Result<()>> + Send`; an author still writes `async fn`. The macro makes an erased object for the graph with boxed futures. |
| `&self` work beside `&mut self` hooks | Works only if the graph holds the object alone when it calls a hook. So all futures of `run`, `step` and `present_state` must be gone first. Say it: "Before a hook is called, `run` and every open `present_state` have ended." A `ChangeStream` is `'static` and does not block this. |
| `pause` and `resume` | They are `&mut self`, so `run` is dropped at each pause. Say it. |
| `settings_changed(&mut self)` | The same. A `live` setting then costs the listener. Use `&self` for this one method: the author puts the live part behind a lock. |
| `#[component(..)]` on an impl block | Possible. It must emit one common trait for `with_component::<T>()`, because four blanket impls over four role traits conflict. Two kinds on one type cannot work; say one type, one kind. |
| `type Settings = Self` | Fine. With `#[setting(skip)]` the field needs `Default`. `reqwest::Client::default()` can panic, and the library rules of this repository allow no panic. Build it in `start` in the example. |
| `Step<'_>` across awaits | Fine when `Step` is `Send`. `state()` takes `&mut self`, so two reads cannot run at once. Acceptable. |
| `State::entries` | Must own what it reads, or `Records: 'static` does not compile. In edition 2021 say it in the signature: `-> BoxStream<'static, Result<(String, T)>>`. |
| `Error` and `?` | "Any standard error becomes a retryable one" needs a blanket `From<E: std::error::Error>`. Then `Error` itself cannot implement `std::error::Error`, and a separate `From<PushError>` conflicts. The blanket conversion must look at the type and keep `SwitchedOff`, `NotRunning` and `DoesNotFit`. |
| `Entry::input()` and `.input(..)` | **Does not compile.** One type cannot have an associated function and a method of the same name. |
| `impl Into<Changes>` with `type Changes = Vec<Change>` | `impl From<Change> for Vec<Change>` is allowed, because `Change` is local. It must be in the crate that defines `Change`. |
| `assert_eq!(graph.sent("out"), [order(..)])` | Needs equality that ignores the times that the graph stamps. Say so. |
| Futures dropped at an await | Safe for `step`. For `run` see 1.1. For a hook that is cut off: the object is damaged (P3). |
| Over the boundary | No future, trait object or stream crosses the ABI. Each call is an operation that the host polls. `Records` crosses as pages that the host asks for, and a release is the drop. A present state that is not pulled for a long time holds a connection in the plugin. |
| Synchronous calls | `Step::push`, `readers()`, `would_lose()`, `size()` and `position()` are calls from the plugin into the host that must answer at once. `would_lose()` returns a list with two strings for each reader, before each push. Give a cheap `would_lose() -> bool`; `readers()` has the names. |
| Limit | One message over the ABI has at most 64 MiB. A push of a large transaction can be larger. Say what happens. Today nothing on the page does. |
| `Entry::object`, `on_change`, `with_component_fn` | In the process only. Say so. |
| Runtime with one thread | Nothing on the page needs more. `run` must not block; add one sentence. A plugin has its own I/O runtime, so `sleep` and sockets work there. |

Corrected signatures:

```rust
pub trait Component: Sized + Send + Sync + 'static {           // the shared part
    type Settings: Settings;
    fn build(settings: Self::Settings, build: &Build) -> Result<Self>;
    fn ports(settings: &Self::Settings, ports: &mut Ports) -> Result<()>;
    fn loses(change: &Planned<'_, Self::Settings>) -> Result<Loses> { Ok(change.from_marks()) }

    fn initialize(&mut self) -> impl Future<Output = Result<()>> + Send { ready(Ok(())) }
    // start, pause, resume, stop(mode), dispose(data): the same form
    fn settings_changed(&self, new: Self::Settings) -> impl Future<Output = Result<()>> + Send;

    fn present_state(&self, port: &str, state: &StateView)
        -> impl Future<Output = Result<Present>> + Send { ready(Ok(Present::empty())) }
}

pub trait Source: Component {
    fn run(&self, out: &Outputs) -> impl Future<Output = Result<()>> + Send;
}
pub trait ContinuousModel: Component {
    fn step(&self, record: Record, step: &mut Step<'_>) -> impl Future<Output = Result<()>> + Send;
    fn run(&self) -> impl Future<Output = Result<()>> + Send { pending() }      // optional background work
}
// Reaction: as ContinuousModel. BootstrapProvider: provide(&self, &Request) -> Result<ChangeStream>.

pub struct Build { pub component_id: ComponentId, pub instance_id: InstanceId, pub name: String,
                   pub identity: Option<Identity>, /* index() */ }
pub struct Planned<'a, S> { pub old: &'a S, pub new: &'a S, pub inputs_changed: bool,
                            pub transforms_changed: Vec<String>, pub start_changed: bool }
pub enum PushError { SwitchedOff(String), NotRunning, DoesNotFit { place: String, reason: String },
                     NoSuchPort, SecondPush, Store(Error) }

impl Outputs {
    pub fn push(&self, port: &str, changes: impl Into<Changes>) -> Push;   // Push::and(port, changes) adds a port
    pub fn position(&self, port: &str) -> Position;
}
impl Present { pub fn from(stream: ChangeStream) -> Self; pub fn at(p: Position, stream: ChangeStream) -> Self;
               pub fn empty() -> Self; }
```

An author who writes one `impl Source for Counter` with everything in it, as on the page, needs the macro to split the block into the two impls. That keeps the examples as they are. If that macro is unwanted, the shared part must be repeated in each role trait.

## 5. The host API

**Counts.** `DrasiLib`: 7 + 6 + 6 + 4 + 2 + 6 + 5 + 10 + 1 = 47. This is 33 + 9 + 5, as the page says. The builder has 21. The accepted page has 48 on `DrasiLib`. So there is no real cut. What can still go: `seed_outcome` (into `status`), `component_metrics` and `progress_metrics` (into `component`), `snapshot` (into `export_snapshot`). That gives 43. This is not needed before code follows.

**Pairs.**

| Pair | Short form or second path |
|---|---|
| `add_source` and `apply` | Short form of a merge of one entry. Keep. |
| `with_source` and `with_definition` | Short form. Say that a name in both is refused, as the code does today. The same for `with_graph` beside `graph` in the definition. |
| `with_component` and `with_component_fn` | Short form. Keep. |
| `Entry::object` and `with_component_fn` | Two different things by rules 29 to 31: an object once, or a way to build. Keep both. |
| `on_change` and `add_results_view` | Two jobs: code for each change, or rows to read. Keep. |
| `Query::cypher(..)`, `Entry::kind("drasi.continuous-model/query")` and the generated settings struct | **Three forms of one entry.** Choose `Query` for code. The generated struct can stay as the general way for any plugin. Say it. |
| `Query::bootstrap(bool)` and `Entry::no_bootstrap()` | Two words for one setting. Keep `no_bootstrap()` and `bootstrap_provider(name)`. |
| `retry_component`, `start_component`, `directive(restart)` | A restart is a stop and a start. Drop the directive. Keep `replace`. |

No form in code exists for a bootstrap provider, a secret store or an identity provider, except a definition. That is one path, so it is fine. Say it.

**The 61 unit rules.** Rules 1 to 5: `build`, `start`, `stop`, `shutdown`. 6, 7, 11, 12, 18 to 20: `apply`, `preview` and the words. 8, 16, 17, 32, 50, 59: `status`, `needs_fixing`, `component`. 9, 10, 22: `configuration_changes`. 24 to 28: the snapshot methods. 29 to 31, 44 to 49: `Entry::object`, `.ending_persistence()`, `status().persistence`. 33, 52, 53: the limit and `withdraw`. 13 to 15, 21, 23, 34 to 43, 51, 54 to 58, 60: inside the graph, no call needed. 61: `loses`. Gaps: 22 (`withdraw` gives no revision), 23 (an author cannot say "I cannot take this"), 45 (the example does not show the word), 53 (the error for "a change is in progress" is not on the page), 49 (the last revision on disk: name the field in `status().persistence`).

**Against the accepted API page.**

| Point | Accepted page | This page | Which wins |
|---|---|---|---|
| `withdraw` | returns the revision of the put-back | `Result<()>` | Accepted: rule 22. |
| `on_change` | an entry with code that DrasiLib can build again | under supplied objects | Accepted: L5 and rule 45. |
| Object of the program | `.provide(batch)` | `Entry::object` | This page: rule 30, one path. |
| `register_component_factory`, `provider_registry`, `supply_application_component`, `normalize_definition` | stay | go | This page, if the gap about code after a restart is closed (Fix 7). |
| `telemetry`, `component_logging` | methods | on the builder | This page. |
| `DrasiError` variants | listed | not on the page | Accepted. Add the list, with `ChangeInProgress`, `HoldsSuppliedObject` and `WouldEndPersistence`. |
| `Settled` | revision, ended, needs fixing | the same fields in the example | Agree. |
| `changeTimeLimit` | without a unit in the name | `changeTimeLimitMs` | This page: the other times in this file carry the unit. |
| `application::input(capacity)` | has a size | `Entry::input()` | This page: the buffer belongs to the port (C2). |
| `on_change(..).with_starting_rows()` | starts without old rows, asks for them | asks for none with `.no_bootstrap()` | Accepted is safer for email. This page is one general word. I would keep one word and make the default of `on_change` visible in the example. |
| `RowChange` | `Added`, `Updated { before, after }`, `Removed` | used, not described | Accepted. The record must then hold the old row. |
| Generated settings struct for a query | stays | silent | Say it, see above. |
| `set_flow`, `input`, `results_view`, `add_plugins` | absent | new | This page: F2, and a host after a restart. |

**After a restart of the process.** A persistent instance holds an `on_change` reaction. The new process builds from the store. The builder's entries are used only when the store is empty. So nobody gives the closure again, and `supply_application_component` is gone. `email` waits for ever. Give the builder `with_handler("email", on_change(..))`, or let `with_reaction("email", on_change(..))` give the code also when the entry comes from the store. The second is one word less and is what a reader expects.

## 6. The YAML

### 6.1 The same graph in both forms

Today, for the parts that change:

```yaml
version: 1
stateStores:
  disk: { kind: drasi.state-store/rocksdb, config: { path: /data/orders } }
defaults: { stateStore: disk, pipeCapacity: 1000 }
sources:
  orders:
    kind: example.source/counter
    config: { everyMs: 500 }
bootstrapProviders:
  history: { kind: example.bootstrap-provider/order-file, config: { path: /data/history.csv } }
continuousModels:
  big-orders:
    kind: example.continuous-model/at-least
    config: { property: total, min: 100 }
    inputs:
      - { from: orders, pipe: { kind: retained, stateStore: disk, capacity: 5000 } }
    bootstrap: { provider: history }
  rush-orders:
    kind: example.continuous-model/at-least
    config: { property: priority, min: 2 }
    inputs:
      - { from: orders, pipe: { kind: retained, stateStore: disk, capacity: 5000 } }
  all-orders:
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:Order) RETURN o.id AS id, o.total AS total
      middleware:
        - { name: price, kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }
    inputs:
      - { from: big-orders, config: { pipeline: [price] } }
      - rush-orders
reactions:
  audit:
    kind: example.reaction/webhook
    config: { url: "https://audit.example/orders" }
    inputs:
      - { from: orders, pipe: { kind: qos, stateStore: disk } }
```

I wrote this from the reference. I did not compile it with the compiler of definitions.

New:

```yaml
version: 1
graph: { kind: logged, stateStore: disk, stepsBehind: 100 }       # shape as proposed in 6.3
stateStores:
  disk: { kind: drasi.state-store/rocksdb, config: { path: /data/orders } }
sources:
  orders:
    kind: example.source/counter
    config: { everyMs: 500 }
    ports: { orders: { buffer: 5000 } }
bootstrapProviders:
  history: { kind: example.bootstrap-provider/order-file, config: { path: /data/history.csv } }
continuousModels:
  big-orders:
    kind: example.continuous-model/at-least
    config: { property: total, min: 100 }
    inputs: [orders]
    bootstrap: { provider: history }
  rush-orders:
    kind: example.continuous-model/at-least
    config: { property: priority, min: 2 }
    inputs: [orders]
  all-orders:
    kind: drasi.continuous-model/query
    config: { query: "MATCH (o:Order) RETURN o.id AS id, o.total AS total" }
    inputs: [big-orders, rush-orders]
    joinWindowMs: 200
    ports:
      big-orders:
        transforms:
          - { kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }
reactions:
  audit:
    kind: example.reaction/webhook
    config: { url: "https://audit.example/orders" }
    inputs: [orders]
```

The new form is shorter, and durability is said once. That is a real gain.

### 6.2 Every key of today

| Key today | New | By |
|---|---|---|
| `version`, `parameters`, `isolation`, `stateStores`, `secretStores`, `identityProviders`, the five sections of components | kept | |
| `instance.id`, `allowExternalComponentIds`, the timeouts, `telemetry` | kept | |
| `instance.feedbackShutdown` | goes. The page is silent in 4.6, and drops only `with_feedback_shutdown` "for the `instance` section". That is a contradiction. | K6: a graph has no cycle |
| `instance.changeTimeLimitMs`, `instance.retryLimit` | new; the second is missing on the page | rule 52, P8 |
| `defaults.stateStore`, `identity`, `autoStart` | kept; `stateStore` refused in a logged graph. The page is silent about a default for each role. | L1 |
| `defaults.pipeCapacity`, `bootstrapPipeCapacity`, `pipeRequirements`, `snapshots` | go | K2, C2 |
| component: `kind`, `version`, `id`, `description`, `config`, `inputs`, `identity`, `autoStart`, `isolation` | kept | |
| `bootstrap` on a reader | kept | B1 to B3 |
| `bootstrap: {provider}` on a **source** | **silent.** Today it gives the subscribers their start. In the design a source gives its own state. | B2, A10: refuse it on a source, and say it |
| `stateStore` | kept in a memory graph only | M1, L1 |
| `publication`, `admission`, `delivery`, `recovery` | go. `admission` had receipts for a repeated write; they have no replacement. | L1, L3 |
| `controlInputs`, `snapshots.outputs`, `streams`, `completion`, `waitForSubscribers` | go | as on the page |
| `snapshots` on a component (other parts) | silent | say that it goes |
| `inputMerge` | `joinWindowMs` | C5 |
| input: `from`, `port`, `toPort` | kept | C1 |
| input: `as` | `toPort`. The settings of a plugin that use the label (`routes`) then use the port name. Say it. | C1 |
| input: `initialState`, `pipe`, `policy` with all its parts | go | K2, B |
| input: `config.pipeline` | `ports.<in>.transforms` | C4 |
| input: `config.nodes`, `config.relations` | **silent.** The table says that `config` on an input goes. For a query these select labels. | needs an answer: the query's `config`, by port |
| `middleware` in the query's config | `transforms` | C4 |
| stores: `kind`, `version`, `description`, `config`, `temporary` | kept | |
| identity providers: `context` | kept | |
| `drasi.<role>/application` | the program's input, `on_change` and the results view need kinds in the YAML. The page names none. | choice 17 |

### 6.3 Ambiguities

| Case | Finding | Change |
|---|---|---|
| `shop.orders` | A name may hold a dot, and names of a host's own components begin `<owner>.`. Today `a.b` is component `a.b` if it is declared, else port `b` of `a`. With absent producers allowed (rule 8), adding a component `shop.orders` later changes what an old connection means. | Remove the short form. Use `{ from: shop, port: orders }`. A plain text is always a component name. |
| `bootstrap` with several inputs | One provider for the component (line 69, B3). The stream has no port. In `Unpaid`, a change without a port falls in the arm `_` and is read as a due notice. | The graph asks the provider once for each IN port; `Request.port` says which one. |
| `joinWindowMs` with one input | No effect (line 57: a single input passes straight on). | Accept. Refuse on a component with no input. |
| Where a schema is declared | YAML only. If the code declares one too, two places say one fact. | The code declares what the component sends. The definition may give another one, which then replaces it, because the transforms of the definition may change the form. With transforms and no schema there, only what the code says *before* the transforms is known, so nothing is checked after them. |
| `graph: memory` against `graph: { log: {..} }` | A text or a map, and `memory: {}` looks possible too. | `graph: { kind: memory }` or `{ kind: logged, stateStore: disk, stepsBehind: 0 }`. |
| `stateStores` in a memory graph | Right by M1. | Keep. |
| Transform kinds `relabel`, `promote` | Every other kind has the form `<publisher>.<role>/<name>`. The page does not say who supplies them or how an author writes one. Today they belong to the query plugin. | Name the owner. Say if an author can add one now. If not, say "a fixed list". |
| Two inputs of a query from one component | The port name is the name of the input, so both get the same name. | Refuse, and ask for `toPort`. Say it. |
| A port in `ports` that does not exist | Not said. | Refused with its place, when the kind is known (rule 8 keeps an unknown kind a wait). |
| Change of `graph` on a running instance | Not said. A user who moves from memory to disk will do this. | Owner, question 2. |

**One way to declare a query?** In YAML yes: `drasi.continuous-model/query`. In code there are three forms of the same entry (section 5).

## 7. Ease

### 7.1 A newcomer who must have a source by lunch

What stopped me:

1. No `Cargo.toml`, no crate type, no command. I have 32 lines and do not know in which file they go or how to load the result.
2. "Running" and "switch" are in the first bullet and are not explained. One sentence is enough: "A component is Running when it is started. Its switch says if data may pass."
3. What happens when `run` returns an error, or `Ok`. My real source will do both on the first day.
4. The Counter needs no outside system. The first real source reads a socket or an address. 1.6 is that example, but it is about slow readers.
5. `present_state` for a source is not shown. A person who writes a source for a table needs it first.
6. Test: `TestGraph::of::<Counter>` has no example. A source is the first thing I write, and the test example is a model.
7. `Change`, `Record`, `Records`, `Changes`: four words. I needed section 5 to see that a record holds changes and that `Records` is a stream of changes.

### 7.2 Names

| Name | Problem | Proposal |
|---|---|---|
| `keep` | Keep what, how long? | `with_state("last", last)` |
| `Records` | It is a stream of *changes*. | `ChangeStream` |
| `Wanted` | | `StartRequest { port, labels }`. Drop `reader`: a component must not know another by name. |
| `Doing` | Not a noun; `Doing::Stopped` reads oddly. | `Activity` |
| `would_lose` | Lose what? | `push_would_drop_a_reader() -> bool`, or keep the word of S9 and return a `bool` |
| `Loses` | Reads as a verb. | `enum Loss { None, Object, Data }`, `fn loss_of(change)` |
| `notice` | Fine. It is the word of C10. | keep |
| `data` as a mark | It marks the opposite of what a reader guesses. | goes with Fix 3 |
| `Data::Keep`, `Data::Erase` | Fine. | keep |

### 7.3 What to remove, and simpler forms

- `type Settings = Self;` and the `build` that returns its argument: let the macro write them. Counter goes from 32 to about 26 lines, AtLeast the same.
- `Entry::input()`: `core.add_input("orders")` is clearer, or `Entry::program_input()`.
- `Outputs::port()` and `Step::port()`: keep one type `OutPort` with `push` on it, and `out.push("orders", ..)` as the short form. Fine as it is.
- `PushError::SecondPush` in a source.
- `reader.port` in `Reader`: a reader of a connection has a name; the port matters only with two inputs. Keep, it is cheap.
- 1.6: the loop that sleeps for *each* slow reader is a poor pattern to copy. One `if` on the slowest reader.

## 8. Fix before code follows this page

In order of weight. Each has the exact change.

1. **`run` and the switch.** (1.1, 5, choices 1 and 2.) Replace "The graph runs `run` while the component is Running and its switch is on. It drops `run` at an `await` when that ends." by: "The graph calls `run` when the component starts, and drops it at an `await` before the component stops, pauses or gets new settings. The switch does not end `run`: a push while the switch is off answers `SwitchedOff` with the reason, and the source decides. If that error comes out of `run`, the component does not fail, and the graph calls `run` again when the switch is on. `Ok(())` says that the source has nothing more to send. Any other error is a failure of the component." Add `PushError::NotRunning`. Add the 1.1 example of an HTTP answer (3(c), nine lines). Change the fact in section 5 to: "A push that is dropped while it waits for the store may be on the buffer. Tell an outside caller that the result is not known." (F1, F3, line 12)
2. **The position of a present state.** (1.5, 5, choice 11.) `present_state` returns `Present`. `Present::from(stream)`: the graph takes the position, for state in the component's own store. `Present::at(position, stream)`: for state in an outside system. Add `Outputs::position(port) -> Position`. Say that a source's `present_state` runs beside `run`. Add an example with a table. (B4)
3. **A setting with no mark.** (1.9, choice 14.) No mark: the component begins again. Marks: `live`, and `keeps_data`. Remove the mark `data`. Write `min` of `AtLeast` as the example: from 100 to 200, the old rows are wrong. (G6, rule 61; the code of today has the same default)
4. **`loses`.** `fn loses(change: &Planned<'_, Self::Settings>) -> Result<Loses>` with the old and new settings and what changed at the inputs, transforms and way to start. An error says "I cannot take this change", with the reason. (rules 23 and 61, line 96)
5. **`ports`.** `fn ports(settings: &Self::Settings, ports: &mut Ports) -> Result<()>`. Add `.schema(..)` on an OUT port, and explain `Ports::inputs()`: "one IN port for each input of the definition". Add what a component needs: `Need::Index`, `Need::PersistentState`, `Need::Identity`, and `#[setting(secret)]`. (C3, C7, K4, K5)
6. **A provider and several IN ports.** The graph asks once for each IN port. `Wanted` becomes `{ port, labels }`. A model says its labels in `ports`. Say how many changes make one record of starting data. (B3, line 69)
7. **`on_change`.** Move it out of "an object of the program's own". It is an entry with code. Say that `with_reaction("email", on_change(..))` on the builder gives the code again after a restart, also when the entry comes from the store. (L5, rules 29 and 45)
8. **The default present state is empty.** (Choice 12.) Remove the run of `step` over the inputs. Say it in 1.2, and show it to a host (`gives_state`, and a line in the preview). (B4, line 83)
9. **Compile faults.** `Entry::input()` gets another name. The traits promise `Send`. `State::entries` returns a `'static` stream. `?` keeps the kind of a `PushError`, and `DoesNotFit` is permanent. `settings_changed(&self, ..)`. `Step::index()` becomes an owned handle from `Build`. `Build` gets `component_id` and `instance_id`. (section 4)
10. **Where the code lives.** (Choice 25.) The traits are in `drasi-contracts`, and `drasi-plugin-sdk` re-exports them. The kit has two parts: scripted components, which need only the contract, and `TestGraph`, which needs `drasi-lib`. (plan 5.1; the check for publish cycles)
11. **YAML.** Remove `shop.orders`. One shape for `graph`. Add `instance.retryLimit`. Add to 4.6: `bootstrap` on a source, `nodes` and `relations` of an input, `feedbackShutdown`, labels that become port names, the kinds of the program's input and results, `defaults.stateStore` in a logged graph. (K2, K6, P8, L1)
12. **A source with two OUT ports.** `out.push("orders", a).and("lines", b).with_state(..)`: one step. An empty push stores the values that go with it. (C6)
13. **State with names.** `state().map("rows")`. One flat space makes `entries::<f64>()` fail as soon as a component keeps a second sort of value.
14. **`withdraw` returns the put-back revision.** Add the list of `DrasiError` variants. (rules 22 and 53)
15. **Background work and services.** An optional `run(&self)` on a model and a reaction. A service is a component with only `run`. Put it in section 5, which says "four roles". (choices 15 and 24)
16. **What a host and an operator see.** `Reader.slow`. A sentence on a buffer of 1000 records: a burst or a load that is longer puts the reader in error, and a person starts it. Show the call. (S3, S4, B5)
17. **Text and examples.** The wrong `min` on a query in 3.1. The filter that drops deletes. The bad number that is retried. `record.id()` is the same only inside one epoch. `Webhook` posts starting data unless `bootstrap: none`. "The value of the switch is stored, but it is not a change and has no revision." `Error::retryable(..).after(duration)`. The rows that section 8 lacks (1.4 above). The names of 7.2.

### For the owner at his review

Only what no rule or decision settles.

**1. May a reaction send several records in one call?** `email` reads `big-orders`. The mail service takes 50 ms for a call. One call for each record is 20 records a second. If `big-orders` sends 100 a second, `email` falls off the buffer after some seconds and is in error.
- A. No. One record, one call, as C6 says. The user makes the buffer larger, or uses a faster service.
- B. Yes, for a reaction only. A step may take all the records that wait, up to a limit, and they are delivered together or not at all.
- C. Yes, for every component.

I would pick B. It changes C6 for a reaction, so the models change first.

**2. May a running graph change from memory to logged?** A user tries `orders`, `big-orders` and `email` in memory. Then the user writes `graph: { kind: logged, stateStore: disk }` and applies it.
- A. Refused. The user builds a new instance.
- B. Accepted. Every component begins again, as after a restart of the process.
- C. Accepted, and the components keep their data.

I would pick B: it needs no new behaviour. Tutorials move from memory to a store, so the case is real.

**3. Isolation groups.** Today a group of components can run in another process. The design says that a graph is in one process.
- A. They go.
- B. They stay, and each group is a graph of its own, with the network at its edge. In a logged graph each has its own line of writes.
- C. They stay in a memory graph only.

I would pick B. It fits "network only at the edge", but nothing says it today.

**4. Repeated writes from outside.** A shop sends the same order twice to an HTTP source, because it saw no answer. Today `admission` can keep receipts, and the second one is not added.
- A. This goes. The author of the source keeps the request ids in state.
- B. One word on a push: `.once(request_id)`.

I would pick A.

## What I could not confirm

- Nothing was compiled. The skeletons and signatures are from reading. The macro that splits one `impl` block in two is my proposal, and I did not try it.
- I did not run a model for Fix 2 or for choice 12. Fix 2 moves the position of a loading reader forward when the answer comes. `mcg.qnt` takes the position when the streams are opened. A scratch model should show that nothing is lost.
- The line estimates on the new contract, and every number of speed. The example in question 1 is arithmetic.
- I read the two HTTP plugins, the Postgres source and the ABI in part, not whole. I did not read the two older pages about the API in full.
- The YAML "today" in 6.1 was not given to the compiler of definitions.
- That no component outside this repository uses the `service` role.
- If each transform kind needs the element index. If one does, it cannot run on an OUT port of a source without a store.
- Changes to files in the repository were there before me. I changed nothing in it.
