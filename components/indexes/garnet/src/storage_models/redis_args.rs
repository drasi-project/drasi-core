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

#[allow(clippy::unwrap_used)]
impl FromRedisValue for StoredFutureElementRef {
    fn from_redis_value(v: &redis::Value) -> redis::RedisResult<Self> {
        match v {
            redis::Value::BulkString(data) => {
                let future_ref = StoredFutureElementRef::decode(data.as_slice()).unwrap();
                Ok(future_ref)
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

#[allow(clippy::unwrap_used)]
impl FromRedisValue for StoredFutureElementRefWithContext {
    fn from_redis_value(v: &redis::Value) -> redis::RedisResult<Self> {
        match v {
            redis::Value::BulkString(data) => {
                let future_ref =
                    StoredFutureElementRefWithContext::decode(data.as_slice()).unwrap();
                Ok(future_ref)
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
