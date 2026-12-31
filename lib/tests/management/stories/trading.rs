// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Trading: the sources run and prices come all the time. The app adds its queries when a
//! run starts, and the user adds and removes two more.

use std::cell::Cell;

use drasi_lib::{contract::prelude::*, management::Request, DrasiError, DrasiLib, Entry};
use drasi_scripted_components::Scripts;
use serde_json::{json, Value as Json};

use super::host::{
    all_printed, all_run, at_rest, definition, done, file, is_untouched, needs_fixing, printed,
    program, shows, shut_down, started, Database,
};

fn stock(symbol: &str, name: &str, sector: &str) -> Node {
    let node = Node::new("stocks", format!("stocks:{symbol}")).set("symbol", symbol);
    node.set("name", name).set("sector", sector)
}

fn position(id: i64, symbol: &str, quantity: i64, purchase_price: f64) -> Node {
    let node = Node::new("portfolio", format!("portfolio:{id}")).set("id", id);
    let node = node.set("symbol", symbol).set("quantity", quantity);
    node.set("purchase_price", purchase_price)
}

/// An order of one hour ago, which is stale after 10 seconds and expires after 20.
fn limit_order(id: i64, symbol: &str, target: f64, status: &str) -> Node {
    let node = Node::new("limit_orders", format!("limit_orders:{id}")).set("id", id);
    let node = node.set("symbol", symbol).set("order_type", "buy");
    let node = node.set("target_price", target).set("quantity", 10);
    let node = node.set("status", status).set("stale_duration", 10);
    let node = node.set("expire_duration", 20).set("created_at", "09:00");
    node.set("expires_at", "09:20")
}

/// The price now, and what the stock closed at and how many were sold.
fn price(symbol: &str, price: f64) -> Node {
    let (previous, volume) = match symbol {
        "AAPL" => (200.0, 50_000_000),
        "MSFT" => (400.0, 5_000_000),
        _ => (200.0, 20_000_000),
    };
    let node = Node::new("stock_prices", format!("price_{symbol}")).set("symbol", symbol);
    let node = node.set("price", price).set("previous_close", previous);
    node.set("volume", volume)
}

fn postgres(scripts: &Scripts) -> Database {
    let watched = Node::new("watchlist", "watchlist:TSLA").set("symbol", "TSLA");
    let rows = [
        stock("AAPL", "Apple Inc.", "Technology"),
        stock("MSFT", "Microsoft Corporation", "Technology"),
        stock("TSLA", "Tesla Inc.", "Automotive"),
        position(1, "AAPL", 100, 137.5),
        position(2, "MSFT", 50, 375.0),
        watched,
    ];
    Database::behind(scripts, "postgres-stocks", rows)
}

fn broker(scripts: &Scripts) -> Database {
    let rows = [limit_order(1, "AAPL", 250.0, "pending"), limit_order(2, "MSFT", 390.0, "stale")];
    Database::behind(scripts, "postgres-broker", rows)
}

fn prices(scripts: &Scripts) -> Database {
    let rows = [price("AAPL", 175.0), price("MSFT", 390.0), price("TSLA", 210.0)];
    Database::behind(scripts, "price-feed", rows)
}

const SOURCES: [&str; 3] = ["postgres-stocks", "postgres-broker", "price-feed"];

/// The eleven queries of the tutorial, and the reaction that the browser reads.
const APP: [&str; 12] = [
    "watchlist-query",
    "portfolio-query",
    "top-gainers-query",
    "top-losers-query",
    "high-volume-query",
    "price-ticker-query",
    "sector-performance-query",
    "portfolio-summary-query",
    "active-orders-query",
    "stale-orders-query",
    "expiring-orders-query",
    "sse-stream",
];

/// The query has these rows.
async fn has(core: &DrasiLib, query: &str, rows: &[Json]) -> anyhow::Result<()> {
    let rows: Vec<_> = rows.iter().map(Json::to_string).collect();
    let rows: Vec<_> = rows.iter().map(String::as_str).collect();
    shows(core, query, &rows).await
}

/// How much the price has changed since the last close.
fn percent(price: f64, previous: f64) -> f64 {
    (price - previous) / previous * 100.0
}

// ---------------------------------------------------------------------
// Story 13: many queries are added to a graph that has only sources.
// ---------------------------------------------------------------------

/// No price waits until the queries run, and no query misses one.
#[tokio::test]
async fn story_13_queries_are_added_while_prices_come() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let stocks = postgres(&scripts);
    let orders = broker(&scripts);
    let mut feed = prices(&scripts);
    let program = program(&scripts).with_definition_file(file("trading/trading-sources-only.yaml"));
    let core = started(program).await?;
    all_run(&core, &SOURCES).await?;

    // The feed goes on until every query runs. `ticker` is added with them, and prints
    // each price that `price-ticker-query` has from its start on.
    let settled = Cell::new(false);
    let mut added = definition("trading/app.yaml")?;
    assert_eq!(added.continuous_models.len(), 11);
    added
        .reactions
        .extend(definition("trading/ticker.yaml")?.reactions);
    let app = async {
        let added = done(&core, core.apply(Request::merge(added))).await;
        settled.set(true);
        added
    };
    let sends = async {
        let mut sent = vec![175.0];
        while !settled.get() {
            let next = 1000.0 + sent.len() as f64;
            feed.update(price("AAPL", next)).await?;
            sent.push(next);
        }
        assert!(sent.len() > 5, "{sent:?} while the queries were added");
        feed.update(price("AAPL", 275.0)).await?;
        feed.update(price("TSLA", 110.0)).await?;
        sent.push(275.0);
        anyhow::Ok(sent)
    };
    let (app, sent) = tokio::join!(app, sends);
    app?;
    let sent = sent?;
    at_rest(&core).await?;
    all_run(&core, &SOURCES).await?;
    all_run(&core, &APP).await?;
    assert_eq!(needs_fixing(&core).await?, [""; 0]);
    for source in SOURCES {
        is_untouched(&scripts.script(source));
    }

    // `ticker` has every price of Apple from the one that it started with, each once.
    let ticker = scripts.script("ticker").received();
    let apple = ticker.iter().filter_map(|change| change.item());
    let apple = apple.filter(|row| row.text("symbol") == Some("AAPL"));
    let got: Vec<_> = apple.filter_map(|row| row.number("price")).collect();
    assert!(
        !got.is_empty() && sent.ends_with(&got),
        "{got:?} of {sent:?}"
    );

    let (apple, microsoft, tesla) = (
        percent(275.0, 200.0),
        percent(390.0, 400.0),
        percent(110.0, 200.0),
    );
    let listed = |symbol, name, price: f64, previous: f64| {
        json!({ "symbol": symbol, "name": name, "price": price, "previousClose": previous,
                "changePercent": percent(price, previous) })
    };
    let tesla_now = listed("TSLA", "Tesla Inc.", 110.0, 200.0);
    let microsoft_now = listed("MSFT", "Microsoft Corporation", 390.0, 400.0);
    let apple_now = listed("AAPL", "Apple Inc.", 275.0, 200.0);
    has(&core, "watchlist-query", std::slice::from_ref(&tesla_now)).await?;
    has(&core, "top-gainers-query", &[apple_now]).await?;
    has(&core, "top-losers-query", &[tesla_now, microsoft_now]).await?;
    let sold = |symbol, name, price: f64, volume, percent: f64| {
        json!({ "symbol": symbol, "name": name, "price": price, "volume": volume,
                "changePercent": percent })
    };
    let volumes = [
        sold("AAPL", "Apple Inc.", 275.0, 50_000_000, apple),
        sold("TSLA", "Tesla Inc.", 110.0, 20_000_000, tesla),
    ];
    has(&core, "high-volume-query", &volumes).await?;
    let tick = |symbol, price: f64, previous: f64| {
        json!({ "symbol": symbol, "price": price, "previousClose": previous,
                "changePercent": percent(price, previous) })
    };
    let ticks_before = [
        tick("AAPL", 275.0, 200.0),
        tick("MSFT", 390.0, 400.0),
        tick("TSLA", 110.0, 200.0),
    ];
    has(&core, "price-ticker-query", &ticks_before).await?;
    let sectors = [
        json!({ "sector": "Technology", "stockCount": 2, "totalVolume": 55_000_000.0,
                "avgChangePercent": (apple + microsoft) / 2.0, "minPrice": 275.0, "maxPrice": 390.0 }),
        json!({ "sector": "Automotive", "stockCount": 1, "totalVolume": 20_000_000.0,
                "avgChangePercent": tesla, "minPrice": 110.0, "maxPrice": 110.0 }),
    ];
    has(&core, "sector-performance-query", &sectors).await?;
    let held = |id, symbol, name, quantity: f64, paid: f64, price: f64| {
        json!({ "id": id, "symbol": symbol, "name": name, "quantity": quantity as i64,
                "purchasePrice": paid, "currentPrice": price, "currentValue": price * quantity,
                "costBasis": paid * quantity, "profitLoss": (price - paid) * quantity,
                "profitLossPercent": percent(price, paid) })
    };
    let positions = [
        held(1, "AAPL", "Apple Inc.", 100.0, 137.5, 275.0),
        held(2, "MSFT", "Microsoft Corporation", 50.0, 375.0, 390.0),
    ];
    has(&core, "portfolio-query", &positions).await?;
    let summary = json!({ "totalValue": 47000.0, "totalCost": 32500.0,
        "totalProfitLoss": 14500.0, "totalProfitLossPercent": percent(47000.0, 32500.0),
        "positionCount": 2 });
    has(&core, "portfolio-summary-query", &[summary]).await?;

    let order = |id, symbol, target: f64, price: f64, status| {
        json!({ "id": id, "symbol": symbol, "orderType": "buy", "targetPrice": target,
                "currentPrice": price, "quantity": 10, "status": status, "createdAt": "09:00",
                "expiresAt": "09:20", "distancePercent": percent(target, price) })
    };
    let active = [
        order(1, "AAPL", 250.0, 275.0, "pending"),
        order(2, "MSFT", 390.0, 390.0, "stale"),
    ];
    has(&core, "active-orders-query", &active).await?;
    let stale = json!({ "id": 1, "symbol": "AAPL", "orderType": "buy", "targetPrice": 250.0,
        "quantity": 10, "createdAt": "09:00", "expiresAt": "09:20", "alertType": "STALE",
        "alertMessage": "Order pending past halfway to expiry" });
    has(&core, "stale-orders-query", &[stale]).await?;
    let expired = json!({ "id": 2, "symbol": "MSFT", "orderType": "buy", "targetPrice": 390.0,
        "quantity": 10, "expiresAt": "09:20", "alertType": "EXPIRED",
        "alertMessage": "Order expired - time limit reached" });
    has(&core, "expiring-orders-query", &[expired]).await?;
    // Each query has loaded each of its sources once: seven read the stocks, three the
    // orders, and nine the prices.
    assert_eq!((stocks.loads(), orders.loads(), feed.loads()), (7, 3, 9));

    // A reader that starts empty has only what comes after.
    let ticks = Entry::kind("test.reaction/scripted").input("price-ticker-query");
    let ticks = ticks.bootstrap(drasi_lib::Bootstrap::None);
    done(&core, core.add_reaction("ticks", ticks)).await?;
    feed.update(price("MSFT", 410.0)).await?;
    let [_, before, _] = ticks_before;
    let after = tick("MSFT", 410.0, 400.0);
    let microsoft = [format!("UPDATE {before} -> {after}")];
    let ticks = scripts.script("ticks");
    assert_eq!(printed(&ticks, 1).await?, microsoft);
    shut_down(core).await?;
    assert_eq!(all_printed(&ticks), microsoft);
    Ok(())
}

// ---------------------------------------------------------------------
// Story 14: readers are removed first, then what they read (section 5).
// ---------------------------------------------------------------------

#[tokio::test]
async fn story_14_readers_are_removed_before_what_they_read() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let postgres = postgres(&scripts);
    let _orders = broker(&scripts);
    let mut feed = prices(&scripts);
    let program = program(&scripts).with_definition_file(file("trading/trading-sources-only.yaml"));
    let core = started(program).await?;
    for part in ["trading/app.yaml", "trading/exercise.yaml"] {
        done(&core, core.apply(Request::merge(definition(part)?))).await?;
    }
    let loads = (postgres.loads(), feed.loads());

    // MSFT and TSLA are above 200. AAPL comes above it, and falls below it again.
    let stream = scripts.script("tutorial-exercise-stream");
    feed.update(price("AAPL", 210.0)).await?;
    printed(&stream, 2).await?;
    feed.update(price("AAPL", 170.0)).await?;
    let counts = [
        r#"ADD {"alertCount":2}"#,
        r#"UPDATE {"alertCount":2} -> {"alertCount":3}"#,
        r#"UPDATE {"alertCount":3} -> {"alertCount":2}"#,
    ];
    assert_eq!(printed(&stream, 3).await?, counts);

    for name in [
        "tutorial-exercise-stream",
        "tutorial-price-alert-count",
        "tutorial-price-alerts",
    ] {
        done(&core, core.remove_component(name)).await?;
        let gone = core.component(name).await;
        assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
        all_run(&core, &SOURCES).await?;
        all_run(&core, &APP).await?;
        assert_eq!(needs_fixing(&core).await?, [""; 0]);
    }
    let readers = core.component("price-ticker-query").await?.readers;
    let readers: Vec<_> = readers.iter().map(|reader| reader.name.as_str()).collect();
    assert_eq!(readers, ["sse-stream"]);

    // The other queries go on with what they have: nobody loaded the tables again.
    feed.update(price("AAPL", 220.0)).await?;
    let tick = |symbol, price: f64, previous: f64| {
        json!({ "symbol": symbol, "price": price, "previousClose": previous,
                "changePercent": percent(price, previous) })
    };
    let ticker = [
        tick("TSLA", 210.0, 200.0),
        tick("AAPL", 220.0, 200.0),
        tick("MSFT", 390.0, 400.0),
    ];
    has(&core, "price-ticker-query", &ticker).await?;
    assert_eq!((postgres.loads(), feed.loads()), loads);
    for source in SOURCES {
        is_untouched(&scripts.script(source));
    }
    shut_down(core).await?;
    assert_eq!(all_printed(&stream), counts);
    Ok(())
}
