// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The few commands of the server that the indexes use, answered in memory over a pipe, for conformance tests that need no container.

use std::collections::{BTreeMap, BTreeSet};

use redis::aio::MultiplexedConnection;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf};

/// A connection to a new server without a key.
pub(crate) async fn connect() -> MultiplexedConnection {
    let (client, server) = tokio::io::duplex(1 << 16);
    tokio::spawn(Server::default().serve(server));
    let info = redis::RedisConnectionInfo::default();
    let connection = MultiplexedConnection::new(&info, client).await;
    let (connection, driver) = connection.expect("a connection");
    tokio::spawn(driver);
    connection
}

/// The keys of the server.
#[derive(Default)]
struct Server {
    sets: BTreeMap<String, BTreeSet<Vec<u8>>>,
    sorted_sets: BTreeMap<String, BTreeMap<Vec<u8>, f64>>,
    hashes: BTreeMap<String, BTreeMap<Vec<u8>, Vec<u8>>>,
    strings: BTreeMap<String, Vec<u8>>,
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn bulk(bytes: &[u8]) -> Vec<u8> {
    [format!("${}\r\n", bytes.len()).as_bytes(), bytes, b"\r\n"].concat()
}

fn array(items: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let items: Vec<_> = items.into_iter().collect();
    [format!("*{}\r\n", items.len()).into_bytes(), items.concat()].concat()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("a text")
}

/// The entries with their scores, if they are asked for.
fn entries<'a>(
    entries: impl IntoIterator<Item = (&'a Vec<u8>, &'a f64)>,
    with_scores: bool,
) -> Vec<u8> {
    let entries = entries.into_iter().flat_map(|(member, score)| {
        let score = with_scores.then(|| bulk(score.to_string().as_bytes()));
        std::iter::once(bulk(member)).chain(score)
    });
    array(entries)
}

fn score(bytes: &[u8]) -> f64 {
    text(bytes).parse().expect("a score")
}

/// The most entries of an answer, from the end of a command.
fn limit(arguments: &[Vec<u8>]) -> usize {
    match arguments {
        [] => usize::MAX,
        [limit, first, most] => {
            assert_eq!((text(limit), text(first)), ("LIMIT".into(), "0".into()));
            text(most).parse().expect("a limit")
        }
        other => panic!("{other:?}"),
    }
}

impl Server {
    /// The entries of a sorted set, the lowest score first.
    fn sorted(&self, key: &str) -> Vec<(&Vec<u8>, &f64)> {
        let mut entries: Vec<_> = self.sorted_sets.get(key).into_iter().flatten().collect();
        entries.sort_by(|a, b| a.1.total_cmp(b.1));
        entries
    }

    /// Every key, with the name of its type.
    fn keys(&self) -> impl Iterator<Item = (&String, &'static str)> {
        let sets = self.sets.keys().map(|key| (key, "set"));
        let sorted_sets = self.sorted_sets.keys().map(|key| (key, "zset"));
        let hashes = self.hashes.keys().map(|key| (key, "hash"));
        let strings = self.strings.keys().map(|key| (key, "string"));
        sets.chain(sorted_sets).chain(hashes).chain(strings)
    }

    fn answer(&mut self, command: &[Vec<u8>]) -> Vec<u8> {
        let (name, arguments) = command.split_first().expect("a command");
        let name = text(name);
        if name == "CLIENT" {
            return b"+OK\r\n".to_vec();
        }
        let key = text(&arguments[0]);
        let rest = &arguments[1..];
        let answer = match name.as_str() {
            "DEL" => {
                let set = self.sets.remove(&key).is_some();
                let sorted_set = self.sorted_sets.remove(&key).is_some();
                let hash = self.hashes.remove(&key).is_some();
                let string = self.strings.remove(&key).is_some();
                number(usize::from(set || sorted_set || hash || string))
            }
            "EXISTS" => {
                let exists = self.keys().any(|(it, _)| *it == key);
                number(usize::from(exists))
            }
            "SET" => {
                self.strings.insert(key, rest[0].clone());
                b"+OK\r\n".to_vec()
            }
            "GET" => match self.strings.get(&key) {
                Some(value) => bulk(value),
                None => b"$-1\r\n".to_vec(),
            },
            "SADD" => {
                let set = self.sets.entry(key).or_default();
                number(rest.iter().filter(|it| set.insert(it.to_vec())).count())
            }
            "SREM" => {
                let set = self.sets.entry(key).or_default();
                number(rest.iter().filter(|it| set.remove(*it)).count())
            }
            "SISMEMBER" => {
                let set = self.sets.get(&key);
                number(usize::from(set.is_some_and(|set| set.contains(&rest[0]))))
            }
            "SMEMBERS" => array(self.sets.get(&key).into_iter().flatten().map(|it| bulk(it))),
            "ZADD" => {
                let set = self.sorted_sets.entry(key).or_default();
                let mut added = 0;
                for pair in rest.chunks(2) {
                    added += usize::from(set.insert(pair[1].clone(), score(&pair[0])).is_none());
                }
                number(added)
            }
            "ZREM" => {
                let set = self.sorted_sets.entry(key).or_default();
                number(rest.iter().filter(|it| set.remove(*it).is_some()).count())
            }
            "ZRANGEBYSCORE" => {
                let scores = score(&rest[0])..=score(&rest[1]);
                assert_eq!(rest[2], b"WITHSCORES");
                let found = self.sorted(&key).into_iter();
                let found = found.filter(|(_, score)| scores.contains(score));
                entries(found.take(limit(&rest[3..])), true)
            }
            "ZRANGE" => match rest[2].as_slice() {
                b"WITHSCORES" => {
                    assert_eq!(rest[..2], [b"0".to_vec(), b"-1".to_vec()]);
                    entries(self.sorted(&key), true)
                }
                b"BYSCORE" => {
                    assert_eq!((&rest[1], &rest[3]), (&b"-inf".to_vec(), &b"REV".to_vec()));
                    let last = score(&rest[0]);
                    let found = self.sorted(&key).into_iter().rev();
                    let found = found.filter(|(_, score)| **score <= last);
                    entries(found.take(limit(&rest[4..])), false)
                }
                other => panic!("{other:?}"),
            },
            "HSET" => {
                let hash = self.hashes.entry(key).or_default();
                let added = rest.chunks(2).filter(|field| {
                    let [name, value] = field else {
                        panic!("{field:?}")
                    };
                    hash.insert(name.clone(), value.clone()).is_none()
                });
                number(added.count())
            }
            "HDEL" => {
                let hash = self.hashes.entry(key).or_default();
                number(rest.iter().filter(|it| hash.remove(*it).is_some()).count())
            }
            "HGET" => match self.hashes.get(&key).and_then(|hash| hash.get(&rest[0])) {
                Some(value) => bulk(value),
                None => b"$-1\r\n".to_vec(),
            },
            // Its pattern is a prefix and a star. One answer has every key.
            "SCAN" => {
                let option = |name: &[u8]| {
                    let pair = rest.chunks(2).find(|pair| pair[0] == name);
                    pair.map(|pair| text(&pair[1]))
                };
                let pattern = option(b"MATCH").expect("a pattern");
                let prefix = pattern.strip_suffix('*').expect("a prefix");
                let wanted = option(b"TYPE");
                let keys = self.keys().filter(|(key, kind)| {
                    key.starts_with(prefix) && wanted.as_ref().is_none_or(|it| it == kind)
                });
                let keys = array(keys.map(|(key, _)| bulk(key.as_bytes())));
                array([bulk(b"0"), keys])
            }
            other => panic!("the server does not know {other}"),
        };
        // A server has no empty keys.
        self.sets.retain(|_, set| !set.is_empty());
        self.sorted_sets.retain(|_, set| !set.is_empty());
        self.hashes.retain(|_, hash| !hash.is_empty());
        answer
    }

    /// Answers until the client is gone.
    async fn serve(mut self, stream: DuplexStream) {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let mut transaction: Option<Vec<Vec<Vec<u8>>>> = None;
        while let Some(command) = next_command(&mut reader).await {
            let answer = match command[0].as_slice() {
                b"MULTI" => {
                    transaction = Some(Vec::new());
                    b"+OK\r\n".to_vec()
                }
                b"EXEC" => {
                    let commands = transaction.take().expect("a transaction");
                    array(commands.iter().map(|command| self.answer(command)))
                }
                _ => match &mut transaction {
                    Some(commands) => {
                        commands.push(command);
                        b"+QUEUED\r\n".to_vec()
                    }
                    None => self.answer(&command),
                },
            };
            if writer.write_all(&answer).await.is_err() {
                return;
            }
        }
    }
}

/// Reads a command: an array of byte strings.
async fn next_command(reader: &mut BufReader<ReadHalf<DuplexStream>>) -> Option<Vec<Vec<u8>>> {
    let parts = length(reader, '*').await?;
    let mut command = Vec::new();
    for _ in 0..parts {
        let mut part = vec![0; length(reader, '$').await? + 2];
        reader.read_exact(&mut part).await.ok()?;
        part.truncate(part.len() - 2);
        command.push(part);
    }
    Some(command)
}

async fn length(reader: &mut BufReader<ReadHalf<DuplexStream>>, kind: char) -> Option<usize> {
    let mut line = String::new();
    reader.read_line(&mut line).await.ok()?;
    line.strip_prefix(kind)?.trim_end().parse().ok()
}
