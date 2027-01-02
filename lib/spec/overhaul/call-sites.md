# Call sites: how DrasiLib reads when you use it

Examples first. **The components of section 1 compile, and run in tests against a stand-in for the graph. The Continuous Query and the scripted test components are written on this contract, and the runner of the graph (`graph-runner/`) runs it. The examples of a host (3.1) and the definitions of section 4 run in tests of DrasiLib as they stand here. Two things of sections 3 and 4 are not built yet: `add_plugins` (3.2), and a memory graph that keeps the state of a component on disk (4.2). No plugin uses the contract yet.** Section 5 has the signatures, section 7 the choices that the rules did not settle, and section 9 the questions for the owner.

The running example: `orders` is a source. `big-orders` and `rush-orders` read `orders`, and `all-orders` reads both. `audit` also reads `orders`. `email` reads `big-orders`. `disk` is a state store.

| | Today | On this page |
|---|---|---|
| Smallest source | about 650 lines, 3 files | 29 lines |
| Smallest continuous model | 351 lines | 29 lines |
| Smallest reaction | 199 lines | 33 lines |

The counts on this page are whole files, with settings and ports, as `rustfmt` writes them.

## 1. Writing a component

Five things to know:

- A component is Running when it is started. Its switch says if data may pass.
- A record holds one or more changes that have one cause.
- Work methods take `&self`. What a component must remember goes into its state, so that an error can undo it.
- A hook that has nothing to do is not written.
- The same code runs in a memory graph, in a logged graph, inside a program and in a plugin.

Two words for the start of a reader. The **present state** is what a sender gives: what it holds now, on one of its OUT ports. **Starting data** is what a reader gets when it starts: the present state of each of its inputs, or the data of a bootstrap provider.

A plugin is one library crate. The code goes into `src/lib.rs`, and `cargo build` makes the file that a host loads:

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
drasi-plugin-sdk = "*"

[dev-dependencies]
drasi-test-graph = "*"
```

### 1.1 The smallest source

```rust
use drasi_plugin_sdk::prelude::*;

/// Sends one new order at each interval.
#[derive(Settings)]
pub struct Counter {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
}

#[component("example/counter")]
impl Source for Counter {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms)).await;
            last += 1;
            let order = Node::new("Order", last.to_string()).set("total", last * 10);
            out.push("orders", Change::insert(order))
                .with_state("last", last)
                .await?;
        }
    }
}
```

- The graph calls `run` when the component starts, and drops it at an `await` before the component stops or pauses.
- `push` never waits for a reader. In a memory graph it returns at once. In a logged graph it returns when the store has the record.
- `.with_state("last", last)` stores the value with the push, both or neither. A push of an empty list sends nothing and still stores the value.
- `out.push("orders", a).and("lines", b)` sends to two ports in one step. The same port twice in one step is refused.
- A node can have several labels: `Node::new("User", "1").and_label("Staff")`. A relation has one.
- A change can say when it happened: `Change::insert(order).at(time)`. A live change without a time gets the Graph Time of the push. Starting data has the time of the real change if that is known, and otherwise the time 0, so that a new record always updates it. No change gets the time of the change beside it.
- A push has one Source Time, on every port of it: the time of its first change. `record.source_time()` gives it to the reader.
- `set` takes the values of the program: numbers, texts, bool, lists, JSON, dates and maps.

```rust
let order = Node::new("Order", "7")
    .set("placed", placed) // a chrono type, a `GraphTime` or a `SourceTime`
    .set("lines", lines); // a map with texts as its keys
```

- An IN port and an OUT port of one component have two names. So have two settings. A port for notices (1.8) can have the name of an input: a user names the inputs, and the author names the notices.

How `run` ends:

| `run` returns | What happens |
|---|---|
| the refusal of a push, because the switch is off | The component does not fail. The graph calls `run` again when the switch is on. |
| `Ok(())` | The component stays Running and sends nothing more. No state says that a source has ended. |
| any other error | The component fails, and the graph starts it again up to its limit. |

The switch does not end `run`. A push while it is off is refused with the reason, and the source decides. This is how a web source tells its caller:

```rust
match out.push("events", changes).await {
    Ok(()) => Response::status(204),
    Err(PushError::SwitchedOff(why)) => Response::json(503, &why).header("Retry-After", "5"),
    Err(PushError::DoesNotFit { place, reason }) => {
        Response::json(422, &format!("{place}: {reason}"))
    }
    Err(_) => Response::status(503),
}
```

- `Outputs` is `Clone`, so a task can hold it. A task that you start must end when `run` ends: use a `JoinSet`, which stops its tasks when it is dropped.
- A push that is dropped while it waits for the store may be on the buffer. Tell an outside caller that the result is not known.
- `run` must not block its thread.

### 1.2 The smallest continuous model

```rust
use drasi_plugin_sdk::prelude::*;

/// Passes on each order whose `property` is at least `min`.
#[derive(Settings)]
pub struct AtLeast {
    /// The property to look at.
    property: String,
    /// The smallest value that is passed on.
    min: f64,
}

#[component("example/at-least")]
impl ContinuousModel for AtLeast {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let one = |order: &Change| match order.number(&self.property) {
            Some(value) if value >= self.min => order.clone(),
            _ => Change::delete(order.id()),
        };
        let changes: Vec<Change> = record.changes().iter().map(one).collect();
        step.push("out", changes)?;
        Ok(())
    }
}
```

- An order that falls below `min` goes on as a delete, so a reader drops it. A reader that never had the order gets a delete that changes nothing.
- A step sends at most one record to each OUT port. A second push to the same port is an error, also when the first was empty.
- What a step pushes for starting data goes nowhere. What a component makes of its starting data goes into its state, and its readers get it as its present state (1.5). `record.is_starting_data()` tells the two apart.
- All records of one step have one Source Time, that of the record that the step was for, also when a change in them names another time. A change without a time gets that time too, and not the Graph Time.
- This component has no `present_state` (1.5), so its readers get nothing of what it made of its starting data, and a reader that starts from it starts empty. A host can see that: `component("rush-orders").await?.gives_state` is `false`, and a preview says "`all-orders` starts empty from `rush-orders`".

- A change reads the same before and after. `change.before()` is the item as it was, with the calls of the change: `number`, `whole_number`, `text`, `boolean`, `date_time`, `get`, and `to` for a type of the author. A getter gives `None` for a value of another type.

```rust
let grew = |change: &Change| {
    let before = change.before().and_then(|order| order.number("total"));
    change.number("total") > before
};
```

### 1.3 The smallest reaction

```rust
use drasi_plugin_sdk::prelude::*;
use tokio::{fs::File, io::AsyncWriteExt};

/// Writes each record as one line of a file.
#[derive(Settings)]
pub struct OrderLog {
    /// The file to write to.
    path: String,
}

#[component("example/order-log")]
impl Reaction for OrderLog {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        let line = format!(
            "{} {}\n",
            record.id(),
            serde_json::to_string(record.changes())?
        );
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(&self.path)
            .await?;
        file.write_all(line.as_bytes()).await?;
        file.flush().await?;
        Ok(())
    }
}
```

- Outside of the graph a change is plain JSON, here and in `Change::to`: a date is a text such as `2026-12-30T10:00:00Z`. JSON that comes from outside makes plain values only, and an unknown name in a written change is refused.
- `Ok(())` says "delivered". A reaction that wants to drop a record returns `Ok(())` too. The graph never skips one.
- An error undoes the step and the component is Failed. The graph starts it again up to its limit, and it goes on from the same record.
- A reaction also gets the present state of its inputs when it starts, unless its entry says `bootstrap: none`.

A reaction that calls an outside system waits for it and tries again inside its step, with `retry`:

```rust
/// Posts each record to a web address.
#[derive(Settings)]
pub struct Webhook {
    #[setting(keeps_data)]
    url: String,
    #[setting(secret, keeps_data)]
    token: Secret,
    #[setting(skip)]
    http: Option<reqwest::Client>,
}

#[component("example/webhook")]
impl Reaction for Webhook {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        self.http = Some(reqwest::Client::builder().build()?);
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        retry(Duration::from_secs(60), || self.post(&record)).await
    }
}

impl Webhook {
    async fn post(&self, record: &Record) -> Result<()> {
        let http = self
            .http
            .as_ref()
            .ok_or_else(|| Error::permanent("not started"))?;
        let post = http.post(&self.url).bearer_auth(self.token.reveal());
        let post = post.header("Idempotency-Key", record.id().to_string());
        let status = post.json(record.changes()).send().await?.status();
        match status.as_u16() {
            200..=299 => Ok(()),
            429 => Err(Error::retryable(status).after(Duration::from_secs(5))),
            500.. => Err(Error::retryable(status)),
            _ => Err(Error::permanent(status)),
        }
    }
}
```

- `retry` waits a little longer each time. It ends at success, at a permanent error or at the time limit. The buffer fills meanwhile. It gives back what its closure returns.
- A record can come again after a step that ended, when a stop falls before the graph has its result. An effect that must not repeat needs a key that the outside system checks. `record.id()` is that key: it is the same when the record comes again. After a component begins again, its records have new ids.
- `Secret` is the type of a secret. `reveal()` gives its text, and nothing else does: it never shows in `Debug`, in an error or in a schema. A setting of this type is a secret, with or without the mark, and the mark on any other type is refused.
- `ports` is called before the secrets are read, and a secret holds a stand-in there. So the ports of a component cannot depend on a secret.

`?` makes an error of a library one that can pass. A wrong "try again" costs a few tries, and a wrong "never" costs a person. Say `permanent` where you know that it stays:

```rust
async fn rate(rates: &Rates, currency: &str) -> Result<f64> {
    let answer = retry(Duration::from_secs(60), || rates.rate(currency)).await?;
    let rate = answer.parse().map_err(Error::permanent)?; // a wrong text stays wrong
    Ok(rate)
}
```

An error of `anyhow` does not fit `?`. `open("orders").map_err(Error::from_anyhow)?` takes it, with its causes. A refused push in it stays what it was.

### 1.4 A bootstrap provider

```rust
use drasi_plugin_sdk::prelude::*;
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, BufReader},
};
use tokio_stream::wrappers::LinesStream;

/// Gives the orders of a text file, one `id,total` on each line.
#[derive(Settings)]
pub struct OrderFile {
    /// The file to read.
    path: String,
}

#[component("example/order-file")]
impl BootstrapProvider for OrderFile {
    async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        if !request.wants("Order") {
            return Ok(ChangeStream::empty());
        }
        let lines = BufReader::new(File::open(&self.path).await?).lines();
        Ok(ChangeStream::from(
            LinesStream::new(lines).map(|line| order(&line?)),
        ))
    }
}

fn order(line: &str) -> Result<Change> {
    let (id, total) = line
        .split_once(',')
        .ok_or_else(|| Error::permanent("a line is `id,total`"))?;
    let total: f64 = total.parse().map_err(Error::permanent)?;
    Ok(Change::insert(Node::new("Order", id).set("total", total)))
}
```

- The graph asks the provider once for each IN port of the reader, and `request.port` names the port. Each record then comes through that port. `wants` reads the labels that the port asked for (1.8). Only a provider sees the labels: an input gives its whole present state, as it gives every change.
- The data goes to the reader as it is, with no transform.
- An error of `provide`, or in its stream, fails the reader. The cause names the provider.

### 1.5 A continuous model that keeps state

```rust
use std::collections::BTreeMap;

use drasi_plugin_sdk::prelude::*;

/// The running total of each customer.
#[derive(Settings)]
pub struct CustomerTotals {}

#[component("example/customer-totals")]
impl ContinuousModel for CustomerTotals {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders");
        ports.output("totals").schema(Schema::row("CustomerTotal"));
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let mut orders = step.state().map("orders"); // the customer and the total of each order
        let mut totals = step.state().map("totals"); // how many orders a customer has, and their sum
        let mut changed = BTreeMap::new();
        for order in record.changes() {
            // What the order added before goes, also when its customer is another one now.
            let before: Option<(String, f64)> = orders.get(order.id()).await?;
            let now = order.text("customer").zip(order.number("total"));
            match now {
                Some(now) => orders.put(order.id(), now).await?,
                None => orders.remove(order.id()).await?, // a delete says only the id
            }
            let before = before
                .iter()
                .map(|(customer, total)| (customer.as_str(), -1, -total));
            let now = now.map(|(customer, total)| (customer, 1, total));
            for (customer, one, part) in before.chain(now) {
                let (count, sum): (i64, f64) = totals.get(customer).await?.unwrap_or_default();
                let total = (count + one, sum + part);
                match total {
                    (0, _) => totals.remove(customer).await?, // no order is left
                    _ => totals.put(customer, total).await?,
                }
                changed.insert(customer.to_owned(), total);
            }
        }
        let rows = changed.iter().map(|(customer, total)| match total {
            (0, _) => Change::delete(customer),
            (_, sum) => total_of(customer, *sum),
        });
        step.push("totals", rows.collect::<Vec<_>>())?;
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        let totals = state.map("totals").entries::<(i64, f64)>();
        Ok(Present::from(
            totals.map_ok(|(customer, (_, sum))| total_of(&customer, sum)),
        ))
    }
}

fn total_of(customer: &str, sum: f64) -> Change {
    Change::update(
        Row::new(customer)
            .set("customer", customer)
            .set("total", sum),
    )
}
```

- A customer without an order has no total: the row goes, and the state forgets the customer. Without the count, `ann` would stay for ever with a total of 0.
- The read, the state and the push are one transaction. There is nothing to begin or commit.
- `present_state` is the author's whole part in starting a reader. `state` is the state at the moment of the call, and the graph takes the position of that moment.
- `Present::from(..)` and `Present::of(..)` alone are for a state that the graph keeps for the component, as here. A source that reads an outside system must add `.as_of(position)` (1.6): without it a change can arrive twice or not at all.
- A record can come a second time with the same id, when a stop falls between the end of a step and the graph taking its result. The state that the graph keeps counts it once, so the totals here stay right. An effect outside the graph can happen twice (1.3).
- What `step` pushes for starting data goes nowhere (1.2). The totals of the starting data are in the state, and a reader gets them from `present_state`.
- A present state is checked against the schema of its port, as a push is.
- When `present_state` returns an error, or its stream does, the reader fails and not the sender. If `customer-totals` cannot give its totals to `email`, then `email` is Failed, with `customer-totals` in the cause. The sender and its other readers go on.
- A step can use several maps at once. `entries` goes through a map, in a step too, with what the step has written so far: `orders.entries::<(String, f64)>()`. It goes in the order of the keys.
- `present_state` answers from `state` only, which is the state as it was when the reader took its place. A component that gives a present state keeps what it gives in its state. The graph gives no snapshot of an index store, so do not read the index there. Only a source whose state is in an outside system reads that system instead (1.6).
- The stream may be dropped before its end. That is the sign to clean up.
- `Present::of(list)` gives a list that the author already has, and `ChangeStream::of(list)` does the same for a bootstrap provider.
- An OUT port that carries events has no present state. The component says so in `ports`: `ports.output("alerts").without_present_state()`. The graph then does not ask for it, and a reader of that port starts empty. The calls of a port chain: `ports.output("orders").schema(a).schema(b)`.
- A stored value keeps its type: a date comes back as a date. A whole `Change` or `Item` can be stored too. A `Value` keeps its type there too, alone or inside a type of the author. A value that cannot be stored is an error that names its key.
- A source writes maps and removes values in the same words. `let mut state = out.state_to_write()` has the calls of `step.state()`, and `out.push("orders", order).and_state(state).await?` stores it all with the push.

The sender names the label of its rows, in the schema of its OUT port. Every reader gets it with each record, starting data too:

```rust
for total in record.changes() {
    if let Some(label) = record.row_label() {
        lines.push(format!("{label} {}", total.id())); // "CustomerTotal ann"
    }
}
```

- `record.schema()` is all that the sender says of its OUT port. It is empty when the sender says nothing, and for a notice.
- A query needs the label to match a row. `MATCH (b:BigOrder)` finds the rows of `big-orders` when its setting `result.label` is `BigOrder`. A query refuses a row without a label.
- All rows of one OUT port have one label.
- In a query that reads it, a row is a node. Its id is the key that the sender gave it, here the customer. So an update or a delete finds the same node.

### 1.6 A source whose state is in an outside system

`OrderDb` stands for the client of a database. It is the author's.

```rust
use drasi_plugin_sdk::prelude::*;

#[derive(Settings)]
pub struct TableSettings {
    url: String,
    #[setting(secret, keeps_data)]
    password: Secret,
}

/// Sends each change of the table `orders`, and gives the table as its present state.
pub struct OrderTable {
    settings: TableSettings,
    /// The name under which the database keeps its log for this source.
    place: String,
    /// The end of the log when the source started.
    end: u64,
    db: Option<OrderDb>,
}

#[component("example/order-table")]
impl Source for OrderTable {
    type Settings = TableSettings;

    fn ports(_: &TableSettings, ports: &mut Ports) -> Result<()> {
        ports
            .output("orders")
            .schema(Schema::node("Order").property("total", PropertyType::Float));
        Ok(())
    }

    fn build(settings: TableSettings, build: &Build) -> Result<Self> {
        let place = build.component_id.to_string();
        Ok(Self {
            settings,
            place,
            end: 0,
            db: None,
        })
    }

    async fn start(&mut self) -> Result<()> {
        let db = self.open().await?;
        // Before any reader can ask for the table: from here on the database keeps its log.
        db.keep_log_for(&self.place).await?;
        self.end = db.end_of_log().await?;
        self.db = Some(db);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let db = self.db()?;
        // The graph has no place for a source that is new or begins again.
        let from: u64 = out.state().get("log").await?.unwrap_or(self.end);
        let Some(mut log) = db.log_after(from).await? else {
            // It never comes back, so the graph must not try again.
            let gone = format!("the database has no log after {from} any more");
            return Err(Error::permanent(gone));
        };
        while let Some(commit) = log.next().await {
            let commit = commit?;
            out.push("orders", commit.changes)
                .as_of(commit.end)
                .with_state("log", commit.end)
                .await?;
            db.has_read(&self.place, commit.end).await?; // the graph has it
        }
        Err(Error::retryable("the log of the database ended"))
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        let table = self.db()?.read_all().await?; // one read, as the table is at `table.at` in the log
        Ok(Present::from(table.rows).as_of(table.at))
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        if data == Data::Keep {
            return Ok(());
        }
        // It leaves the graph. An object that has never started has no database yet.
        let db = match self.db.take() {
            Some(db) => db,
            None => self.open().await?,
        };
        db.keep_no_log_for(&self.place).await
    }
}

impl OrderTable {
    async fn open(&self) -> Result<OrderDb> {
        OrderDb::open(&self.settings.url, self.settings.password.reveal()).await
    }

    fn db(&self) -> Result<&OrderDb> {
        self.db
            .as_ref()
            .ok_or_else(|| Error::permanent("not started"))
    }
}
```

The source says one number: where its data stands in the log of the database. It says it with `as_of` on the starting data and on every push.

- On one port each push says a number, or none does. The first push or the first starting data decides.
- The number never goes down. The same number again is allowed, for one commit in several pushes. Any other push is refused with `PushError::WrongPosition`, which names the port and both numbers.
- `start` asks the database to keep its log and takes the end of it, before `run` and before a reader can ask for the table. Without it, `run` could begin after a change that the table does not have.
- `run` goes on from the place that the graph keeps. A source that is new, or that begins again, has none, and begins at the end that `start` took. Its readers get the table as it is now. A reader with `bootstrap: none` gets only what comes from now on.
- After a push is accepted, the source tells the database how far it has read (`has_read`), so that the log does not grow for ever. `Data::Erase` tells it to keep nothing more. It can come to an object that has never started: the switch of `orders` is off, or the process that started it has ended. So `dispose` opens the database by itself then.
- The database can lose the log all the same, for example when it was told to keep one day and `orders` was stopped for a week. `run` then ends with an error that the graph does not retry. The changes in between are lost, so the way out is for a person: `core.update_component("orders", |entry| entry).begin_again("orders").await?`. The source begins at the present end, and its readers load the table again.

The graph does the rest. When `big-orders` starts:

1. Before the graph calls `present_state`, it puts `big-orders` at the end of the buffer of `orders`. From then on no record leaves the buffer because `audit` has passed it. A push at a full buffer still drops the oldest record.
2. The table comes with its number, such as 25. `big-orders` skips every record of `orders` at or before 25, also one that `run` pushes later. So it gets the table, and then exactly the changes after it.
3. `big-orders` can lose its place while it loads, and a person then starts it again. It happens when a push at a full buffer drops a record that `big-orders` has not passed: a larger buffer makes this less likely. It also happens when the table is older than what `orders` had pushed before step 1: one read of the table, made after the call, is never older.

- `present_state` of a source runs beside `run`, which goes on pushing.
- When `present_state` fails, the reader that asked fails, with `orders` in the cause. `orders` goes on.
- A push to several ports has one number for all of them.
- The rows of the table have no time here, so they have the time 0. A query with `drasi.trueFor` then counts such a row as true since the beginning, so its row comes at once at each start. A sender that knows the real time gives it with `.at(..)`.

### 1.7 A source that looks at its readers before it pushes

```rust
use drasi_plugin_sdk::prelude::*;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpStream,
};

/// Reads order numbers from a socket, and gives slow readers more room.
#[derive(Settings)]
pub struct OrderFeed {
    /// The address to read from.
    address: String,
    /// The most records that the buffer may grow to.
    #[setting(default = 100_000, keeps_data)]
    most: usize,
}

#[component("example/order-feed")]
impl Source for OrderFeed {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut lines = BufReader::new(TcpStream::connect(&self.address).await?).lines();
        let orders = out.port("orders")?;
        while let Some(id) = lines.next_line().await? {
            if orders.would_lose_a_reader() && orders.size() < self.most {
                orders.resize((orders.size() * 2).min(self.most)).await?;
            }
            if orders.readers().iter().any(|reader| reader.slow) {
                sleep(Duration::from_millis(10)).await;
            }
            out.push("orders", Change::insert(Node::new("Order", id)))
                .await?;
        }
        Err(Error::retryable("the socket closed"))
    }
}
```

To slow down is this author's choice. The graph never makes a sender wait for a reader. `out.port(..)` refuses a name that the component has not declared, once, with that name in the error. So the calls of a port have no such error.

### 1.8 A component with delayed work

```rust
use drasi_plugin_sdk::prelude::*;

/// Reports an order that is not paid in time.
#[derive(Settings)]
pub struct Unpaid {
    /// How long a customer has to pay, in milliseconds.
    within_ms: u64,
}

#[component("example/unpaid")]
impl ContinuousModel for Unpaid {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders").labels(["Order"]);
        ports.input("payments").labels(["Payment"]);
        ports.notice("overdue");
        ports.output("unpaid");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        match record.port() {
            "orders" => {
                let at = step.graph_time() + Duration::from_millis(self.within_ms);
                for order in record.changes() {
                    step.state().map("unpaid").put(order.id(), at).await?;
                    step.notify_at("overdue", order.id(), at).await?;
                }
            }
            "payments" => {
                for order in record
                    .changes()
                    .iter()
                    .filter_map(|payment| payment.text("order"))
                {
                    step.state().map("unpaid").remove(order).await?;
                    step.withdraw_notice("overdue", order).await?;
                }
            }
            "overdue" => {
                let now = step.graph_time();
                let mut late = Vec::new();
                for notice in record.changes() {
                    let mut unpaid = step.state().map("unpaid");
                    let due: Option<GraphTime> = unpaid.get(notice.id()).await?;
                    if due.is_some_and(|due| due <= now) {
                        unpaid.remove(notice.id()).await?;
                        late.push(Change::insert(Row::new(notice.id())));
                    }
                }
                step.push("unpaid", late)?;
            }
            other => return Err(Error::permanent(format!("no port `{other}`"))),
        }
        Ok(())
    }
}
```

- A notice comes back as a record through the port `overdue`, and its change has the key that was asked for. Its time is the time that was asked for. `record.is_notice()` is true for it. A second notice with the same key replaces the first.
- A notice says "look at your due work". One that a step withdrew may still come once, and the component must then find nothing to do. That is why `Unpaid` keeps each unpaid order in its state, and looks there first.
- The notices that a component has asked for are kept and lost together with its state. They survive a stop and a failure, and they go when the component begins again.
- A time that has already passed is allowed. The notice comes as soon as the component can take a record.
- A notice that is asked for while starting data is loaded comes after the load.
- A notice passes through the join as every input does. With a window of zero, the default, nothing waits for it.
- `labels` selects only what a bootstrap provider gives: `request.wants("Order")` in 1.4. From an input the component gets the whole present state of the port, as it gets every change of it. A component that wants only some of them looks, or the port has a transform.
- Every record names its port, starting data too. So starting data can never look like a notice. When a component takes the names of its inputs from the definition, a user can name an input `overdue` too. Then `record.is_notice()` tells the two apart, and a component with `ports.inputs()` asks that and not the name.

### 1.9 The six hooks

`start` in 1.3 and 1.6 is a hook. All have the same form, and each answers with success or an error. The graph sets the state.

| Hook | Called |
|---|---|
| `initialize` | once for each object, before its first start |
| `start` | at each start, before `run` and the first step |
| `pause`, `resume` | around a change that the graph makes to a running component |
| `stop` | after the drain: the component is Stopping, the flow drains, `stop` is called, the component is Stopped. After a failure, and when a change says `.stop_at_once()`, there is no drain. |
| `dispose` | once, at the end. `Data::Erase` says that the component leaves the graph, so its outside data goes too. |

- Before a hook is called, `run`, the step and each call of `present_state` have ended. So `run` begins again after a pause.
- An object that panics, or whose hook is cut off at its deadline, is damaged. It is never started again: a start builds a new one.

### 1.10 What a change of the settings loses

Each field of the settings is one setting. How a user writes it:

- The name is in camel case: `every_ms` is `everyMs`.
- A setting with no default must be given, unless its type is `Option<..>`.
- A setting that does not exist is refused, and so is a value that does not fit. The refusal names every fault at once, each with its place, such as `config.joins[1].keys`. It never shows the value of a secret.
- A secret has the type `Secret`, or `Option<Secret>`. It has no default, because the schema would show it (1.3).
- A `GraphTime` or a `SourceTime` as a setting is written as a text: `2027-01-01T00:00:00Z`.
- Two fields that give one written name are refused when the code is compiled.
- The type of a setting has `serde::Deserialize`, `schemars::JsonSchema` and `PartialEq`. The usual types have them. An author who writes a type of their own derives the three, and needs `serde` and `schemars` in its `Cargo.toml`.

Marks answer for most components:

| Mark | What a new value does |
|---|---|
| none | The component begins again. `min` of `AtLeast` goes from 100 to 200, and what it sent before is wrong. |
| `keeps_data` | A new object, which goes on with the data. A new `token` of `Webhook`. |
| `live` | The running object gets it, through `settings_changed`. A component with a `live` setting and no `settings_changed` is refused. |

When several settings change, the greatest loss counts.

**New settings that change the ports of a component lose its data, whatever the marks say.** The graph takes them as a removal and an addition. An example is a report with a list of `tables`, one OUT port for each (1.11): one more table, and the report begins again, and so do its readers.

A `live` setting is kept in a `Live<T>`, because `settings_changed` has only `&self`:

```rust
#[derive(Settings)]
pub struct CounterSettings {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, live)]
    every_ms: u64,
}

/// Sends one new order at each interval, which can change while it runs.
pub struct LiveCounter {
    every_ms: Live<u64>,
}

#[component("example/live-counter")]
impl Source for LiveCounter {
    type Settings = CounterSettings;

    fn build(settings: CounterSettings, _: &Build) -> Result<Self> {
        let every_ms = Live::new(settings.every_ms);
        Ok(Self { every_ms })
    }

    fn ports(_: &CounterSettings, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn settings_changed(&self, new: CounterSettings) -> Result<()> {
        self.every_ms.set(new.every_ms);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms.get())).await;
            last += 1;
            out.push(
                "orders",
                Change::insert(Node::new("Order", last.to_string())),
            )
            .with_state("last", last)
            .await?;
        }
    }
}
```

- `settings_changed` runs beside the `run` of a source, so `run` reads the setting each time that it needs it. In a model and a reaction it runs between two steps, and a step has one value from its beginning to its end when it reads it once.
- An error of `settings_changed` says that the component does not take the new settings. The component is then Failed, and the way out is another definition or a new object (3.2).
- A setting that was already used for something that stays cannot be `live`. `withinMs` of `Unpaid` (1.8) is one: the notices are asked for with the old value, and `settings_changed` has no step in which it could move them.

An author who checks more than the types does it in `ports`, and names every fault too:

```rust
fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
    let mut faults = Faults::default();
    for (number, table) in settings.tables.iter().enumerate() {
        if table.is_empty() {
            faults.add(format!("config.tables[{number}]"), "the name is empty");
        } else {
            ports.output(table);
        }
    }
    if settings.low > settings.high {
        faults.add("config.low", "it is above `high`");
    }
    faults.into_result()
}
```

For one fault, `Err(Error::at("config.low", "it is above high"))` is enough.

A component that must look at the values, or at a change of its inputs and transforms, answers itself. It gets the settings as the user wrote them, with the reference to a secret and not its value. So a new value behind the same reference is no change here. `change.instance_id` and `change.name` say which component is asked:

```rust
fn loses(change: &Planned<'_, WindowSettings>) -> Result<Loss> {
    if change.new.seconds > change.old.seconds {
        return Err(Error::permanent("a window can only get shorter")); // the change is refused
    }
    Ok(if change.inputs_changed {
        Loss::Data
    } else {
        Loss::Object
    }) // Object: a new object, data kept
}
```

### 1.11 What a component needs

```rust
fn ports(settings: &ReportSettings, ports: &mut Ports) -> Result<()> {
    ports.inputs(); // one IN port for each input of the definition
    for table in &settings.tables {
        ports.output(table);
    }
    ports.needs(Need::StateStore); // a store on disk
    ports.accepts(Need::Identity); // used when the definition gives one
    Ok(())
}
```

`ports.inputs()` gives a port that stands for each of those inputs, and `ports.input(name)` beside it speaks of one of them. A query over `left` and `right` says which labels it wants from a bootstrap provider:

```rust
ports.inputs().labels(["Order"]); // each input wants orders
ports.input("right").labels(["Customer"]); // but `right` wants customers
```

What `input` says takes the place of what `inputs` says for that input. A name that the definition does not give is refused, with its place: `ports.right`. When a setting names the port, `.named_at("config.labels.right")` gives the refusal that place.

A component without what it needs waits, and the list of what needs fixing names it. An index store and an identity are there only for a component that asked for them here.

The archive of an index store has the old versions of the elements, and it only grows. So it is a need of its own, `Need::Archive`. The query asks for it exactly when its text uses a function over the past.

### 1.12 Giving components to DrasiLib

```rust
// In a plugin. The whole boundary is behind this line.
drasi_plugin_sdk::export_plugin!(Counter, AtLeast, Webhook, OrderFile);
```

```rust
// In a program. The same types.
let core = DrasiLib::builder()
    .with_component::<Counter>()
    .with_component::<AtLeast>()
    .with_definition_file("orders.yaml")
    .build()
    .await?;
```

## 2. Testing a component

Two ways: one component alone, and a whole graph.

### 2.1 One component alone

This exists: `LoneComponent`, in `drasi_contracts::contract::testing`, with the feature `test-support`. It stands in for the graph, and the test does what the graph does. What the graph refuses, it refuses too: a step before the start or after a failure, a port that the component does not have, a push or a present state that does not fit.

```rust
let mut model = LoneComponent::started::<CustomerTotals>(json!({})).await?;

model.step("orders", order("1", 250)).await?;
let again = model.record("orders", order("2", 20));
model.step_not_taken(again.clone()).await?; // the step ended, and nothing of it is kept
model.step_record(again).await?; // the same record, with the same id

// Starting data sends nothing. It is in the present state.
model.load("orders", order("3", 5)).await?;
assert_eq!(model.side().sent("totals").len(), 2);
let (_, totals) = model.present_state("totals").await?;
assert_eq!(totals[0].number("total"), Some(275.0));

model.stop(StopMode::Drain).await?;
model.start().await?;

let mut unpaid = LoneComponent::started::<Unpaid>(json!({ "withinMs": 1000 })).await?;
unpaid.step("orders", order("1", 250)).await?;
unpaid.step_notice("overdue", "1").await?; // one that comes too early
assert_eq!(unpaid.side().sent("unpaid"), []);
unpaid.advance(Duration::from_secs(1)).await?; // brings each notice that is due
assert_eq!(unpaid.side().sent("unpaid").len(), 1);

let loss = unpaid.change_settings(json!({ "withinMs": 500 })).await?;
assert_eq!(loss, Loss::Data); // no mark: it began again, and is started
unpaid.pause().await?; // no record, no notice, and each push of a source is refused
unpaid.resume().await?;
unpaid.dispose(Data::Erase).await?; // stops it, and erases its state

let source = LoneComponent::started::<Counter>(json!({ "everyMs": 1 })).await?;
source.run_until("orders", 3).await?; // an error when `run` ends before
assert_eq!(source.side().sent("orders")[2].id(), "3");
```

`of::<C>(settings)` builds one that is not started. `rebuild(settings)` makes a new object that keeps the data, and `begin_again(settings)` one without it. Both leave the start to the test. New settings that change the ports need `begin_again`: the data goes (1.10), and `rebuild` refuses them. When the new object cannot be built, the old one is still there. A test of `loses` needs no object:

```rust
assert_eq!(loses::<AtLeast>(&old, &new, false, vec![])?, Loss::Data);
```

With an index store that the test supplies, each step is one session of the store: it begins before the step, is committed when the step succeeds, and is rolled back when the step fails or is dropped.

```rust
let mut query = LoneComponent::with_index::<Counted>(json!({}), index, session)?;  // an IndexHandle and its SessionControl
query.start().await?;

query.step("in", order("1", 250)).await?;                    // one live record
query.load("in", order("2", 20)).await?;
query.advance(Duration::ZERO).await?;                        // brings each notice that is due
```

More of what the kit does as the graph does it:

- `load(port, changes)` gives starting data in records of at most 100 changes. `starting_records(port, changes)` makes these records and leaves the steps to the test.
- A component that takes the inputs of the definition (`ports.inputs()`) needs their names: `LoneComponent::of::<Report>(settings)?.with_inputs(["orders", "payments"])?`.
- After a step, `run` or a hook fails, the component is Failed. Only `start` goes on from there, and it calls `stop` first.
- `graph.side().switch_off("maintenance")` turns the switch off: each push is refused with that reason, and no notice comes.
- `advance` brings each notice that is due. A component that asks at each notice for a new one at once would go on for ever, so `advance` ends with an error after 10,000.

A push is checked against the schema of its OUT port, with the same check as in a graph: the kind, each label, and the type of each property. A test says what the sender behind an IN port carries:

```rust
query.side().set_input_schema("big-orders", [Schema::row("BigOrder")]);
```

### 2.2 A whole graph

An author names one crate, `drasi-test-graph`. It runs the real graph through the public API of DrasiLib only, as a host does. A test file begins with `use drasi_test_graph::prelude::*;`.

```rust
#[tokio::test]
async fn passes_on_big_orders() -> Result<()> {
    let graph = TestGraph::of::<AtLeast>(json!({ "property": "total", "min": 100.0 })).await?;

    graph.send("in", order("1", 250)).await?;
    graph.send("in", order("2", 20)).await?;
    graph.settled().await?;

    assert_eq!(graph.sent("out"), [order("1", 250), Change::delete("2")]);
    Ok(())
}
```

```rust
fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}
```

`TestGraph::of` puts a test source on each IN port and a test reaction on each OUT port, and the component under test has the name `under-test`. The comparison leaves out the times that the graph stamps on a change without a time. `settled` waits until the graph has nothing more to do: it is `core.settled` and then `core.idle` (3.2). A component that takes its inputs from the definition gets them from the test, with `.with_inputs(["orders", "payments"])` before the `.await`.

A source, stopped and started again:

```rust
#[tokio::test]
async fn counts_and_goes_on_after_a_stop() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 })).await?;

    graph.wait_for("orders", 3).await?; // three records
    graph.core().stop_component("under-test").await?;
    graph.core().start_component("under-test").await?;
    let stopped_at = graph.sent("orders").len();
    graph.wait_for("orders", stopped_at + 1).await?;

    assert_eq!(graph.sent("orders")[3].id(), "4");
    let sent = graph.sent("orders");
    let last = sent.len().to_string();
    assert_eq!(sent.last().map(Change::id), Some(&*last));
    Ok(())
}
```

The same source in a logged graph, after a restart. `.logged()` gives the graph a store for its log that follows a script, and `restart()` is the next process of a host: it ends the instance, and begins another one with what the store has.

```rust
#[tokio::test]
async fn goes_on_counting_after_a_restart() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 }))
        .logged()
        .await?;

    graph.wait_for("orders", 3).await?; // three records
    graph.restart().await?;
    graph.wait_for("orders", 4).await?;

    assert_eq!(graph.sent("orders")[3].id(), "4");
    Ok(())
}
```

A larger graph is a definition, and any component of it can be a test component:

```rust
const THE_DEFINITION_ABOVE: &str = r#"
    version: 1
    sources:     { orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } } }
    reactions:   { audit: { kind: test.reaction/scripted, inputs: [orders] } }
"#;
```

Two lines make it a logged graph, with a store of the same kind:

```rust
const A_LOGGED_GRAPH: &str = r#"
    version: 1
    graph:       { kind: logged, stateStore: disk }
    stateStores: { disk: { kind: test.state-store/scripted } }
    sources:     { orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } } }
    reactions:   { audit: { kind: test.reaction/scripted, inputs: [orders] } }
"#;
```

The types of the author and real components come in with `with_component`, as on the builder of a host. Here the definition `SHOP` has four real queries:

```rust
let graph = TestGraph::from_yaml(SHOP);
let graph = graph.with_component::<ContinuousQuery>().await?;
```

A script that the first start must see is set before the start. `.not_started()` builds the graph and does not start it:

```rust
let graph = TestGraph::from_yaml(THE_DEFINITION_ABOVE)
    .not_started()
    .await?;
let orders = graph.script("orders");
orders.present_state_as_of(25, [order("1", 250)]);
graph.start().await?;
orders.push_as_of("out", 25, order("1", 250)).await?; // the starting data has it
orders.push_as_of("out", 30, order("2", 20)).await?;
graph.settled().await?;
assert_eq!(graph.sent("audit"), [order("1", 250), order("2", 20)]);
```

Each script is one line:

<!-- each line is in the tests -->
```rust
let audit = graph.script("audit");

audit.fail_next(Hook::Start, Error::retryable("not yet"));   // the graph tries again
audit.fail_next(Hook::Start, Error::permanent("never"));     // the graph does not
let gate = audit.hold(Hook::Stop);                           // gate.entered().await?, gate.release()

audit.fail_step(3, Error::permanent("no answer"));           // the third record from now
let gate = audit.hold_step();                                // the next step waits for the gate
audit.records_per_second(0);                                 // a reader that does not move
audit.full_speed();

graph.script("big-orders").push_when(|record| !record.is_late());
graph.script("history").provide([order("1", 250)]);          // a bootstrap provider
graph.script("orders").present_state([order("1", 250)]);
orders.present_state_as_of(25, [order("1", 250)]);           // the state of an outside system,
orders.push_as_of("out", 30, order("2", 20)).await?;         // and a push from its log (1.6)

graph.set_graph_time("2027-01-01T00:00:00Z".parse()?).await?;
graph.advance(Duration::from_secs(1800)).await?;
```

The Graph Time of a test graph begins at a fixed moment, 2020-01-01T00:00:00Z, and moves only when the test moves it, forward and never back. So no test depends on the day or on the speed of the machine. A record that a join holds back for its window waits until the test moves the time, and so does a drain of that component.

The store of a logged graph has a script too, under its name:

<!-- each line is in the tests -->
```rust
let disk = graph.script("disk");

disk.fail_write(2);                                          // the second write from now
disk.crash_at_write(3);                                      // the graph ends there, as in a crash: the store does not have write 3
disk.crash_after_write(3);                                   // the store has write 3, and the graph never heard it
disk.wait_crash().await?;                                    // for a source that sends by itself
let gate = disk.hold_write();                                // the next write waits: gate.entered().await?, gate.release()
let gate = disk.hold_stored();                               // the next answer "stored" waits: the store is behind
let writes = disk.writes();                                  // how many writes the store has applied
graph.restart().await?;
```

After a crash nothing goes on, so each wait of the test ends with an error at once, and `restart()` begins the next process. So a test can run one script once for each write: with `crash_at_write(1)`, then with `crash_at_write(2)`, and so on until a run has fewer writes. The old objects get their hooks also after a crash, so a test does not show what a component loses that it does only in `stop` or `dispose`. A restart keeps the scripts and what the test components have received. The Graph Time goes on, and can be some milliseconds later after each restart.

A reader that is too slow:

```rust
#[tokio::test]
async fn s3_a_slow_reader_is_failed_and_the_sender_goes_on() -> Result<()> {
    let graph = TestGraph::from_yaml(THE_DEFINITION_ABOVE).await?;
    let gate = graph.script("audit").hold_step();

    for id in ["1", "2", "3", "4"] {
        graph.script("orders").push("out", order(id, 10)).await?;
    }
    gate.release();
    graph.settled().await?;
    assert_eq!(
        graph.core().component("audit").await?.state,
        LifecycleState::Failed
    );

    graph.core().start_component("audit").await?;
    graph.settled().await?;
    assert_eq!(
        graph.core().component("audit").await?.state,
        LifecycleState::Running
    );
    Ok(())
}
```

`graph.core()` is the `DrasiLib` of the test, so a test asks what a host asks.

## 3. The host

### 3.1 Examples

Build from YAML:

```rust
let core = DrasiLib::builder()
    .with_plugins(&plugins)
    .with_definition_file("orders.yaml")
    .build()
    .await?;
core.start().await?;
```

Build in code, with a query:

```rust
let core = DrasiLib::builder()
    .with_plugins(&plugins)
    .with_definition_yaml("version: 1\nstateStores: { disk: { kind: drasi.state-store/application } }")
    .with_source("orders", Entry::kind("example.source/counter").setting("everyMs", 500))
    .with_continuous_model(
        "big-orders",
        Query::cypher("MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total")
            .input("orders")
            .state_store("disk"),
    )
    .with_state_store("disk", Arc::new(store))
    .build()
    .await?;
core.start().await?;
```

Change the graph, best effort:

```rust
core.update_component("orders", |entry| entry.setting("everyMs", 200)).await?;
core.apply(Request::merge(definition)).await?;
```

A definition can be applied in two ways, and the difference is large. `orders`, `big-orders` and `email` are in the graph, and the definition has only `audit`:

| | `core.apply(definition)` | `core.apply(Request::merge(definition))` |
|---|---|---|
| What it says | "This is the whole graph." | "Change these entries." |
| `audit`, which is new | is added | is added |
| `orders`, `big-orders`, `email`, which the definition does not name | **are removed, and their data is erased** | stay as they are |
| An entry that is in the graph and in the definition | gets the entry of the definition as a whole | the same: what the new entry leaves out is gone, its `inputs` and `ports` too |
| What is removed | everything that the definition does not name | only what its `remove` list names |

To change one setting and keep the rest of an entry, use `update_component`: its function gets the entry as it is. `preview` shows what each of them removes.

All-or-nothing, with a time limit:

```rust
let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;

match core.settled(change.revision).await?.ended {
    ChangeEnd::Applied => println!("in use"),
    ChangeEnd::PutBack { revision, reason } => println!("back as before, at {revision}: {reason}"),
    ChangeEnd::Replaced { by } => println!("a later change took its place: {by}"),
}
```

`core.withdraw(change.revision).await?` puts an open change back, and returns the revision that did it.

Say how a change stops what it stops. `big-orders` works on order 3, the orders 4 and 5 wait for it, and `email` reads it:

<!-- each line is in the tests -->
```rust
core.remove_component("big-orders").await?;                 // it finishes 3, 4 and 5, and `email` gets every result
core.remove_component("big-orders").stop_at_once().await?;  // both stop now: 3, 4 and 5 are lost, and the results on the way
```

With a new object for `big-orders` nothing is lost either way: with `.stop_at_once()` the step on order 3 is cut, and the new object does it again.

Read results:

```rust
let big = core.add_results_view("dashboard", ["big-orders"]).await?;

let now: Vec<Order> = big.rows().await?;
let mut changes = big.changes::<Order>();
while let Some(change) = changes.next().await {
    println!("{:?}", change?);
}
```

Send changes from the program:

```rust
core.add_source("orders", Entry::program_input()).await?;
core.input("orders")?.send(Change::insert(order)).await?;     // accepted, or refused with the reason
```

Run a function of the program for each change:

```rust
let mail = on_change(|change: RowChange<Order>| async move { send_mail(change).await })
    .input("big-orders")
    .bootstrap(Bootstrap::None);                              // no mail for the orders that are there already
core.add_reaction("email", mail).await?;
```

`Bootstrap` has the three values of the definition (4.3): `Bootstrap::Inputs`, which is the default, `Bootstrap::None` and `Bootstrap::Provider("history".into())`.

This works in both graphs. After a restart the entry comes from the store, and the builder gives the function again with the same call: `.with_reaction("email", mail)`. Without it `email` waits, and the list of what needs fixing says that its function is missing.

Hand over an object that the program built:

```rust
let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
core.add_reaction("email", email).ending_persistence().await?;
```

DrasiLib cannot build this object again. So a logged graph refuses it, and an instance that keeps its configuration on disk stops keeping it from here on. Without `.ending_persistence()` such an instance refuses the request. Give DrasiLib the way to build it, and neither happens:

```rust
.with_component_fn::<Email>(move |settings, _| Ok(Email::with(settings, client.clone())))
```

Ask what needs fixing, and start a reader that was too slow:

```rust
for cause in core.needs_fixing().await? {
    println!("{}: {}. {}. Holds back {:?}", cause.component, cause.problem, cause.fix, cause.holds_back);
}
// audit: too slow to keep up with its input `orders`; a larger buffer (`sources.orders.ports.orders.buffer`) or a sender of its own gives it more room. start it. Holds back ["audit"]
core.start_component("audit").await?;                         // it begins again, from all its inputs
```

See how far the store of a logged graph is behind (question 41):

```rust
match core.status().await?.steps_behind {
    Some(steps) => println!("disk has all but the last {steps} steps"),
    None => println!("{:?}", core.needs_fixing().await?),   // disk is not open: who waits for it, and why
}
```

A crash takes the last steps back. When `disk` is full for a minute, no component fails: each is Pending and names `disk`, and the graph goes on by itself when `disk` takes its steps again. It is None in a memory graph.

See the flow at a component:

```rust
let orders = core.component("orders").await?;
println!("switch {:?}, late records {}", orders.flow, orders.late);
for reader in orders.readers {
    println!("{} is {} behind, {:?}, slow: {}", reader.name, reader.behind, reader.activity, reader.slow);
}
```

Save a snapshot and go back to it:

```rust
core.save_snapshot("before-sale").await?;
core.apply_snapshot("before-sale").all_or_nothing(Duration::from_secs(60)).await?;
```

Stop the data, and leave the component Running:

```rust
core.set_flow("orders", Flow::Drain).await?;     // or Flow::On, Flow::Off
```

This is a command, not a change of the graph. It makes no revision. After a restart of the process each switch is as the user left it; a drain that was running is over, with the switch off. (Built as rule A13 says; it is answer A of question 3 in section 9, and the question stays for his yes.)

A removal is never refused. It erases what the graph kept for the component. `preview` says first what a change loses:

```rust
let preview = core.preview(Request::removal("big-orders")).await?;
println!("{:?}", preview.loses);
```

### 3.2 The methods of `DrasiLib`

| For | Methods |
|---|---|
| The instance | `builder`, `start`, `stop`, `shutdown`, `id`, `settings`, `seed_outcome` |
| Change the graph | `apply`, `preview`, `validate`, `receipt`, `settled`, `withdraw` |
| Change one component | `add_source`, `add_continuous_model`, `add_reaction`, `add_results_view`, `update_component`, `remove_component` |
| Run one component | `start_component`, `stop_component`, `retry_component`, `set_flow` |
| Data in and out of the program | `input`, `results_view`, `idle` |
| Snapshots | `save_snapshot`, `snapshots`, `snapshot`, `export_snapshot`, `apply_snapshot`, `delete_snapshot` |
| Read the configuration | `configuration`, `export_definition`, `component_entry`, `definition_schema`, `configuration_changes` |
| Read the graph | `status`, `needs_fixing`, `components`, `component`, `graph`, `component_schema`, `component_metrics`, `progress_metrics`, `watch`, `logs` |
| Kinds that arrive while it runs | `add_plugins` |

How an instance ends:

| | `stop` | `shutdown` |
|---|---|---|
| The records on the way | Each component first processes what it has: `orders` stops, then `big-orders`, then `email`. | the same |
| The objects | stay | are disposed, and the stores are closed |
| The data | stays | stays where a store on disk has it. Only a removal erases data. |
| Can be started again | yes, with `start`: each component goes on from where it was | no. A new instance is built, from the same definition or the same store. |
| When to call it | to pause the whole instance | once, at the end of the program |

```rust
core.start().await?;
tokio::signal::ctrl_c().await?;
core.shutdown().await.result?;                               // no `stop` before it
```

Four ways to bring a component back:

| Call | When it is right | The data of the component |
|---|---|---|
| `start_component("audit")` | It is Stopped or Failed. For one that is Blocked or not built yet, it says that the component is to run, and the graph starts it when it can. | stays, and `audit` goes on from the same record. **With one exception:** when `audit` was too slow and lost its place, it begins again. |
| `retry_component("audit")` | It could not be built, or its `stop` or `dispose` failed, and the tries of the graph are used up. A start is refused there. | stays |
| `.replace("audit")` on a request | It has an object that is not to be used again: one that did not take its new settings, or a library that has changed. | stays, and the new object goes on with it |
| `.begin_again("audit")` on a request | What it holds is wrong, or a source has lost the log of its database (1.6). | goes. `audit` starts by its `bootstrap`, and so does each reader behind it. |

The last two are words on any request, also on one that changes nothing else: `core.update_component("audit", |entry| entry).begin_again("audit").await?`. After a failure that damaged the object, `start_component` builds a new one. In a memory graph the component then begins again, and in a logged graph it goes on.

These are 48: the 33 methods of today's change API, 9 that stay and 6 that are new.

New:

| Method | Why |
|---|---|
| `withdraw` | An open all-or-nothing change can be put back by the host. |
| `set_flow` | The three commands of the switch. |
| `input` | The program's own hand on a source that it feeds. |
| `results_view` | The same hand on a view that is already in the definition, for example after a restart. |
| `add_plugins` | Takes a plugin that is loaded while the instance runs. Its waiting components are then built. |
| `idle` | Returns when the data is processed: no component has a record that it can process, no step is in work and no delayed work is due. A test, or a small program that sends and then reads, waits on it. While a source sends all the time it may never return (question 15). |

Methods that exist today outside the 33:

| Today | What happens | Why |
|---|---|---|
| `builder`, `start`, `stop`, `shutdown` | stay | The life of an instance. |
| `seed_outcome` | stays | Tells a host if its file was used or the store already had a configuration. |
| `export_definition` | stays | The configuration as a definition that can be applied again. |
| `definition_schema` | stays | An editor needs it. |
| `configuration_changes` | stays | The record of what changed, by revision. |
| `graph` | stays | The whole graph in one read, for a picture of it. |
| `normalize_definition` | goes | `preview` answers with the normal form. |
| `register_component_factory` | goes | `add_plugins`, and `with_component` on the builder. |
| `provider_registry` | goes | `add_plugins` brings the providers too. |
| `supply_application_component` | goes | `with_reaction("email", on_change(..))` and `with_component_fn` on the builder. |
| `create_managed_components`, `create_components`, `add_component` | go | `apply`. |
| `add_continuous_model_config`, `add_continuous_model_with_handle`, `update_continuous_model_by_name` | go | `Query` is an entry of a definition, and there is one way to declare a query. |
| `remove_component_by_id` | goes | `remove_component`. |
| `reconcile_desired_state` | goes | The graph does this by itself. |
| `configuration_is_persistent` | goes | `status().persistence`, which also has the last revision on disk. |
| `apply_operations` | leaves `DrasiLib` | Only the child instance of an isolation group uses it. It moves to the interface of that host. |
| `telemetry`, `component_logging` | go | Set on the builder. `logs` reads the lines. |
| `graph_control`, `pipeline`, `output_catalogue`, `inspect_inventory`, `inspect_graph`, `graph_info` | go | A host never needs what is under DrasiLib. `graph`, `components` and `status` answer the same questions. |

The options of a change are words in the call. Any request takes them:

| Word | What it says |
|---|---|
| `.best_effort()` | Each component on its own. This is the default. |
| `.all_or_nothing(limit)`, `.all_or_nothing_default()` | All of it or none, within the limit, or within the limit of the instance. |
| `.drain_then_stop()` | What the change stops first finishes the records that wait for it. This is the default. |
| `.stop_at_once()` | What the change stops ends its work at once. What waits for a removed component is lost, and so is what its readers had not processed of its output. A component that keeps its data loses nothing. |
| `.expected_revision(n)` | Refuse if someone else changed the graph. |
| `.request_id(id)` | The same request twice is accepted once. |
| `.replace(name)` | Build a new object for this component. It keeps its data. |
| `.begin_again(name)` | This component throws its data away and begins again, and so do its readers. |
| `.ending_persistence()` | Yes, this object ends the keeping of the configuration on disk. |
| `.options(options)` | The same choices as one value, for a host that reads them from data. |

A query in code is `Query::cypher(..)` or `Query::gql(..)`. It writes the one entry `drasi.continuous-model/query`. The settings struct that is generated for each plugin kind can write the same entry.

What a request can answer, as variants of `DrasiError`:

| | |
|---|---|
| About the request | `Refused` (every fault, with its place), `RevisionConflict`, `RequestConflict`, `NotFound`, `NameTaken`, `RequestRefused` |
| About an open change | `ChangeInProgress { open }`, `NoOpenChange` |
| About an object of the program | `WouldEndPersistence`, `HoldsSuppliedObject` |
| About the instance | `PartialStart`, `ShutDown`, `Store`, `Internal` |

### 3.3 The methods of the builder

| For | Methods |
|---|---|
| Start and end | `new`, `build`, `with_id` |
| The definition | `with_definition`, `with_definition_yaml`, `with_definition_file`, `with_parameters`, `with_graph`, `with_source`, `with_continuous_model`, `with_reaction` |
| The kinds | `with_plugins`, `with_component`, `with_component_fn` |
| What the host gives | `with_state_store`, `with_configuration_store`, `with_isolation_host`, `with_host_owner`, `with_temporary_directory`, `with_telemetry`, `with_component_logging`, `with_graph_clock`, `with_retry_limit` |

- `with_graph(Graph::logged("disk").steps_behind(100))` is `graph` of the definition, in code. `with_graph(Graph::memory())` says the default.
- A name that is in the definition and in a `with_…` call is refused. So is `with_graph` beside `graph`.
- `with_graph_clock(clock)` gives the Graph Time from a clock of the host, for a test or for a run over recorded data. The Graph Time follows that clock forward and never back. Without it, it follows the clock of the system (question 18).
- `with_retry_limit(0)` says how often the graph tries a failed component again by itself, in this process only. It wins over `instance.retryLimit` of the definition, and it is not stored, not exported and no change.
- A store that the program gives with `with_state_store("disk", store)` has its entry in the definition too: `stateStores: { disk: { kind: drasi.state-store/application } }`.
- A bootstrap provider, a secret store and an identity provider are declared in a definition only.

| Today | What happens | Why |
|---|---|---|
| `with_application_component` | becomes `with_component_fn` | The author's type gives the settings and ports. |
| `with_component_factories`, `with_query_factory`, `with_provider_registry`, `with_management_resources` | go | `with_plugins` brings all four. |
| `with_components`, `with_component_batch_factory` | go | Entries, or `Entry::object`. |
| `with_default_state_store` | goes | `defaults.stateStore`. |
| `with_priority_queue_capacity` | goes | `buffer` of a port, and `reorderWindowMs`. |
| The six `with_…_timeout_ms` | go | The `instance` section. |
| `with_feedback_shutdown` | goes | A graph has no cycle, so there is no feedback. |
| `with_predictable_component_ids`, `with_allow_external_component_ids` | go | The first is for tests and moves to the kit. The second is in the `instance` section. |
| `with_continuous_model_test_control_by_name` | goes | `graph.set_graph_time` of the kit. |

### 3.4 What an operator sees of the data

Built (choice 55; questions 24 to 27). It is off until the host turns it on with a profile, `basic` or `debug` (`with_telemetry`, or `instance.telemetry` in the definition). For metrics the host gives a recorder (`with_metric_context`), and for spans that know their parents an adapter of its tracing (`with_context_adapter`). The counts that `component_metrics` and `progress_metrics` give are there without any of it. This section is what a scrape and a trace viewer show beside them.

An operator has five questions. The table says where each is answered; the numbers are those of the series below.

| Question | Look at |
|---|---|
| Is data flowing? | 1 and 2 go up; 12 says what each component does; `drasi.component.up` |
| Where is it slow? | 6 with `operation="step"`; 13 near 14; 19 for a query |
| Who is behind, by how much? | 15 against 14; 16 before the loss, 17 after it |
| What was dropped or refused, and why? | 8 with `reason`; 17; 7; 9 |
| How long from a source to the end of a reaction? | 18; one trace shows where the time went |

**The series of the framework.** Each has the five labels of a component (`instance_id`, `graph_id`, `component_id`, `component_role`, `component_kind`); the examples write `C(email)` for them. With telemetry off, nothing is registered and nothing is counted. The last column says what a record costs at the basic profile. All of it together is one allocation more for each push, and no lookup of a name and no lock of its own. Measured with `lib/benches/flow_speed`: @@a hop, a chain of three hops and the real query, in records a second, off and with metrics@@. A loss of more than 2 in 100 with telemetry off is a fault; it is @@the number@@.

| # | Name | Kind, unit | Labels beside the component's | Boundary | Cost of one record at basic |
|---|---|---|---|---|---|
| 1 | `drasi.component.inputs_processed` | counter, `{record}` | `port` | a step ends; a record passes without a step | one add |
| 2 | `drasi.component.outputs_emitted` | counter, `{record}` | `port` | a record sent | one add for a port |
| 3 | `drasi.component.changes_processed` | counter, `{change}` | `port`, `phase` (`steady`, `bootstrap`) | a step ends; a part of a load is stored | one add |
| 4 | `drasi.component.changes_emitted` | counter, `{change}` | `port`, `change_kind` (`add`, `update`, `delete`) | a record sent | one pass over the changes, up to three adds |
| 5 | `drasi.component.calls` | counter, `{call}` | `operation`: `step`, `load`, `commit`, and the hooks `start`, `stop`, `reconfigure` | each of them ends | one add for each |
| 6 | `drasi.component.operation.duration` | histogram, `s` | `operation`, `outcome` (`success`, `error`, `cancelled`) | the same | one sample; a commit has two clock reads and one sample more |
| 7 | `drasi.errors` | counter, `{error}` | `operation`, `error_kind` (the table below) | a component or a hook fails | nothing; one add for a failure |
| 8 | `drasi.component.pushes_refused` | counter, `{push}` | `port`, `reason` | a push refused | nothing; one add for a refusal |
| 9 | `drasi.component.late_records` | counter, `{record}` | none | a late record is processed | nothing; one add for a late one |
| 10 | `drasi.component.restarts` | counter, `{restart}` | none | begins again | nothing |
| 11 | `drasi.component.notices` | counter, `{notice}` | none | a notice is due | nothing; one add for a notice |
| 12 | `drasi.component.activity` | gauge, `1` | `activity` | read once a second | nothing |
| 13 | `drasi.buffer.records` | gauge, `{record}` | `port` | read once a second | nothing |
| 14 | `drasi.buffer.size` | gauge, `{record}` | `port` | read once a second | nothing |
| 15 | `drasi.reader.behind` | gauge, `{record}` | `port`, `from_component_id`, `from_port` | read once a second | nothing |
| 16 | `drasi.reader.slow` | counter, `{event}` | as 15 | a reader is found slow | nothing |
| 17 | `drasi.reader.places_lost` | counter, `{event}` | as 15 | a place is lost | nothing |
| 18 | `drasi.pipeline.end_to_end.duration` | histogram, `s` | none | a reaction's step ends | one sample at a reaction; one allocation at a push, which keeps its time; no clock of its own |

`drasi.component.up` and `drasi.component.info` (the name that a component has now) are there as before.

One scrape. An exporter writes a name in its own way: this is how `metrics-exporter-prometheus` writes them in Drasi Server and in the example `examples/lib/observability`, with no ending for a unit or for a total.

```text
 1 drasi_component_inputs_processed{C(big-orders),port="orders"} 1042
 2 drasi_component_outputs_emitted{C(orders),port="out"} 1042
 3 drasi_component_changes_processed{C(big-orders),port="orders",phase="bootstrap"} 50000
 4 drasi_component_changes_emitted{C(big-orders),port="out",change_kind="add"} 87
 5 drasi_component_calls{C(email),operation="step"} 88
 6 drasi_component_operation_duration_sum{C(email),operation="step",outcome="success"} 12.4
 7 drasi_errors{C(email),operation="step",error_kind="processing"} 1
 8 drasi_component_pushes_refused{C(orders),port="out",reason="does_not_fit"} 3
 9 drasi_component_late_records{C(big-orders)} 4
10 drasi_component_restarts{C(big-orders)} 1
11 drasi_component_notices{C(big-orders)} 12
12 drasi_component_activity{C(email),activity="processing"} 1
13 drasi_buffer_records{C(orders),port="out"} 310
14 drasi_buffer_size{C(orders),port="out"} 1000
15 drasi_reader_behind{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 310
16 drasi_reader_slow{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 2
17 drasi_reader_places_lost{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 1
18 drasi_pipeline_end_to_end_duration_sum{C(email)} 1.9
```

- A counter is fed at its boundary and never from a sampled read. A gauge is read once a second; it is set when it has changed, and once a minute in any case.
- The counters 1 and 2 go up with the numbers of `component_metrics`, and they go on when a component begins again and its own numbers begin at 0.
- **When a component leaves**, its gauges go to 0, and so do those of a port and of a connection that leave. A counter keeps its last value.
- `reason` of a refused push is one of `switched_off`, `not_running`, `does_not_fit`, `no_such_port`, `wrong_position`, `not_storable`, `store`. A port that the component does not have is `port="none"`, and so is a push with several records: a text of an author never becomes a label.
- `activity` has five values, and one of them is 1: `processing`, `loading` (also while it waits to take its place on its inputs), `waiting_for_sender`, `stopped` and `failed`.
- A failed step and its retry are two calls and one record. A notice is a step and no input.
- A reader that lost its place is counted once, also when it was stopped and its next start fails for it (G9).
- The port of a Continuous Query has the name of its input, `orders`. Another component names its ports itself.
- Only a component with an index store has a `commit`, such as a query. In a logged graph no step has one: the store gets a step after its end.
- The rate of a reader has no series: a scrape makes it from 1.

What `drasi.errors` says of a failure:

| What failed | `operation` | `error_kind` |
|---|---|---|
| a start, or new settings | `start`, `reconfigure` | `configuration` |
| a stop | `stop` | `processing` |
| one of these three ran out of its time | the same | `timeout` |
| the `run` of a component, a step, or a panic in one of them | `run`, `step`, `load` | `processing` |
| the starting data: a sender or a bootstrap provider does not give it | `load` | `dependency` |
| the index store or the state | `load`, `step`, `run` | `storage` |
| the component lost its place | `step`, `load` | `too_slow` |
| the graph itself | `step`, `load`, `run` | `other` |

**What the query component tells itself.** The framework knows a step, its commit, its records and its changes. It does not know how much of a step was evaluation, or how many rows the result has.

| # | Name | Kind, unit | Cost | Example |
|---|---|---|---|---|
| 19 | `drasi.plugin.drasi-continuous-model-query.evaluation.duration` | histogram, `s` | two clock reads for each change and one sample | `drasi_plugin_drasi_continuous_model_query_evaluation_duration_sum{C(big-orders)} 0.8` |
| 20 | `drasi.plugin.drasi-continuous-model-query.live_results` | gauge, `{row}` | one entry of its state, when the number changes | `drasi_plugin_drasi_continuous_model_query_live_results{C(big-orders)} 412` |

The number of rows is an entry in the state of the query, and the step that adds or takes away a row writes it with the row. So the number that the query keeps is always right. The gauge can be wrong after a step that the store refused, and after a new beginning, until the next row comes or goes. A new object shows it from its first step on, and 0 before that.

An author of any component gets the same door in `build`:

```rust
fn build(settings: Settings, build: &Build) -> Result<Self> {
    let rows = build.metrics().gauge("live_results", MetricUnit::Rows, "Rows of the result")?;
```

**The spans.** One span for one step, named by the role. Each has the identity of its component (`instance_id`, `graph_id`, `component_id`, `component_kind`, `role`) and its `outcome`.

| Name | Begins and ends | Parent | Attributes beside these | Detail |
|---|---|---|---|---|
| `source.publish` | a push, from the call to the answer | the context of the author's code, else a root | `port`, `change_count`, `reason` of a refusal | basic |
| `query.process` | a step of a Continuous Query, commit included | the span that sent its record | `port`, `change_count`, `output_count`, `late`, `started_by` (`record`, `notice`) | basic |
| `continuous_model.process` | a step of another continuous model | the same | the same | basic |
| `reaction.handle` | a step of a reaction | the same | the same | basic |
| `component.load` | from the begin of a load to its end, its failure or its giving up | a root | `change_count` | basic |
| `component.commit` | the commit of a step; none in a logged graph | the step | | debug |
| `query.evaluate` | the evaluation, opened by the query | the step | `row_count` | debug |

One order, at the debug profile. A viewer shows beside each how long it took.

```text
source.publish            orders      port=out change_count=1 outcome=success
├─ query.process          big-orders  port=orders change_count=1 output_count=1 late=false started_by=record outcome=success
│  ├─ component.commit    big-orders  outcome=success
│  ├─ query.evaluate      big-orders  row_count=1 outcome=success
│  └─ reaction.handle     email       port=in change_count=1 output_count=0 late=false started_by=record outcome=success
└─ reaction.handle        audit       port=in change_count=1 output_count=0 late=false started_by=record outcome=success
```

- `output_count` is 0 for an order that is not big, and the trace ends there. That answers "why did `email` get nothing".
- A fan-out is one parent with two children. A join has one parent, because a step reads one record (C6).
- A source that has a trace from outside wraps its push in it, and `source.publish` is a child of that trace.
- A notice and a load begin a new trace: the change that made a notice can be days old. The `change_count` of a notice is 1, the notice itself.
- The code of a component runs inside of the span of its step. So a span that the author opens there, a log line and a request to an outside system belong to the order.
- Without an adapter of the host the spans are there, but nothing ties the push and the steps of an order together: the ids for that come from the tracing of the host.
- A logged graph does not store the trace of a record. After a crash a record begins a new trace.

**Which traces are taken.** A push inside of a trace from outside takes the decision of that trace. Every other push, each notice and each load begins one, and `sampling` decides: `always`, `never` or a ratio.

- When a push is not taken, no step after it opens a span, and none of them asks again.
- A ratio is up to the sampler of the host when its adapter can do it, and then each push opens a span to ask. Else DrasiLib draws. When there is an adapter that cannot do it, the log says so once.
- Telemetry stops no graph. When the adapter refuses a span, the work goes on without it, what belongs to it has none either, and the log says it once.

**The time from a source to the end of a reaction** (series 18) counts from the moment the graph accepted the push to the end of the step of the reaction. What `orders` needed before that, and what an outside system does after `email` handed over, are for those components to report.

- `email` and `audit` each have their own series: one sample for each record that a reaction has done.
- At a join the time is that of the record that caused the step.
- A step that fails gives no sample; the retry that succeeds gives one, with the wait in it. Starting data and notices give none, and neither does a record that an earlier process left in the log.

**What went with the older loops.** Sixteen series are gone, so a dashboard that shows one of them is made anew. Six others have kept their names, and their labels are other ones: 1 has `port` in place of `completion`, 2 has `port`, 5 and 6 have new values of `operation`, 7 has `operation` too, and 18 has none of its own any more. Twelve of the sixteen have a successor:

| Was | Look at |
|---|---|
| `drasi.source.events_dispatched`, `drasi.query.events_processed` | 2 of the source, 1 of the query |
| `drasi.query.results_emitted`, `drasi.reaction.results_processed` | 4 of the query, 3 of the reaction |
| `drasi.query.engine.duration`, `drasi.query.live_results` | 19 and 20 |
| `drasi.query.commit.duration` | 6 with `operation="commit"` |
| `drasi.reaction.gaps_detected`, `drasi.queue.drops` | 17, which counts a loss and not its records |
| `drasi.reaction.recovery_triggers` | 10 |
| `drasi.queue.depth`, `drasi.queue.edge_info` | 13 and 15; the labels `from_component_id` and `from_port` of 15 to 17 |

Four have none:

| Was | Why not |
|---|---|
| `drasi.queue.depth_max` | the records of a buffer over time show it, and a slow reader is counted between two samples |
| `drasi.queue.blocked_enqueues` | a sender never waits for a reader (S3) |
| `drasi.query.outbox.entries` | there is no outbox |
| `drasi.reaction.dedup_skips` | the graph keeps the place of each reader, so none looks for a record that came twice |

The thirteen spans, and what else went:

| Was | Now |
|---|---|
| `query.commit`; `query.bootstrap` and `bootstrap.snapshot` | `component.commit`; `component.load` |
| `component.scheduled`; `reaction.handle_batch` | a step with `started_by=notice`; one step for each record |
| `pipe.send`, `pipe.acknowledge` | there is no pipe: a send is inside the step |
| `query.confirm_outputs`, and the same of a continuous model and of a component | nothing confirms an output: a step is one transaction (C6) |
| `query.prepare_input`, `query.prepare_output`, `query.finalize` | inside the span of the step |
| the settings `handledBranchLatency` and `requirePluginQueryObservations` | the profile turns the time on, and there are no such observations |
| the profile `persistence` | the commit and the live rows are in the basic profile |

## 4. The definition

### 4.1 One complete graph

```yaml
version: 1
graph: { kind: logged, stateStore: disk, stepsBehind: 100 }

stateStores:
  disk:
    kind: drasi.state-store/rocksdb
    config: { path: /data/orders }

sources:
  orders:
    kind: example.source/counter
    config: { everyMs: 500 }
    ports:
      orders: { buffer: 5000 }

bootstrapProviders:
  history:
    kind: example.bootstrap-provider/order-file
    config: { path: /data/history.csv }

continuousModels:
  big-orders:                        # a query keeps its rows, so what `history` gives is not lost
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:Order) WHERE o.total >= 100 RETURN elementId(o) AS id, o.total AS total
      result: { label: BigOrder }
    inputs: [orders]
    bootstrap: { provider: history }

  rush-orders:
    kind: example.continuous-model/at-least
    config: { property: priority, min: 2 }
    inputs: [orders]

  all-orders:                        # starts with the rows of `big-orders`. `rush-orders` gives no present state (1.2).
    kind: drasi.continuous-model/query
    config:
      query: MATCH (o:BigOrder|Order) RETURN coalesce(o.id, elementId(o)) AS id, o.total AS total
    inputs: [big-orders, rush-orders]
    reorderWindowMs: 200

reactions:
  audit:
    kind: example.reaction/order-log
    config: { path: /data/audit.log }
    inputs: [orders]

  email:
    kind: example.reaction/webhook
    config: { url: "https://mail.example/send", token: "${secret:MAIL_TOKEN}" }
    inputs: [big-orders]
    bootstrap: none

secretStores:
  files:
    kind: drasi.secret-store/file
    config: { path: /etc/orders/secrets.json }
```

- `elementId(o)` is the id of a node or a row. `o.id` is a property with the name `id`, which an order of `orders` does not have and a row of `big-orders` has.
- `history` belongs to a component that keeps what it gets. Before `rush-orders`, which keeps no state, its data would go nowhere.

### 4.2 Memory or logged

One choice for the whole graph. No component says anything about it.

```yaml
graph: { kind: memory }                                       # the default
```

```yaml
graph: { kind: logged, stateStore: disk, stepsBehind: 0 }     # every step is stored as it happens
```

- A logged graph names its store: `stateStore` is needed. `stepsBehind` left out is 0 (question 31).
- A memory graph takes neither `stateStore` nor `stepsBehind` in `graph`: a key that does nothing is refused.
- Nothing in `graph` takes a `${...}`.
- A logged graph runs in one process, so it refuses `isolation` of a component (question 4).
- The first definition of an instance chooses the graph. It brings a logged graph with the builder (`with_graph`, or the definition) or as a best-effort request. An all-or-nothing request is refused then: put back, it would leave a memory graph.

In a memory graph a component can still keep its state on disk:

```yaml
continuousModels:
  big-orders: { stateStore: disk }
```

`stateStore` of a component names one store for everything that the component keeps: its state, and the indexes of a query. There is no second key for an index.

| | Where the state and the indexes are | A component that needs a store on disk (`Need::StateStore`) |
|---|---|---|
| Memory graph, no `stateStore` | in memory, with an index and an archive in memory | waits |
| Memory graph, with `stateStore` | the indexes in the store that it names, the state in memory | should have it. **Not built yet:** it waits, and the cause says so |
| Logged graph | in the store of the log, for every component. `stateStore` on a component and in `defaults` is refused. | has it: the store of the log |

A query needs an index store. One that asks for the past, such as `drasi.getVersionByTimestamp`, also needs an archive of old versions, and not every store has one. Such a query waits, and `needs_fixing` says that its store has no archive. Another store fixes it.

### 4.3 The three ways to start

```yaml
bootstrap: inputs                    # the default: the present state of each input
```
```yaml
bootstrap: none                      # empty, and only what comes from now on
```
```yaml
bootstrap: { provider: history }     # a named provider, asked once for each IN port
```

`bootstrap` is one choice for the whole component. **The price of a provider:** it gives the starting data of every input. `big-orders` reads `orders` and `customers`, and names `history`. Then `history` is asked for the customers too, and `customers` is not asked. If `history` has only orders, the query knows no customer until one changes. (Question 10 of section 9.)

When a sender or the provider cannot give its data, the reader is Failed, with the sender in the cause.

`bootstrap` on a source is refused. A source gives its present state itself.

### 4.4 Ports and the join

An OUT port and an IN port are set in the same place, by the name of the port.

```yaml
sources:
  orders:
    ports:
      orders:                        # an OUT port
        buffer: 5000                 # records
        transforms:
          - { kind: relabel, config: { labelMappings: { purchase: Order } } }
        schema:
          nodes:
            - label: Order
              properties: [{ name: total, dataType: float }, { name: placed, dataType: timestamp }]
          relations:
            - { label: PLACED_BY, from: Order, to: Customer }

continuousModels:
  big-orders:
    inputs: [orders]
    ports:
      in:                            # an IN port
        transforms:
          - { kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }

  all-orders:
    inputs: [big-orders, rush-orders]
    reorderWindowMs: 200             # how long the join waits for the sender that lags, to keep the order of time
```

- A port that the kind does not have is refused, with its place. A query has one IN port for each input, with the name of that input, so there it is `orders` in place of `in` (4.5). So is `reorderWindowMs` on a component without an input.
- A schema here takes the place of the one in the code. With transforms and no schema here, the form after the transforms is not checked.
- The transforms are a fixed list of DrasiLib: `decoder`, `jq`, `map`, `parseJson`, `promote`, `relabel`, `unwind`. An author who needs another one writes a continuous model.
- A schema has `nodes`, `relations` and `rows`. An output of rows has one entry in `rows`: `rows: [{ label: BigOrder, properties: [{ name: total, dataType: float }] }]`. Only `label` and `name` are needed. A component that takes a schema as a setting has the type `Schemas`, with the same form.
- `reorderWindowMs` has nothing to do with `joins` of a query (4.7). The first is a time, for every component with inputs. The second makes relations.
- **A buffer belongs to an OUT port of the sender, and serves all its readers.** A reader has none of its own, so `buffer` at an IN port is refused.
- A burst, or a start, that is longer than the buffer puts the reader in error, and a person starts it again. When `audit` is too slow, the buffer to make larger is `sources.orders.ports.orders.buffer`. A start alone loads everything again, and the same can happen again. An `audit` that is always slower than `orders` needs a source of its own.

The defaults of the whole graph, and the limits of the instance:

```yaml
defaults: { stateStore: disk, autoStart: true, buffer: 1000, reorderWindowMs: 0 }
instance: { retryLimit: 5, changeTimeLimitMs: 60000 }
```

### 4.5 A connection

A connection says who, and which ports. It has nothing else.

```yaml
inputs: [orders]                                   # the only OUT port of `orders`, to the only IN port
```
```yaml
inputs:
  - { from: shop, port: orders, toPort: orders }   # with several ports, each is named
  - { from: bank, port: payments, toPort: payments }
```

- A plain text is always the name of a component, dots included.
- A query has one IN port for each input. Its name is the name of the input, or `toPort`. Two inputs from one component need `toPort`.

### 4.6 What happens to the keys of today

| Key today | What happens | Rule |
|---|---|---|
| `pipe`, `policy`, `initialState` on an input | go: `buffer` on the OUT port, `bootstrap` on the reader | K2, C2 |
| the pipe kinds `bounded`, `broadcast`, `retained`, `qos` | go: the one buffer of an OUT port | C2 |
| `as` on an input | `toPort`. Settings of a plugin that use the label use the name of the IN port. | C1 |
| `producer.port` as a text | goes: the map form, with `port` | 4.5 |
| `pipeline` in the `config` of an input, `middleware` of a query | `ports.<in>.transforms` | C4 |
| `nodes`, `relations` in the `config` of an input | `config.labels.<in>` of the query | K2 |
| `inputMerge` | `reorderWindowMs` | C5 |
| `controlInputs`, `snapshots` on a component | go: an input, and `bootstrap: inputs` | Components relate only through connections |
| `waitForSubscribers` | goes: a sender does not depend on its readers | P4 |
| `publication`, `delivery`, `recovery` | go: `graph` | L1, L3 |
| `admission` | goes: `graph`. See question 5 for its receipts. | L3 |
| `streams` | goes: the graph numbers records | C9 |
| `completion` | goes: a reaction returns when it has delivered | C6 |
| `bootstrap` on a source | refused | B2, A10 |
| `pipe` in `bootstrap.provider` | goes: the reader pulls the stream | B3, A10 |
| `defaults.pipeCapacity`, `bootstrapPipeCapacity`, `pipeRequirements`, `snapshots` | go: `defaults.buffer` | K2, C2 |
| `defaults.stateStore`, `stateStore` on a component | stay in a memory graph, refused in a logged graph | M1, L1 |
| `instance.feedbackShutdown` | goes: a graph has no cycle | K6 |
| `drasi.<role>/application` | `drasi.source/application` is the program's input and `drasi.reaction/application` runs the program's function. New: `drasi.reaction/results-view`. The other roles go: `with_component_fn`. | L5 |

New keys: `graph`, `ports`, `reorderWindowMs`, `defaults.buffer`, `defaults.reorderWindowMs`, `instance.retryLimit`, `instance.changeTimeLimitMs`.

Everything else is as [the reference](../../../docs/reference/graph-definition.md) has it: `version`, `parameters`, the other keys of `instance`, `isolation` (question 4), the stores and providers with `temporary` and `context`, `services`, and on a component `kind`, `version`, `id`, `description`, `config`, `identity` and `autoStart`.

### 4.7 The settings of a query

All of them, with a second source `customers`:

```yaml
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: >-                      # the only setting without a default
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer) WHERE o.total >= 100
        RETURN elementId(o) AS id, o.total AS total, c.name AS customer
      language: cypher               # or gql. Default: cypher
      joins:                         # Default: []
        - id: PLACED_BY              # the relation in the text
          keys:                      # it is there when these two are equal
            - { label: Order, property: customer }
            - { label: Customer, property: id }
      labels:                        # what a bootstrap provider is asked for, by IN port. Default: {}, the labels of the text
        customers: [Customer]
      result:
        label: BigOrder              # the label of its rows. Default: Result
    inputs: [orders, customers]
```

- `joins` makes a relation between nodes that have none, also between nodes of two inputs. The relation is there while the two properties are equal.
- A new value of any of these settings makes the query begin again.

A further query, `huge-orders`, reads `big-orders`. It finds the rows by `result.label`:

```yaml
  huge-orders:
    kind: drasi.continuous-model/query
    config:
      query: MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id
    inputs: [big-orders]
```

`MATCH (b:Order)` here finds nothing, and so does `MATCH (b:BigOrder)` when `big-orders` does not set its label: its rows are then `Result`.

## 5. The contract, as signatures

An author writes one `impl Source for Counter` with everything in it. `#[component]` splits it into the two traits below, writes `KIND` from its text and the role, and writes `type Settings = Self` and `build` when both are absent. One type has one kind. The macro also writes three hidden items of `Component`: the role of the object, whether the author wrote `present_state`, which is the `gives_state` that a host sees (1.2), and whether the author wrote `settings_changed`, which a `live` setting needs (1.10). A port can say `without_present_state` all the same.

```rust
/// What every role shares.
pub trait Component: Sized + Send + Sync + 'static {
    const KIND: &'static str;                                    // "example.source/counter"
    type Settings: Settings;

    fn build(settings: Self::Settings, build: &Build) -> Result<Self>;       // opens nothing
    // a secret in the settings is a stand-in here
    fn ports(_settings: &Self::Settings, _ports: &mut Ports) -> Result<()> { Ok(()) }
    fn loses(change: &Planned<'_, Self::Settings>) -> Result<Loss> { Ok(change.from_marks()) }

    fn initialize(&mut self) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
    fn start(&mut self) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
    fn pause(&mut self) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
    fn resume(&mut self) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
    fn stop(&mut self, _mode: StopMode) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
    fn dispose(&mut self, _data: Data) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }

    fn settings_changed(&self, _new: Self::Settings) -> impl Future<Output = Result<()>> + Send {
        async { Err(Error::permanent("this kind takes no setting while it runs")) }
    }
    fn present_state(&self, _port: &str, _state: &StateView) -> impl Future<Output = Result<Present>> + Send {
        async { Ok(Present::empty()) }
    }
}

pub trait Source: Component {
    fn run(&self, out: &Outputs) -> impl Future<Output = Result<()>> + Send;
}
pub trait ContinuousModel: Component {
    fn step(&self, record: Record, step: &mut Step<'_>) -> impl Future<Output = Result<()>> + Send;
    fn run(&self) -> impl Future<Output = Result<()>> + Send { std::future::pending() }     // work beside the steps
}
pub trait Reaction: Component {
    fn step(&self, record: Record, step: &mut Step<'_>) -> impl Future<Output = Result<()>> + Send;
    fn run(&self) -> impl Future<Output = Result<()>> + Send { std::future::pending() }
}
pub trait BootstrapProvider: Component {
    fn provide(&self, request: &StartRequest) -> impl Future<Output = Result<ChangeStream>> + Send;
}
pub trait Service: Component {
    fn run(&self) -> impl Future<Output = Result<()>> + Send;                               // no ports
}
```

`async fn` in an `impl` fits these. The rest is types. Method bodies are left out, and so are private fields.

```rust
// The settings. #[derive(Settings)] writes this trait.
pub trait Settings: Sized + Send + Sync + 'static {
    fn from_json(json: &serde_json::Value) -> Result<Self>;      // with the defaults
    fn json_schema() -> serde_json::Value;                       // with the marks
    fn marked_loss(&self, new: &Self) -> Loss;
}

// What the author declares
pub struct Build { pub component_id: ComponentId, pub instance_id: InstanceId, pub name: String, pub identity: Option<Identity> }
impl Build { fn index(&self) -> Result<IndexHandle>; }           // to own; an error without an index store
pub struct InstanceId;                                           // as_str, Display
pub struct Identity { pub name: String }                         // the calls for credentials come with the plugin SDK
pub struct IndexHandle {
    pub elements: Arc<dyn ElementIndex>,
    pub archive: Option<Arc<dyn ElementArchiveIndex>>,           // only with `Need::Archive`
    pub results: Arc<dyn ResultIndex>,
    pub delayed: Arc<dyn FutureQueue>,                           // the due work of a query, stored with its state
}

impl Ports {
    fn input(&mut self, name: &str) -> &mut InPort;              // InPort::labels(&mut self, impl IntoIterator<Item = impl Into<String>>), for a bootstrap provider only
                                                                 // InPort::named_at(&mut self, place), when a setting names the port (1.11)
    fn inputs(&mut self) -> &mut InPort;                         // one IN port for each input of the definition, and speaks of each; `input(name)` beside it speaks of one of them
    fn output(&mut self, name: &str) -> &mut OutPortSpec;        // OutPortSpec::schema(&mut self, Schema), OutPortSpec::without_present_state(&mut self)
    fn notice(&mut self, name: &str);
    fn needs(&mut self, need: Need);
    fn accepts(&mut self, need: Need);
}
impl OutPortSpec { fn check(&self, changes: &[Change]) -> Result<(), PushError>; }     // the graph and the test kit call it at each push
pub enum Schema { Node(NodeSchema), Relation(RelationSchema), Row(RowSchema) }
pub struct RowSchema { pub label: String, pub properties: Vec<PropertySchema> }
impl Schema {                                                    // a second `.schema(..)` on a port adds a form; a node with two labels needs both
    fn node(label: impl Into<String>) -> Self;
    fn relation(label: impl Into<String>) -> Self;
    fn row(label: impl Into<String>) -> Self;                    // one label for all rows of a port
    fn property(self, name: impl Into<String>, data_type: PropertyType) -> Self;
}
pub struct Schemas;                                              // the written form of 4.4, as a setting: as_slice, FromIterator<Schema>, IntoIterator
pub enum Need { StateStore, IndexStore, Archive, Identity }  // Serialize, Deserialize, JsonSchema: a setting can hold it, as `stateStore`
pub struct Secret;                                               // the text of a secret. Debug hides it; no Display, no Serialize
impl Secret { fn new(text: impl Into<Arc<str>>) -> Self; fn reveal(&self) -> &str; }
pub struct Live<T>;                                              // the value of a `live` setting (1.10)
impl<T: Clone> Live<T> { fn new(value: T) -> Self; fn get(&self) -> T; fn set(&self, value: T); }
pub enum StopMode { Drain, Abort }
pub enum Data { Keep, Erase }
pub enum Loss { None, Object, Data }                             // goes on; new object with its data; begins again
pub struct Planned<'a, S> { pub instance_id: &'a InstanceId, pub name: &'a str, pub old: &'a S, pub new: &'a S, pub inputs_changed: bool, pub transforms_changed: Vec<String> }
impl<S: Settings> Planned<'_, S> { fn from_marks(&self) -> Loss; }     // changed inputs or transforms are Loss::Data

// What a source sends with. Outputs is Clone.
impl Outputs {
    fn push(&self, port: &str, changes: impl Into<Changes>) -> Push;
    fn state(&self) -> &StateView;
    fn state_to_write(&self) -> State;                           // stored by the push that takes it, with `.and_state`
    fn port(&self, port: &str) -> Result<OutPort, PushError>;    // `NoSuchPort`; `NotRunning` after the work has ended
}
pub struct Position;                                             // Copy; an epoch and a number in it
impl Push {
    fn and(self, port: &str, changes: impl Into<Changes>) -> Self;
    fn as_of(self, position: u64) -> Self;                       // where the push stands in the log of an outside system
    fn with_state(self, key: &str, value: impl Serialize) -> Self;
    fn and_state(self, state: State) -> Self;
}
impl IntoFuture for Push { type Output = Result<(), PushError>; type IntoFuture = BoxFuture<'static, Self::Output>; }

// What a step has
impl Step<'_> {
    fn push(&mut self, port: &str, changes: impl Into<Changes>) -> Result<(), PushError>;
    fn state(&mut self) -> &mut State;
    fn graph_time(&self) -> GraphTime;                           // whole milliseconds since 1970; GraphTime: Add<Duration>
    async fn notify_at(&mut self, port: &str, key: &str, at: GraphTime) -> Result<()>;     // a time that has passed is allowed (1.8)
    async fn withdraw_notice(&mut self, port: &str, key: &str) -> Result<()>;              // it may still come once
    fn port(&self, port: &str) -> Result<OutPort, PushError>;
}

pub enum PushError {
    SwitchedOff(String),
    NotRunning,                                                  // from a clone of Outputs, after `run` ended
    DoesNotFit { place: String, reason: String },
    NoSuchPort { port: String },
    SecondPush { port: String },                                 // one port twice in one step, or in one push with `.and`
    WrongPosition { port: String, last: Option<u64>, position: Option<u64> },              // see `as_of` in 1.6
    NotStorable { key: String, reason: String },                 // a value of `.with_state` that has no stored form
    Store(Error),
}

// The readers of an OUT port
impl OutPort {
    fn would_lose_a_reader(&self) -> bool;                       // by the next push
    fn readers(&self) -> Vec<Reader>;
    fn size(&self) -> usize;
    async fn resize(&self, records: usize) -> Result<()>;
}
pub struct Reader { pub name: String, pub port: String, pub behind: usize, pub records_per_second: f64, pub slow: bool, pub activity: Activity }
pub enum Activity { Processing, Loading, WaitingForSender, Stopped, Failed }

// State. `State` has the same four calls as `StateMap`, for a component that needs no names.
impl State { fn map(&self, name: &str) -> StateMap; }            // a step can hold several
impl StateMap {
    async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>>;
    async fn put(&mut self, key: &str, value: impl Serialize) -> Result<()>;               // into the step, and returns at once; the store gets it with the step
    async fn remove(&mut self, key: &str) -> Result<()>;
    fn entries<T: DeserializeOwned + Send + 'static>(&self) -> BoxStream<'static, Result<(String, T)>>;    // in the order of the keys, with what the step wrote
}
impl StateView {                                                 // to read only
    async fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>>;
    fn map(&self, name: &str) -> StateView;
    fn entries<T: DeserializeOwned + Send + 'static>(&self) -> BoxStream<'static, Result<(String, T)>>;
}

// Data
impl Record {                                                    // Clone, PartialEq
    fn changes(&self) -> &[Change];
    fn port(&self) -> &str;
    fn schema(&self) -> &[Schema];                               // what the sender says of its OUT port; shared, not copied
    fn row_label(&self) -> Option<&str>;                         // the label that the sender names for its rows
    fn id(&self) -> &RecordId;                                   // Display
    fn source_time(&self) -> SourceTime;                         // one for all records of a step: 1.1, 1.2
    fn is_late(&self) -> bool;
    fn is_starting_data(&self) -> bool;
    fn is_notice(&self) -> bool;
}
pub struct RecordId;                                             // Clone, Eq, Hash; shown as component id/port/epoch/number
impl RecordId {
    fn component(&self) -> &ComponentId;
    fn port(&self) -> &str;
    fn position(&self) -> Position;
    fn cause(&self) -> Option<&RecordId>;                        // the record that caused this one
}
impl Change {                                                    // Clone, PartialEq, Serialize, Deserialize; so are Item, Node, Relation and Row
    fn insert(item: impl Into<Item>) -> Self;
    fn update(item: impl Into<Item>) -> Self;
    fn delete(id: impl Into<String>) -> Self;
    fn with_before(self, item: impl Into<Item>) -> Self;         // the row as it was
    fn at(self, time: SourceTime) -> Self;                       // when the outside gives a time
    fn id(&self) -> &str;
    fn is_insert(&self) -> bool;
    fn is_delete(&self) -> bool;
    fn item(&self) -> Option<&Item>;                             // after the change; a delete has none
    fn time(&self) -> Option<SourceTime>;                        // each change of a record has one
    fn before(&self) -> Option<&Item>;
    // The getters. Item, Node, Relation and Row have them too.
    fn number(&self, name: &str) -> Option<f64>;
    fn whole_number(&self, name: &str) -> Option<i64>;
    fn text(&self, name: &str) -> Option<&str>;
    fn boolean(&self, name: &str) -> Option<bool>;
    fn date_time(&self, name: &str) -> Option<DateTime<FixedOffset>>;
    fn get(&self, name: &str) -> Option<&Value>;
    fn to<T: DeserializeOwned>(&self) -> Result<T>;              // from the plain JSON of the item
}
pub enum Item { Node(Node), Relation(Relation), Row(Row) }       // Node::new(label, id), Relation::new(label, id, from, to),
                                                                 // Row::new(key), each with .set(name, impl IntoValue)
impl Item { fn properties(&self) -> &Properties; }               // Node, Relation and Row have it too
pub struct Properties;                                           // plain JSON outside, as each `Value` in it
impl Properties {
    fn get(&self, name: &str) -> Option<&Value>;
    fn iter(&self) -> impl Iterator<Item = (&str, &Value)>;      // in the order of the names
}
pub struct Value;                                                // is_null, and the getters without a name: number, whole_number, text, boolean, date_time
impl Node {
    fn and_label(self, label: impl Into<String>) -> Self;        // a node has one label or more
    fn label(&self) -> &str;                                     // the first
    fn labels(&self) -> impl Iterator<Item = &str>;              // all
}
pub trait IntoValue { fn into_value(self) -> Value; }             // numbers, texts, bool, dates, GraphTime, SourceTime, JSON, and Option, Vec and maps of these
pub type Changes = Vec<Change>;                                  // From<Change> is beside Change
impl ChangeStream {
    fn from(stream: impl Stream<Item = Result<Change>> + Send + 'static) -> Self;
    fn of(changes: impl IntoIterator<Item = Change, IntoIter: Send + 'static>) -> Self;
    fn empty() -> Self;
}
impl Present {
    fn from(stream: impl Stream<Item = Result<Change>> + Send + 'static) -> Self;
    fn of(changes: impl IntoIterator<Item = Change, IntoIter: Send + 'static>) -> Self;
    fn as_of(self, position: u64) -> Self;                       // the state of an outside system
    fn empty() -> Self;
}
pub struct StartRequest { pub port: String, pub labels: Vec<String> }
impl StartRequest { fn wants(&self, label: &str) -> bool; }      // true for each label when the port names none

// Errors
impl Error {                                                     // does not implement std::error::Error
    fn retryable(why: impl Display) -> Self;
    fn permanent(why: impl Display) -> Self;
    fn after(self, wait: Duration) -> Self;                      // the soonest time to try again
    fn at(place: impl Into<String>, why: impl Display) -> Self;  // permanent, about one place of the definition: `config.joins[1].keys`
    fn from_anyhow(error: anyhow::Error) -> Self;                // retryable, with its causes; a PushError keeps its kind
    fn faults(&self) -> &[Fault];                                // each place that is wrong; empty for an error about something else
    fn as_push(&self) -> Option<&PushError>;
    fn is_retryable(&self) -> bool;
    fn wait(&self) -> Option<Duration>;                          // what `after` named
}
impl<E: std::error::Error + Send + Sync + 'static> From<E> for Error { /* retryable; a PushError keeps its kind */ }
pub struct Fault;                                                // place, reason
pub struct Faults;                                               // Default; collects them (1.10)
impl Faults {
    fn add(&mut self, place: impl Into<String>, why: impl Display);
    fn take<T>(&mut self, checked: Result<T>) -> Result<Option<T>>;        // the value of a check, or keeps its faults
    fn into_result(self) -> Result<()>;
}
pub async fn retry<T, F: Future<Output = Result<T>> + Send>(limit: Duration, work: impl FnMut() -> F + Send) -> Result<T>;
```

- A change, an item and a `Value` have two written forms, and they never mix. In the state of a component a value has its type beside it, inside a type of the author too: the state is MessagePack with the names of the fields. Everywhere else a value is plain JSON, also in a binary format that a reaction writes: a number, a text, a list, and a date as a text. A type that an author writes out can hold a `Value`. A node with several labels has the first as `label` and the others as `otherLabels`.
- The id of a record of starting data is made of the reader, its IN port, the number of the load and a count of the records in that load. It has no cause.
- The conversion of a `PushError` looks at the type. `DoesNotFit`, `NoSuchPort`, `SecondPush`, `WrongPosition` and `NotStorable` are permanent.
- `IndexHandle` has the calls that the query engine makes on its indexes today, so the engine can keep one for its whole life. Each call belongs to the step that runs. Only the joins of a query (`ElementIndex::set_joins`) do not: they are a setting of the index and not data, and a component calls it in `start`.
- `IndexHandle::delayed` is the query's own stored list of due work, in the same transaction as its state. `notify_at` is how the graph wakes the component when the time comes.
- `Value` is a type of the contract. Code that works with the query engine gets the value of the engine with `as_ref`. `SourceTime` and `GraphTime` are whole milliseconds since 1970, are read from text such as `2027-01-01T00:00:00Z`, and have `from_millis` and `as_millis`. In state they are numbers, and in JSON and settings texts.
- The prelude also has `sleep`, `Duration`, `Future`, `Stream`, `StreamExt`, `TryStreamExt` and `serde_json`.

What a host names, beside the types of today:

```rust
impl Entry {
    fn program_input() -> Entry;                                 // drasi.source/application
    fn object<C: Component>(object: C) -> ObjectEntry;           // .input, .state_store, .bootstrap(Bootstrap)
}
impl DrasiLib {
    async fn set_flow(&self, name: &str, flow: Flow) -> Result<()>;
    fn input(&self, name: &str) -> Result<ProgramInput>;         // ProgramInput::send(impl Into<Changes>) -> Result<(), PushError>
    fn results_view(&self, name: &str) -> Result<ResultsView>;
    async fn withdraw(&self, revision: u64) -> Result<u64>;      // the revision that put it back
    async fn add_plugins(&self, plugins: &dyn PluginSet) -> Result<()>;
}
pub enum Flow { On, Off, Drain }
pub enum Bootstrap { Inputs, None, Provider(String) }            // the three values of 4.3
pub enum RowChange<T> { Added(T), Updated { before: T, after: T }, Removed(T) }
pub enum PutBackReason { Failed { component: String, cause: String }, TimeLimit, Withdrawn, NewInstance, StoreFailed { cause: String } }
pub enum Persistence { Kept, Memory, Ended { last_on_disk: u64 } }
// ComponentInfo gets `flow: Flow`, `readers: Vec<Reader>`, `late: u64` and `gives_state: bool` (at least one OUT port gives it).
// Preview gets `loses: Vec<PlannedLoss>`, with `component`, `loss: Loss` and what is thrown away.
```

A plugin exports its types with `export_plugin!`, which writes the whole boundary from the same traits. `Entry::object`, `on_change` and `with_component_fn` hold code of the program, so they are for the program only.

What else an author can meet:

- `run` and a step can be dropped at any `await`. A step that had not finished is undone.
- Everything also runs on a runtime with one thread.
- The most that one push can carry out of a plugin is 64 MiB. A larger one is refused with `DoesNotFit`. Send it as several records.

### How the graph holds a component

For the engineers who write the engine. An author needs none of this.

- An author writes `async fn`. For each trait of an author the contract has a second trait that can be an object, and every component has it without writing it. Its methods return boxed futures that can move between threads.
- `ComponentObject` is what the graph holds: one value for each role, with the object in a `Box`. `any_mut()` gives the six hooks, and `any()` gives `present_state` and `settings_changed`, whatever the role is.
- `ComponentType::of::<Counter>()` is what the graph asks before there is an object: the kind, the schema of the settings, the ports, what a change loses, whether it gives its state, and `build`. `loss_of` takes a `Planned` with the settings in JSON. Whether a reader can start from a port is `graph_side::ReadOutPort::gives_state`: no port does when the component has no `present_state`. Settings come in as JSON. `export_plugin!` makes a list of these.
- What only the graph calls is in one module, `drasi_contracts::contract::graph_side`, and not on the types of the author: `build`, `outputs`, `step`, `writes_of`, `state_view`, `parts_of`, `position`, `record_id`, `record`, the trait `MarkRecord` for the marks of a record, and the traits `ReadPorts`, `ReadInPort` and `ReadOutPort`, which read the ports and the needs that a component declares. The prelude has none of it.
- One trait there, `GraphSide`, is the graph's side of every handle that an author gets. The engine implements it once. `check_port` answers `out.port(..)`.
- A step sends nothing while it runs. `Step` collects the records, the state and the notices, and `graph_side::writes_of` gives them to the graph after a success. After an error the graph drops them, and the step is undone. Only the writes to an index store go to the store at once, in its open transaction, which the graph then rolls back. A read in the step sees what the step wrote.
- The transforms and the schema of an OUT port are checked inside `Step::push`, so the author gets a refusal at once. `OutPortSpec::check` is the check of the schema.
- The graph drops what a step pushes for starting data. It fills in the time of each change when it takes a push (1.1, 1.2), and gives all records of one step one Source Time. A change of starting data without a time has the time 0. It marks a notice with `MarkRecord::notice`, with the time that was asked for.
- The graph gives each record the schema of the OUT port that it came from, with `MarkRecord::with_schema(&OutPortSpec)`. It does so for live records and for starting data, also from a bootstrap provider. All records of a port share one schema.
- A push of a source hands over the same collection, `StepWrites`, as one step. The graph answers when it has it. `StepWrites::log_position` is what the push said with `as_of`, and `graph_side::parts_of(present)` gives what the starting data said, with its changes.
- `ReadPorts::in_ports_for` takes the names of the inputs in the definition and gives the IN ports of the component, each with its labels. It refuses a name that does not fit.
- `run`, `present_state` and `settings_changed` take `&self`. `present_state` can run beside `run` and beside a step. `settings_changed` runs beside the `run` of a source and between two steps of a model or a reaction, never beside a step. A hook takes `&mut self`, so the graph must end the work first.
- The macros look in the author's `Cargo.toml` for the crate that gives the contract: `drasi-contracts`, then `drasi-plugin-sdk`, then `drasi-lib`. Each must have the module `contract`: the last two get it in later steps.
- `drasi_contracts::contract::testing` is a stand-in for the graph's side, for a test of one component without a graph. `LoneComponent::with_index::<C>(settings, IndexHandle, Arc<dyn SessionControl>)` builds one with an index store. Section 2.1 shows its calls. The state of the kit is always there, in memory, also without `ports.needs(Need::StateStore)`, which asks for a store on disk. `TestSide::log_positions(port)` gives what the pushes said with `as_of`. `TestSide::sent(port)` gives the changes as the component pushed them, and `TestSide::timed(port)` as a reader gets them, with the Source Time of each record. `TestSide::set_input_schema(port, schemas)` gives a schema to the records that the test makes for an IN port, and `TestSide::ports()` has the ports of the component.

## 6. Prior art

| Choice | Follows |
|---|---|
| A push answers at once and says why not | Aeron, `Publication.offer` |
| A source runs its own loop and pushes | Telegraf service inputs, Vector sources |
| Named OUT ports in one `push` | Vector, named outputs of `SourceSender` |
| A read, the state and the sends are one transaction, and an error undoes it | Apache NiFi, process session; Kafka Streams, exactly-once processing |
| One stored record, and a position for each reader | The log of PostgreSQL with replication slots |
| A cursor is stored with what was sent | Kafka Connect source offsets |
| A present state with its place in the log | PostgreSQL, the snapshot of a replication slot; Debezium snapshots |
| Return means delivered | OpenTelemetry Collector, `Consume` with a retryable or a permanent error |
| A key for the outside to refuse a second copy | HTTP idempotency keys |
| A request to be told at a time | Apache Flink timers, Kafka Streams punctuation |
| Settings with schema and defaults from one struct | serde and schemars |
| A test of one component with no outside system | Kafka Streams, `TopologyTestDriver`; Flink test harnesses |
| Ports with names on a component | GStreamer pads |
| Preview, then apply; a change with an expected revision | Terraform plan; Kubernetes `resourceVersion` |
| All-or-nothing with a time limit | Helm, `--atomic --timeout` |
| Current rows, then changes | Materialize `SUBSCRIBE`, Firestore listeners |

## 7. Choices made here

None of these is a rule. Each has the place that shows it.

| # | The point | The choice | Why | Seen in |
|---|---|---|---|---|
| 1 | How long `run` lives | While the component is Running. The switch does not end it. A return without an error leaves the component Running, and it sends nothing more. | The refusal must reach the source, which decides what to do. | 1.1 |
| 2 | The refusal of the switch that comes out of `run` | It does not fail the component. The graph calls `run` again when the switch is on. | A user who turns a switch off did not break anything. | 1.1 |
| 3 | Fields or state | Work methods take `&self`. | A field that a step changed could not be undone. A lock inside a field gets around this, so it is a guide and not a wall. | 1.2, 1.5 |
| 4 | Where a source keeps its place | `.with_state(key, value)` on the push. `.and(port, ..)` for a second port. | For a source a push is the step, and a step is stored whole. | 1.1 |
| 5 | Await on a push | A source awaits, a step does not. | Only the source has to know when the store has it. In a step the graph waits, after the step. | 1.1, 1.2 |
| 6 | Several changes from one cause | They are one record. An empty list sends nothing. | A step may send one record to each port. | 1.2 |
| 7 | One word for a model and a reaction | Both have `step`. | One way to receive. | 1.2, 1.3 |
| 8 | A reaction that sends in batches | No batch call, until question 1 is answered. | One step reads one record. | 1.3 |
| 9 | A step that fails | The component is Failed, starts again up to its limit, and goes on from the same record. The graph never tries one record in place and never skips one. `retry` is the author's tool. | One rule for every component. The outside system is the component's job. | 1.3 |
| 10 | The kind | `#[component("example/counter")]`, without the role. | The trait already says the role. | 1.1 |
| 11 | A component that is only its settings | The settings struct is the component, and `#[component]` writes `build`. | No fact is written twice. | 1.1 |
| 12 | The position of a present state | `Present::from`: a state that the graph keeps, with the position when `present_state` is called. `.as_of(..)` on it: a source with an outside state says where its data stands in its own log, on the starting data and on every push. Checked on a model (`choices.md`, choice 17). | Only the author knows where an outside state stands, and a place in the buffer was fragile. | 1.5, 1.6 |
| 13 | A component without `present_state` | It gives an empty present state, and a host can see that. **The price:** `all-orders` gets nothing from `rush-orders` when it starts. An author who does not want that keeps the output in state, as in 1.5. | A second run over the inputs would give some changes twice. | 1.2, 4.1 |
| 14 | A setting with no mark | The component begins again. The marks are `keeps_data` and `live`. | A component that does not say that it can keep its data has not kept it. | 1.10 |
| 15 | A change that the marks cannot judge | `loses` sees the old and the new settings and what changed at inputs and transforms, and it can refuse. | The component is asked before a planned change. | 1.10 |
| 16 | What `ports` sees | The settings. It can fail, declare a schema and labels, and say what the component needs. | A query has its ports and columns in its text. | 1.11 |
| 17 | A provider and several IN ports | One provider, asked once for each IN port. | A record always names its port. | 1.4, 1.8 |
| 18 | Records of starting data | The graph puts up to 100 changes of the stream into one record. | One transaction for each change would make a large start slow. The number is a guess, to be measured. | 1.5 |
| 19 | Delayed work for every component with a `step` | `notify_at`, not only for a query. | One general way. | 1.8 |
| 20 | When `stop` is called | After the drain. | It closes what the steps use. | 1.9 |
| 21 | A damaged object | One that panicked, or whose hook was cut off. | An author cannot say this about itself. | 1.9 |
| 22 | Work beside the steps | An optional `run(&self)` on a model and a reaction. Its error fails the component. | A reaction that serves clients needs it. | 5 |
| 23 | A function of the program | `on_change` is an entry with code. The builder gives the code again after a restart. | A logged graph must not refuse it because of how it was written. | 3.1 |
| 24 | An object of the program | It is an entry, `Entry::object`. There is no second request form. | The same request path as a definition. | 3.1 |
| 25 | Program input and results views | They are kinds that DrasiLib builds, so a logged graph has them too. | Only what DrasiLib cannot build again is refused there. | 3.1 |
| 26 | The switch for a host | One method with three values. It is an operation, not a part of the definition. | Start and stop of a component are operations too. | 3.1 |
| 27 | Begin again on purpose | One word on a request, `.begin_again(name)`. | Without it a user must remove the component and add it. | 3.2 |
| 28 | A removal | Never refused, and no word allows a loss. `preview` says what is lost. | One rule. A host that does not look first loses the data. | 3.1 |
| 29 | Memory or logged in YAML | One key, `graph`, with one shape. The default is `memory`. | One choice for the whole graph. | 4.2 |
| 30 | `stateStore` in a logged graph | Refused on a component and in `defaults`. | A step is stored whole in one store. | 4.2 |
| 31 | Settings of ports | One map `ports` on the component, for IN and OUT. | A connection has no parts. | 4.4 |
| 32 | The transforms of a query's inputs in code | One word, `Query::transforms(input, [..])`. It writes `ports.<input>.transforms`. | One place in the definition. | 4.4 |
| 33 | A schema in the code and in the definition | The definition wins. | Its transforms can change the form. | 4.4 |
| 34 | Default sizes | Buffer 1000 records, `reorderWindowMs` 0, 0 steps behind. | A window of 0 adds no delay. 0 steps behind is the safe one. The buffer is a guess, to be measured. | 4.4 |
| 35 | The role `service` | It stays, with `run` and no ports. | It exists today, and the rules do not name it. | 5 |
| 36 | Where the code lives | The contract is in `drasi-contracts`, and `drasi-plugin-sdk` gives it to an author. The kit is `drasi-scripted-components`, which needs only the contract, and `drasi-test-graph`, which needs `drasi-lib` and gives both to an author. The kit for one component is in the contract itself. `drasi-test-graph` is not built. | The unit tests of `drasi-lib` can use the first. An author names one crate for each job. | 1, 2 |
| 37 | A sender or a provider that cannot give its data | The reader is Failed, with the sender in the cause. The sender goes on. | The reader is the one that cannot work. Other readers have what they need. | 1.4, 1.5, 1.6 |
| 38 | A source without a place in its log | It begins at the present end. | Its readers load the table as it is now, so old changes would come twice. | 1.6 |
| 39 | What the labels of an IN port select | Only what a bootstrap provider gives. | Later changes come with every label. Starting data that is only a part of them would not agree with them. | 1.4, 1.8 |
| 40 | A refusal of a definition | It names every fault at once, each with its place. | A user sees all in one try. | 1.10 |

## 8. Checked against the rules

Checked by reading. The twelve requirements of `plan.md`, stage 2:

| # | Requirement | Where |
|---|---|---|
| 1 | One contract, in process and in a plugin | 1.12, 5. `Entry::object` and `on_change` are for the program only. |
| 2 | Settings, ports and work; no fact twice | 1.1 to 1.3, choices 10 and 11 |
| 3 | No empty hooks | 1.1, 5 |
| 4 | One way to send | 1.1, 1.2 |
| 5 | One way to receive, one transaction | 1.2, 1.3, 1.5 |
| 6 | State through the step, the same code in both graphs | 1.5, `.logged()` in 2.2. The index is a handle from `Build`. |
| 7 | Starting is the graph's work | 1.5. A source with an outside state also says where its data stands in its own log (1.6). |
| 8 | Where the readers are, the size, the check | 1.7 |
| 9 | Delayed work through a port | 1.8 |
| 10 | Source Time and Graph Time by name | `source_time`, `at` and `graph_time` in 5; 1.8 |
| 11 | A component never sets its state | 1.9 |
| 12 | A reaction says only that it has delivered | 1.3 |

The rules that an author or a host can see:

| Rule | Where |
|---|---|
| P3 the graph decides the state; a damaged object | 1.9 |
| P8 one setting for the retries | `instance.retryLimit` in 4.4 |
| P10 the requests of a person | `start_component`, `stop_component`, `retry_component` in 3.2 |
| K2 a connection has no parts | 4.5, 4.6 |
| C1 one OUT port for each IN port | 4.5 |
| C2 push onto a buffer, stored once | 1.1, 4.4 |
| C3 schema and transforms of an OUT port, error at once | `.schema` in 1.6, 4.4, `DoesNotFit` in 1.1 |
| C4 transforms of an IN port | 4.4 |
| C5 the join, its window (`reorderWindowMs`), late records | 4.4, `is_late` in 5, `late` in 3.1 |
| C6 one step, one transaction, zero or one record for each port | 1.2, 1.5; a source with two ports: `.and` in 1.1 |
| C7 a state store and an index store, or none | 1.5; declared in 1.11; `Build::index` in 5 |
| C8 two times | 1.8, 5 |
| C9 the graph makes the id | `record.id()` in 1.3, the same only until the component begins again |
| C10 a notice through a port | 1.8. A query uses the same call. |
| S3 a reader that loses its place is in error until a person starts it | the last test in 2.2, `start_component("audit")` in 3.1 |
| S4 the graph identifies slow readers | `slow` in 1.7 and 3.1 |
| S5 a component comes back where it was | 1.3 |
| S7 what each reader does | `readers` in 1.7 and 5 |
| S8 the size of a buffer | 1.7, 4.4 |
| S9 the check before a push | 1.7 |
| B1, B2, B3 the three ways to start | 4.3; for B2 see 1.5 and 1.6, and 1.1 for the time of starting data, for B3 see 1.4 |
| B4 the position of the stream | 1.5, 1.6, choice 12: checked on a model |
| B5 a reader that loads can lose its place | 4.4 |
| B6, B7 a complete restart, and its readers too | `.begin_again` in 3.2, `start_component` in 3.1 |
| F1 the switch is not the state | 1.1, 3.1 |
| F2 the three commands | 3.1 |
| F3 a refused push has a reason | 1.1 |
| G3 the switch is the user's | 3.1; after a restart: question 3 |
| G6 and rule 61 of the unit page: the component is asked what a change loses | 1.10; new ports lose the data: `choices.md`, choice 26 |
| M1 one choice, and a persisted store in a memory graph | 4.2 |
| L1, L2 one line of writes, and how far behind | 4.2 |
| L3 a source is answered when the store has it | 1.1 |
| L5 a logged graph refuses an object | 3.1 |
| L6 a push can wait for the store, never for a reader | 1.1, 1.7 |

## 9. For the owner

Only what no rule and no decision settles. The recommended answer is first.

**1. May a reaction send several records in one call?** `email` reads `big-orders`. The mail service needs 50 ms for a call, so one call for each record is 20 records a second. If `big-orders` sends 100 a second, `email` falls off the buffer after some seconds and is in error.

- A. Yes, for a reaction only. It may take the records that wait, up to a limit, and they are delivered together or not at all. The design must change first.
- B. No. One record, one call. The user makes the buffer larger or uses a faster service.
- C. Yes, for every component.

**2. May a running graph change from memory to logged?** A user tries `orders`, `big-orders` and `email` in memory. Then the user changes the definition to a logged graph and applies it.

- A. Yes, and every component begins again, as after a restart of the process.
- B. No. The user builds a new instance.
- C. Yes, and the components keep their data.

**3. You turn the switch of `orders` off, and tonight the process restarts. Is the switch still off?** One rules page says that each switch is as the user left it. The other says that commands such as start and stop are not stored.

- A. Yes, it is still off. The position is stored. The command still makes no revision and is no part of the definition.
- B. No. Every switch is on again after a restart.

**4. What becomes of isolation groups?** Today `big-orders` can run in a process of its own. The design says that a graph is in one process.

- A. They stay, and each group is a graph of its own, with the network at its edge. In a logged graph each has its own log.
- B. They stay in a memory graph only.
- C. They go.

**5. A shop sends the same order twice, because it saw no answer. Who drops the second one?** Today a source can ask DrasiLib to remember requests that it has accepted.

- A. The author of the source. It keeps the ids of the requests in its state.
- B. DrasiLib, with one more word on a push: `.once(request_id)`.

**6. `rush-orders` is a small filter that keeps no state. `all-orders` reads it and is started later. What does `all-orders` start with?** The rules say that a reader asks each sender for its present state. They do not say what a sender gives that keeps none.

- A. Nothing from `rush-orders`: `all-orders` gets only what comes from then on, and a preview tells the user so. An author who wants more writes the method that gives a present state. This is what the page has.
- B. The graph makes the start: it takes the present state of what `rush-orders` reads and passes it through the filter. The design must change first, and some changes can then arrive twice at `all-orders`.

**7. An order comes with a total of 0, and `big-orders` returns `100 / o.total`. What happens to the row of that order?** The expression cannot be worked out for this order. The other orders are right.

- A. The row goes while the expression fails, and comes back when the order has a total again. A reader never sees a wrong row. The user finds the order only in the log or in a count of failed rows.
- B. `big-orders` is Failed. The user sees it at once, but one wrong order stops the query for all orders.
- C. As today: the row keeps the value from before the change. A reader sees a value that is no longer true.

**8. `core.apply(definition)` removes everything that the definition does not name.** A user has `orders`, `big-orders` and `email`, writes a small file with `audit`, and calls `apply`. The three components and their data are gone. Adding `audit` needs `Request::merge(definition)`.

- A. The caller names one of the two each time: `apply(Request::whole(definition))` or `apply(Request::merge(definition))`. A bare definition is not taken.
- B. As on this page: a bare definition is the whole graph.

**9. A report has one OUT port for each table in its settings. The user adds a table. Does the report keep its data?**

- A. No. New settings that add or take away a port are a removal and an addition. The report begins again, and so do its readers. This is what the page has, and it needs no change of the design.
- B. The report is asked what it loses. When it can go on, the ports that stay keep their readers and their data, and only the new port starts empty. The design must change first.

**10. `big-orders` reads `orders` and `customers`. May it take old orders from the file `history` and the customers from `customers` itself?** Today `bootstrap` is one choice for the whole component: `history` is then asked for the customers too.

- A. No. One way to start for each component, as the rules say. The file must have the customers, or the user puts a component between.
- B. Yes. Each input has its own way to start. The rules B1 to B3 must change first.

**11. `orders` gives an old order as starting data and does not know when it was placed. Which time does the order have?** `late-orders` is a query that reports an order that is open for 30 minutes, with `drasi.trueFor`.

- A. The time 0, as rule B2 has it. A later change always updates the order. The price: at each start, `late-orders` reports every old open order at once. A source that knows the real time avoids this.
- B. The Graph Time at which the load began. `late-orders` then waits 30 minutes again after each start, and reports nothing too early. The price: a later change that carries an older time from its source could be judged older than the starting data, and be lost. Rule B2 must change first.

The next six came from writing the 17 tutorial stories as tests through this API (2026-12-30). Each is a place where the test was longer or more surprising than it should be.

**12. You change the graph, and you want to push data when the change is in use. One call or two?** Today it is two: `let change = core.apply(definition).await?;` and then `core.settled(change.revision).await?;`.

- A. One: `core.apply(definition).settled().await?`, and the same on every shortcut, as in `core.add_reaction("email", mail).settled().await?`. The form with two calls stays for a program that does something between them.
- B. Two, as today.

**13. You tell `orders` to drain. How does the program know that the drain is over?** Today it asks `core.component("orders")` again and again.

- A. `core.watch()` reports each change of a switch (on, draining, off), as it reports each change of a state. The command itself returns at once, because a command only sets the switch.
- B. The command returns only when the drain is over, as `stop_component` does.
- C. As today.

**14. A dashboard reads six queries through one results view. Which query is a row from?** Today a row does not say, and a change that a function of the program gets (`on_change`) does not say either.

- A. Each row and each change names the input that it came through: `change.from()` gives `"big-orders"`.
- B. As today. The program makes one view for each query.

**15. The program has sent an order into `orders`. When has `email` got it?** `settled` says that the graph has stopped changing. It says nothing about data. A program can follow the changes of a view, or count what a reaction got. A test cannot do that for every graph, and the counts do not show delayed work that is due, so the test graph of section 2.2 could not wait for the data with the public API. The page had A as its answer until that was found.

- A. `core.idle().await` returns when no component has a record that it can process, no step is in work and no delayed work is due. It is for tests and small programs, and it may never return while a source sends all the time. This is what the page has, and it is built with the test graph (choice 49).
- B. The same, but only for tests: behind a feature of the library, not among the methods of a host.
- C. Nothing. Data flows all the time, and a program that needs a result follows a view. A test then waits with a time limit of its own.

**16. `locations` is an input of the program. The process restarts. Who gives `nearby` the locations that were sent before the restart?** Today nobody does: an input of the program gives no present state, so the program sends everything again. Before this work an application source could give starting data.

- A. The program gives a function with the input, and the function returns what the program holds now: `core.input("locations")?.present_state(|| async { store.all_locations() })`. A reader that starts gets it. DrasiLib keeps no copy.
- B. DrasiLib keeps the latest row for each key of an input of the program, in the store of that source, and gives it.
- C. As today.

**17. `big-orders` lost its data and began again. Can the program see that?** Today `core.component("big-orders")` shows the state and the switch, and not that the component began again. The log has it.

- A. The answer gets a count of how often the component began again, and `core.watch()` reports each time.
- B. As today.

**18. A test wants `big-orders` to see that 30 minutes have passed. Who says what time it is in the graph?** The Graph Time follows the clock of the system. A test of delayed work then waits 30 minutes, or the test graph moves the clock of the whole process, which also moves every other timer.

- A. The host may give the clock: `with_graph_clock(clock)` on the builder. The test graph uses it, and its time begins at a fixed moment and moves only when the test moves it. A host can use it too, for a run over recorded data. This is what the page has (choice 49).
- B. The same, but only for tests: behind a feature of the library.

**19. A whole graph, built in code without YAML.** `Query::cypher(..)` and `Entry::of(..)` make one entry, and `core.add_source`, `add_continuous_model` and `add_reaction` send one entry each. A `GraphDefinition` is made only from text. So a program that builds `orders`, `big-orders` and `email` in code sends three requests, or writes YAML in a string. (From the tests of the tutorial stories.)

- A. A definition takes entries: `GraphDefinition::new().source("orders", entry).continuous_model("big-orders", query).reaction("email", entry)`, and one `apply` sends all three.
- B. As today.

**20. `big-orders` drains and stops. Can the program wait for the end of the drain?** `core.watch()` reports the states. It does not say that the drain has ended and nothing is waiting any more; `core.idle()` does, for the whole graph.

- A. As today: `idle()` is the answer.
- B. `watch()` also reports when the last waiting record of a component is done.

**21. `email` reads `orders` and `returns`. Its two inputs are written twice.** In the entry of a component with more than one IN port, the inputs name the port (`inputs: [{ from: orders, toPort: orders }, { from: returns, toPort: returns }]`), and a component type that names its ports in its settings says them again in `config`. (From the tests of the tutorial stories; seen with a test component, so it may be a habit of that component and not of the written form.)

- A. Look at it with the review of the written form, on a real component with two IN ports.
- B. No change.

**22. `audit` reads `orders`, and `orders` stops. `audit` is told the Graph Time at which `orders` stopped. Can the program see that time?** Today no call of the API gives it: `core.component("audit")` says that it waits and for whom.

- A. The answer of `core.component("audit")` gets the time with the wait.
- B. As today.

**23. Telemetry is set in two places.** The agreed page sets it on the builder (`with_telemetry`). The written form still has `instance.telemetry`, with nine keys: `profile`, `tracing`, `metrics`, `excludeMetrics`, `sampling`, `requireDistributedTracing`, `requirePluginMetrics`, `traceDirectives` and `linkLimits`. Two more went with the older loops.

- A. The written form keeps `instance.telemetry`, so that an operator sets it in the file, and the builder gives the default. Each key that has no effect on the new data path leaves.
- B. Only the builder: `instance.telemetry` leaves the written form, and a host that wants it in a file reads its own setting.

**24. From when does the time to `email` count?** An order is placed at 10:00:00, `orders` reads it at 10:00:05, and `email` is done at 10:00:06. The graph will report one time for each record that reaches the end of a reaction.

- A. One second: from the moment the graph took the record from `orders`. The five seconds before are for `orders` to report. This is what the plan has (choice 55).
- B. Six seconds: from the time of the order in the outside system. It is wrong when the two clocks differ, and starting data has no useful time.
- C. Both, as two series.

**25. Does every operator get that time, or only one who asks?**

- A. Every one, with the basic profile. The price is one allocation for each push and no clock read (counted; choice 55).
- B. Only with the debug profile.

**26. What does a trace show?** One order goes from `orders` to `big-orders` to `email`.

- A. One trace with every step in it, so one look shows where the time went. An order with a hundred readers makes one large trace (choice 55).
- B. A trace for each step, with a link to the one before.

**27. How does a series name the sender of a connection?** `audit` is 310 records behind `orders`.

- A. By the ID of `orders` only, as every series names a component today; a dashboard takes the name from the series that describes a component. A rename begins no new series (choice 55).
- B. By the ID and the name in each series.

**28. The schema of `orders` can be read in two places.** `core.component_schema("orders")` gives the schema that each OUT port of `orders` declares. `core.graph()` gives the same for every component.

- A. Both stay, as the page has it: the first is the short way for one component (choice 55).
- B. Only `graph()`: one way to read one thing, and `component_schema` leaves the API.

**29. `audit` runs and reads nothing yet, because `orders` has no object. Where does the program read that?** A component that does not load from its inputs takes its place on them only when each of its senders has an object (rule G10). Until then `audit` is Running, and nothing is wrong with it: the list of what needs fixing names `orders`, not `audit`.

```rust
let audit = core.component("audit").await?;
audit.waits_for_the_object_of      // ["orders"], and [] as soon as `orders` is built
```

- A. A field of its own, as built. `waiting_for` stays the list of what holds a component back from running, and this reader runs.
- B. An entry of `waiting_for`. Then every wait has one place, and a program that reads `waiting_for` must tell a component that runs from one that does not.

**30. `audit` is added by an all-or-nothing change that is not applied yet. Where does the program read that?** A component that such a change adds gets its place in the graph at once, and waits until the change is applied (rule 57 of the unit rules). Nothing is wrong with it, so the list of what needs fixing leaves it out.

```rust
let audit = core.component("audit").await?;
audit.state         // Pending
audit.waiting_for   // [DependencyWait::ItsChange { revision: 8 }], until revision 8 is applied or put back
```

- A. An entry of `waiting_for`, as built. The change is what holds the component back, and the entry names its revision.
- B. A field of its own on the component, and `waiting_for` stays empty. Then a program that asks "why does `audit` not run?" must read two places.

**31. A host writes `graph: { kind: logged, stateStore: disk }` and leaves `stepsBehind` out. How far may `disk` be behind?** `stepsBehind` says how many steps the graph may take before `disk` has them. A crash loses at most that many.

```yaml
graph: { kind: logged, stateStore: disk }                     # as built: the same as stepsBehind: 0
```

- A. 0, as built. Every step is stored as it happens, so a crash loses nothing that the graph took. A host writes a number to give some of that for speed.
- B. A number, such as 100. Faster with nothing said, and a crash can lose up to that many steps without the host having asked for it.
- C. Refused. A logged graph must say it.

**32. `email` is an object that the program built. The program wants it with other settings. What can it do?** The graph cannot build such an object again, so it cannot make one with other settings.

```rust
core.remove_component("email").await?;
core.add_reaction("email", Entry::object(Email::new(other_client)).input("big-orders")).await?;
```

- A. Remove it and add another, as built. Every other change of `email` is refused before it is accepted, and the text says this way out.
- B. `update_component` takes a new object and the graph exchanges the two. One call for the program, and one more path in the graph that only such objects use.

**33. Where do the ports of `email` come from, when the program hands over the object?** A written entry has settings, and the type reads its ports from them. An object has no entry with settings.

```rust
core.add_reaction("email", Entry::object(Email::new(client)).input("big-orders")).await?;
```

- A. From the type of the object, asked with empty settings, as built. A type that cannot say its ports without settings is refused, and the text says to register the type and write an entry.
- B. One more word, `Entry::object(email).settings(json)`. It serves a type whose ports depend on its settings, and it gives the object two places that hold its settings.

**34. An instance keeps its configuration on disk. Can its builder take an object of the program?** You decided that the keeping ends when such an instance takes an object. A request says so with `.ending_persistence()`. The builder has no such word.

```rust
let core = DrasiLib::builder().with_configuration_store(store).build().await?;
core.add_reaction("email", Entry::object(email)).ending_persistence().await?;
```

- A. The builder refuses the object, as built, and the text says to add it after the build with the word. So the keeping never ends without a line of the program that says so. (The end of the keeping itself is stage 6, step 14; until then the request is refused too.)
- B. A word on the builder, `.ending_persistence()`. One line less for the program, and an instance whose store is given and never written to.

**35. How many objects can one request bring?** The older `provide(batch)` took many at once. It is gone.

```rust
core.add_source("orders", Entry::object(orders)).await?;
core.add_reaction("email", Entry::object(email).input("orders")).await?;
```

- A. One request, one object, as built. A definition is text and brings none. The builder takes one in each `with_` call, so a program that begins with several writes them there.
- B. One request can bring several. Then a program can add `orders` and `email` in one step that is accepted whole or not at all.

**36. The program has not started DrasiLib yet, and it asks to start `email`. What happens?** `email` has `autoStart: false` in its definition.

```rust
let core = DrasiLib::builder().with_definition_yaml(text).build().await?;
core.start_component("email").await?;   // before core.start()
core.start().await?;
```

- A. Nothing runs before `core.start()`, and `core.start()` starts what the definition says, so `email` stays stopped until a start request that comes after it. This is the accepted design: a component runs only while DrasiLib runs. The answer of the early request says that DrasiLib does not run (`Started::InstanceNotRunning`). Built.
- B. `email` runs alone. Then a part of the graph can run in a DrasiLib that was never started, and the design model must change first.

**37. A plugin author writes a store. How does the store say that it can keep the log of a logged graph?** A host writes `graph: { kind: logged, stateStore: disk }`, and DrasiLib asks the store behind `disk`.

```rust
impl StateStore for RocksDbGraphStateStore {
    // ... the methods that every store has ...
    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> { Some(self) }   // the default answers None
}
```

- A. One method on the contract of a store, as above. A store that does not write it cannot keep a log, and a logged graph that names it waits in Pending with that cause. This is in the code since stage 7, step 15.
- B. A separate kind of plugin for the store of a log. Then a host that wants one disk for the state of its components and for the log must name two parts.

**38. An instance kept its configuration on disk and took an object of the program. What does `status()` say?** You decided that the keeping ends at that point and that a host can read it, with the last revision on disk. The instance kept `orders` and `big-orders` at revision 4, and `email` came as revision 5.

```rust
core.add_reaction("email", Entry::object(email)).ending_persistence().await?;
match core.status().persistence {
    Persistence::Kept => {}                          // every accepted revision is on disk
    Persistence::Memory => {}                        // the instance never kept anything
    Persistence::Ended { last_on_disk } => {}        // 4: a new instance on this store starts there
}
```

- A. A third value, as above. While an instance keeps, the last revision on disk is its own revision, so `Kept` carries no number. This is what stage 6, step 14a builds.
- B. `Kept { last_on_disk }` and `Ended { last_on_disk }`: the number is always there, and a host reads it in one place.

**39. A host asks for a logged graph, and its instance does not keep its configuration. What happens?** The log holds the data of each component under the ID of the component. An instance that keeps nothing gives every component a new ID at each start, so the next process finds no component for the data and erases the whole log.

```rust
DrasiLib::builder()
    .with_state_store("disk", rocksdb)
    .with_definition(text)             // graph: { kind: logged, stateStore: disk }
    .build().await                     // no configuration store that keeps
```

- A. The build refuses it and says why: a logged graph needs an instance that keeps its configuration. This is what stage 7, step 16 builds.
- B. The build takes it, and the IDs of the components are made from their names. Then a component that is removed and added again under its name gets its old data back.
- C. The build takes it and only says in `seed_outcome()` that the data does not outlive the process.

**40. A request can say how its change stops components (your decision 109). Are these the right names?** You said "drain then stop" and "stop".

```rust
core.remove_component("big-orders").drain_then_stop().await?;  // the same as without a word
core.remove_component("big-orders").stop_at_once().await?;     // what waits is lost
```

- A. `drain_then_stop` and `stop_at_once`, and in data `changeStop: drainThenStop` or `stopAtOnce`. The longer name keeps the second one apart from `core.stop()` and `stop_component`, which both drain.
- B. `drain_then_stop` and `stop`. Shorter, and your own words; then `stop` has two meanings in one program.

**41. The store of a logged graph is behind, or it has failed. What does `status()` say?** `disk` is full for a minute. No component has failed: each waits for `disk`, and the graph goes on from what `disk` has.

```rust
match core.status().await?.steps_behind {
    Some(steps) => println!("disk has all but the last {steps} steps"),
    None => println!("{:?}", core.needs_fixing().await?),   // disk is not open: who waits for it, and why
}
```

- A. One number, as above. Why `disk` is not there says `needs_fixing`, with its fix "provide the resource". An all-or-nothing change that was open then goes back, and the reason is `StoreFailed` with the error of `disk`. This is what stage 7, step 16c builds.
- B. A part of the status for the store: its name, the number, the most that the definition allows, and the last error. A host reads all of it in one place, and the error is then in two.
