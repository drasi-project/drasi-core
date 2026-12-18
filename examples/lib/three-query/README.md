# DrasiLib Stock Monitor Example

This is a standalone example crate demonstrating programmatic use of drasi-lib to build a real-time stock price monitoring system.

## Overview

The example shows how to:

- Use the HTTP source plugin to receive price updates
- Load initial data with the built-in application bootstrap provider
- Define multiple Cypher queries for continuous monitoring
- Attach the log reaction plugin to print query results directly to the console

The plugins are linked statically and registered with
`DrasiLib::builder().with_component_factories(...)`.

## Architecture

```
┌─────────────────┐     ┌──────────────────┐
│  Bootstrap File │────▶│                  │
│ (initial stocks)│     │                  │
└─────────────────┘     │   HTTP Source    │────┐
                        │  (port 9000)     │    │
┌─────────────────┐     │                  │    │
│  HTTP Events    │────▶│                  │    │
│ (price updates) │     └──────────────────┘    │
└─────────────────┘                             │
                                                ▼
                        ┌──────────────────────────────────────┐
                        │            3 Queries                 │
                        ├──────────────────────────────────────┤
                        │ 1. all-prices: All stock prices      │
                        │ 2. gainers: Stocks with price > prev │
                        │ 3. high-volume: Volume > 1M          │
                        └──────────────────────────────────────┘
                                                │
                                                ▼
                        ┌──────────────────────────────────────┐
                        │            Log Reaction                  │
                        │    (prints to console)               │
                        └──────────────────────────────────────┘
```

## Running

This is a standalone crate with its own `Cargo.toml`. Run it from this directory:

```bash
# Using the run script
./run.sh

# Or directly with cargo
cargo run

# With debug logging
RUST_LOG=debug cargo run
```

The first build may take a few minutes as it compiles dependencies.

## Initial Data

The example bootstraps with 5 stocks from `bootstrap_data.jsonl` (one JSON
record per line; `Node` records are loaded, other kinds are skipped):

| Symbol | Price   | Previous Close | Volume    |
|--------|---------|----------------|-----------|
| AAPL   | 175.50  | 173.00         | 5,000,000 |
| MSFT   | 380.25  | 382.00         | 2,500,000 |
| GOOGL  | 142.80  | 140.50         | 1,200,000 |
| TSLA   | 245.00  | 250.00         | 8,000,000 |
| NVDA   | 520.75  | 515.00         | 3,500,000 |

## Queries

### all-prices
Returns all stock prices with their details.

```cypher
MATCH (sp:stock_prices)
RETURN sp.symbol AS symbol,
       sp.price AS price,
       sp.previous_close AS previous_close,
       sp.volume AS volume
```

### gainers
Stocks where current price exceeds previous close.

```cypher
MATCH (sp:stock_prices)
WHERE sp.price > sp.previous_close
RETURN sp.symbol AS symbol,
       sp.price AS price,
       sp.previous_close AS previous_close,
       ((sp.price - sp.previous_close) / sp.previous_close * 100) AS gain_percent
```

### high-volume
Stocks with trading volume over 1 million.

```cypher
MATCH (sp:stock_prices)
WHERE sp.volume > 1000000
RETURN sp.symbol AS symbol,
       sp.price AS price,
       sp.volume AS volume
```

## Testing

Events are addressed to the HTTP source's component ID,
`5704c000-0000-4000-8000-000000000001` (`SOURCE_ID` in `main.rs`).

### Using curl

```bash
# Update AAPL price (triggers gainers query)
curl -X POST http://localhost:9000/sources/5704c000-0000-4000-8000-000000000001/events \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "update",
    "element": {
      "type": "node",
      "id": "price_AAPL",
      "labels": ["stock_prices"],
      "properties": {
        "symbol": "AAPL",
        "price": 180.00,
        "previous_close": 173.00,
        "volume": 7500000
      }
    }
  }'

# Insert new stock
curl -X POST http://localhost:9000/sources/5704c000-0000-4000-8000-000000000001/events \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "insert",
    "element": {
      "type": "node",
      "id": "price_AMZN",
      "labels": ["stock_prices"],
      "properties": {
        "symbol": "AMZN",
        "price": 178.25,
        "previous_close": 175.00,
        "volume": 4200000
      }
    }
  }'

# Delete a stock
curl -X POST http://localhost:9000/sources/5704c000-0000-4000-8000-000000000001/events \
  -H "Content-Type: application/json" \
  -d '{
    "operation": "delete",
    "id": "price_TSLA",
    "labels": ["stock_prices"]
  }'
```

### Using VS Code REST Client

Open `change.http` with the REST Client extension and click "Send Request" on any request.

### Viewing Results

The log reaction prints each query's changes to the console as they occur.
Query results leave DrasiLib only through a reaction: an application that
needs the current results declares an application reaction with a snapshot
input, which receives each input's current contents at every start and then
its changes (see `docs/reference/application-components.md`).

## HTTP Endpoints

### HTTP Source (port 9000)

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | /health | Health check |
| POST | /sources/{sourceId}/events | Single event |
| POST | /sources/{sourceId}/events/batch | Multiple events |

## Event Format

### Insert/Update

```json
{
  "operation": "insert",
  "element": {
    "type": "node",
    "id": "unique_id",
    "labels": ["stock_prices"],
    "properties": {
      "symbol": "TICKER",
      "price": 100.00,
      "previous_close": 99.00,
      "volume": 1000000
    }
  }
}
```

### Delete

```json
{
  "operation": "delete",
  "id": "unique_id",
  "labels": ["stock_prices"]
}
```

## Files

| File | Description |
|------|-------------|
| `Cargo.toml` | Crate manifest (standalone workspace) |
| `main.rs` | Example source code |
| `bootstrap_data.jsonl` | Initial stock data |
| `change.http` | REST client file for sending events |
| `run.sh` | Shell script to run the example |

## Dependencies

This crate depends on drasi-lib and the plugins via relative paths:

- `drasi-lib` - Core library, including the application bootstrap provider
- `drasi-host-sdk` - Registers statically linked plugins
- `drasi-source-http` - HTTP source plugin
- `drasi-reaction-log` - Log reaction plugin
- `drasi-continuous-model-query` - Continuous query plugin
