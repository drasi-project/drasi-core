// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use prost::Message;
use redis::{FromRedisValue, ToRedisArgs};

use super::{StoredFutureElementRef, StoredFutureElementRefWithContext};

fn corrupt_future_ref(error: prost::DecodeError) -> redis::RedisError {
    redis::RedisError::from((
        redis::ErrorKind::TypeError,
        "Stored future element reference is not decodable",
        error.to_string(),
    ))
}

impl FromRedisValue for StoredFutureElementRef {
    fn from_redis_value(v: &redis::Value) -> redis::RedisResult<Self> {
        match v {
            redis::Value::BulkString(data) => {
                StoredFutureElementRef::decode(data.as_slice()).map_err(corrupt_future_ref)
            }
            _ => Err(redis::RedisError::from((
                redis::ErrorKind::TypeError,
                "Invalid Response type for future element reference",
            ))),
        }
    }
}

impl ToRedisArgs for &StoredFutureElementRef {
    fn write_redis_args<W>(&self, out: &mut W)
    where
        W: ?Sized + redis::RedisWrite,
    {
        let data = self.encode_to_vec();
        out.write_arg(data.as_slice());
    }
}

impl FromRedisValue for StoredFutureElementRefWithContext {
    fn from_redis_value(v: &redis::Value) -> redis::RedisResult<Self> {
        match v {
            redis::Value::BulkString(data) => {
                StoredFutureElementRefWithContext::decode(data.as_slice())
                    .map_err(corrupt_future_ref)
            }
            _ => Err(redis::RedisError::from((
                redis::ErrorKind::TypeError,
                "Invalid Response type for future element reference",
            ))),
        }
    }
}

impl ToRedisArgs for StoredFutureElementRefWithContext {
    fn write_redis_args<W>(&self, out: &mut W)
    where
        W: ?Sized + redis::RedisWrite,
    {
        let data = self.encode_to_vec();
        out.write_arg(data.as_slice());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corrupt_stored_future_reference_is_an_error() {
        let corrupt = redis::Value::BulkString(vec![0xff, 0xff, 0xff]);
        let error = StoredFutureElementRef::from_redis_value(&corrupt)
            .expect_err("corrupt bytes must not decode");
        assert_eq!(error.kind(), redis::ErrorKind::TypeError);
        assert!(StoredFutureElementRefWithContext::from_redis_value(&corrupt).is_err());
    }
}
