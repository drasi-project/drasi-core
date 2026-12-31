// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.7 A source that looks at its readers before it pushes.

use drasi_contracts::contract::testing::{Call, LoneComponent};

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

#[tokio::test]
async fn s9_makes_the_buffer_larger_for_a_slow_reader() -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let graph =
        LoneComponent::started::<OrderFeed>(serde_json::json!({ "address": address, "most": 6 }))
            .await?;
    let audit = Reader {
        name: "audit".to_owned(),
        port: "in".to_owned(),
        behind: 4,
        records_per_second: 5.0,
        slow: true,
        activity: Activity::Processing,
    };
    graph.side().set_size("orders", 2);
    graph.side().set_readers("orders", vec![audit]);

    let send = async {
        let (mut socket, _) = listener.accept().await?;
        tokio::io::AsyncWriteExt::write_all(&mut socket, b"1\n2\n3\n").await
    };
    let (ended, sent) = tokio::join!(graph.run_until("orders", 4), send);
    sent?;
    assert_eq!(ended.unwrap_err().to_string(), "the socket closed");
    let push = |id: &str| Call::Push {
        port: "orders".to_owned(),
        changes: Change::insert(Node::new("Order", id)).into(),
    };
    let resize = |records| Call::Resize {
        port: "orders".to_owned(),
        records,
    };
    assert_eq!(
        graph.side().calls(),
        [resize(4), push("1"), resize(6), push("2"), push("3")]
    );
    Ok(())
}
