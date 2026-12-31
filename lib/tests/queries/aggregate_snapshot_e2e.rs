// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Regressions for #680 through bootstrap, live diffs, and DrasiLib snapshots.

use std::sync::Arc;

use anyhow::Result;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::config::{QueryJoinConfig, QueryJoinKeyConfig};
use serde_json::{json, Value};

// The production Trading query and joins from drasi-server#201's recorded
// a2b6480-core-0.5.8 fixture. Only source transport is replaced by test channels.
const PORTFOLIO_SUMMARY: &str = "
    MATCH (p:portfolio)-[:OWNS_STOCK]->(s:stocks)-[:HAS_PRICE]->(sp:stock_prices)
    WITH sum(sp.price * p.quantity) AS totalValue,
         sum(toFloat(p.purchase_price) * p.quantity) AS totalCost,
         count(p) AS positionCount
    RETURN totalValue,
           totalCost,
           (totalValue - totalCost) AS totalProfitLoss,
           CASE WHEN totalCost > 0
                THEN ((totalValue - totalCost) / totalCost * 100)
                ELSE 0
           END AS totalProfitLossPercent,
           positionCount
";

fn node(source: &str, label: &str, id: &str, time: u64, properties: Value) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, id),
            labels: Arc::from([Arc::from(label)]),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(properties),
    }
}

fn price(symbol: &str, price: i64, time: u64) -> Element {
    node(
        "price-feed",
        "stock_prices",
        symbol,
        time,
        json!({"symbol": symbol, "price": price}),
    )
}

fn portfolio_rows() -> Vec<Element> {
    vec![
        node(
            "postgres-stocks",
            "stocks",
            "AAPL",
            1,
            json!({"symbol": "AAPL"}),
        ),
        node(
            "postgres-stocks",
            "stocks",
            "MSFT",
            1,
            json!({"symbol": "MSFT"}),
        ),
        node(
            "postgres-stocks",
            "portfolio",
            "1",
            1,
            json!({"id": 1, "symbol": "AAPL", "quantity": 10, "purchase_price": "80"}),
        ),
        node(
            "postgres-stocks",
            "portfolio",
            "2",
            1,
            json!({"id": 2, "symbol": "MSFT", "quantity": 5, "purchase_price": "200"}),
        ),
    ]
}

fn join(id: &str, keys: &[(&str, &str)]) -> QueryJoinConfig {
    QueryJoinConfig {
        id: id.to_string(),
        keys: keys
            .iter()
            .map(|(label, property)| QueryJoinKeyConfig {
                label: label.to_string(),
                property: property.to_string(),
            })
            .collect(),
    }
}

fn portfolio_joins() -> Vec<QueryJoinConfig> {
    vec![
        join(
            "OWNS_STOCK",
            &[("portfolio", "symbol"), ("stocks", "symbol")],
        ),
        join(
            "HAS_PRICE",
            &[("stocks", "symbol"), ("stock_prices", "symbol")],
        ),
    ]
}

fn summary(total_value: f64, total_cost: f64, position_count: i64) -> Value {
    json!({
        "totalValue": total_value,
        "totalCost": total_cost,
        "totalProfitLoss": total_value - total_cost,
        "totalProfitLossPercent": (total_value - total_cost) / total_cost * 100.0,
        "positionCount": position_count,
    })
}

#[tokio::test]
async fn trading_bootstrap_reuses_the_same_solver_in_both_source_orders() -> Result<()> {
    use drasi_core::{
        evaluation::{context::QueryPartEvaluationContext, functions::FunctionRegistry},
        query::QueryBuilder,
    };
    use drasi_functions_cypher::CypherFunctionSet;
    use drasi_query_cypher::CypherParser;
    for prices_first in [false, true] {
        let functions = Arc::new(FunctionRegistry::new()).with_cypher_function_set();
        let query = QueryBuilder::new(
            PORTFOLIO_SUMMARY,
            Arc::new(CypherParser::new(functions.clone())),
        )
        .with_function_registry(functions)
        .with_joins(portfolio_joins().into_iter().map(Into::into).collect())
        .try_build()
        .await?;
        let prices = vec![price("AAPL", 110, 1), price("MSFT", 180, 1)];
        let changes = if prices_first {
            prices
                .into_iter()
                .chain(portfolio_rows())
                .collect::<Vec<_>>()
        } else {
            portfolio_rows()
                .into_iter()
                .chain(prices)
                .collect::<Vec<_>>()
        };
        let mut last = None;
        for element in changes {
            for diff in query
                .process_source_change(SourceChange::Insert { element })
                .await?
            {
                match diff {
                    QueryPartEvaluationContext::Adding { after, .. }
                    | QueryPartEvaluationContext::Updating { after, .. }
                    | QueryPartEvaluationContext::Aggregation { after, .. } => {
                        last = Some(serde_json::to_value(after)?);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            last,
            Some(summary(2000.0, 1800.0, 2)),
            "prices_first={prices_first}"
        );
    }
    Ok(())
}
