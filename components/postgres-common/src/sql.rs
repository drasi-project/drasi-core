// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Typed parameter binding for the stored-procedure delivery path.

use anyhow::Result;
use bytes::BytesMut;
use rust_decimal::Decimal;
use serde_json::Value;
use std::error::Error;
use tokio_postgres::types::{to_sql_checked, IsNull, ToSql, Type};

#[derive(Debug, Clone)]
pub enum SqlParam {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Json(Value),
}

impl From<Value> for SqlParam {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(value),
            Value::Number(value) => {
                if let Some(integer) = value.as_i64() {
                    Self::Int(integer)
                } else if value.is_u64() {
                    Self::Text(value.to_string())
                } else if let Some(float) = value.as_f64() {
                    Self::Float(float)
                } else {
                    Self::Text(value.to_string())
                }
            }
            Value::String(value) => Self::Text(value),
            value => Self::Json(value),
        }
    }
}

impl ToSql for SqlParam {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Bool(value) => value.to_sql_checked(ty, out),
            Self::Int(value) => match *ty {
                Type::INT2 => i16::try_from(*value)?.to_sql_checked(ty, out),
                Type::INT4 => i32::try_from(*value)?.to_sql_checked(ty, out),
                Type::INT8 => value.to_sql_checked(ty, out),
                Type::FLOAT4 => (*value as f32).to_sql_checked(ty, out),
                Type::FLOAT8 => (*value as f64).to_sql_checked(ty, out),
                Type::NUMERIC => Decimal::from(*value).to_sql_checked(ty, out),
                Type::TEXT | Type::VARCHAR => value.to_string().to_sql_checked(ty, out),
                _ => value.to_sql_checked(ty, out),
            },
            Self::Float(value) => match *ty {
                Type::FLOAT4 => {
                    let narrowed = *value as f32;
                    if value.is_finite() && !narrowed.is_finite() {
                        return Err("SQL float exceeds the target float4 range".into());
                    }
                    narrowed.to_sql_checked(ty, out)
                }
                Type::FLOAT8 => value.to_sql_checked(ty, out),
                Type::NUMERIC => value
                    .to_string()
                    .parse::<Decimal>()?
                    .to_sql_checked(ty, out),
                Type::TEXT | Type::VARCHAR => value.to_string().to_sql_checked(ty, out),
                _ => value.to_sql_checked(ty, out),
            },
            Self::Text(value) => match *ty {
                Type::INT2 => value.parse::<i16>()?.to_sql_checked(ty, out),
                Type::INT4 => value.parse::<i32>()?.to_sql_checked(ty, out),
                Type::INT8 => value.parse::<i64>()?.to_sql_checked(ty, out),
                Type::FLOAT4 => value.parse::<f32>()?.to_sql_checked(ty, out),
                Type::FLOAT8 => value.parse::<f64>()?.to_sql_checked(ty, out),
                Type::NUMERIC => value.parse::<Decimal>()?.to_sql_checked(ty, out),
                _ => value.to_sql_checked(ty, out),
            },
            Self::Json(value) => value.to_sql_checked(ty, out),
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::BOOL
                | Type::INT2
                | Type::INT4
                | Type::INT8
                | Type::FLOAT4
                | Type::FLOAT8
                | Type::NUMERIC
                | Type::TEXT
                | Type::VARCHAR
                | Type::JSON
                | Type::JSONB
        ) || <String as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

pub async fn execute_parameters(
    client: &(impl tokio_postgres::GenericClient + Sync),
    command: &str,
    parameters: Vec<Value>,
) -> Result<u64> {
    let parameters = parameters
        .into_iter()
        .map(SqlParam::from)
        .collect::<Vec<_>>();
    let references = parameters
        .iter()
        .map(|parameter| parameter as &(dyn ToSql + Sync))
        .collect::<Vec<_>>();
    Ok(client.execute(command, &references).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parameter_binding_preserves_strings_unsigned_integers_and_numeric_wire_format() {
        let mut bytes = BytesMut::new();
        SqlParam::from(json!("007"))
            .to_sql(&Type::TEXT, &mut bytes)
            .unwrap();
        assert_eq!(&bytes[..], b"007");
        bytes.clear();
        SqlParam::from(json!(u64::MAX))
            .to_sql(&Type::TEXT, &mut bytes)
            .unwrap();
        assert_eq!(&bytes[..], u64::MAX.to_string().as_bytes());
        bytes.clear();
        SqlParam::Int(42)
            .to_sql(&Type::NUMERIC, &mut bytes)
            .unwrap();
        let mut expected = BytesMut::new();
        Decimal::from(42)
            .to_sql(&Type::NUMERIC, &mut expected)
            .unwrap();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn parameter_binding_rejects_truncation_and_incompatible_types() {
        for (parameter, target) in [
            (SqlParam::Int(i64::MAX), Type::INT4),
            (SqlParam::Int(32768), Type::INT2),
            (SqlParam::from(json!(u64::MAX)), Type::INT8),
            (SqlParam::Text("not-a-number".into()), Type::INT4),
            (SqlParam::Float(f64::MAX), Type::FLOAT4),
            (SqlParam::Bool(true), Type::INT4),
        ] {
            assert!(parameter.to_sql(&target, &mut BytesMut::new()).is_err());
        }
    }
}
