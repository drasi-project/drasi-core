// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::models::ElementPropertyMap;
use chrono::{TimeZone, Utc};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn round_trip(value: &VariableValue) -> Result<VariableValue, Box<dyn std::error::Error>> {
    let bytes = rmp_serde::to_vec(&DataValue::encode(value)?)?;
    Ok(rmp_serde::from_slice::<DataValue>(&bytes)?.decode()?)
}

fn assert_stable(value: &VariableValue) -> TestResult {
    let encoded = DataValue::encode(value)?;
    let decoded = round_trip(value)?;
    assert_eq!(DataValue::encode(&decoded)?, encoded);
    Ok(())
}

fn float_bits(value: &VariableValue) -> Option<u64> {
    match value {
        VariableValue::Float(value) => Some(value.to_bits()),
        _ => None,
    }
}

fn reference() -> ElementReference {
    ElementReference::new("source", "element")
}

fn metadata() -> ElementMetadata {
    ElementMetadata {
        reference: reference(),
        labels: Arc::from(vec![Arc::<str>::from("Label")]),
        effective_from: 42,
    }
}

fn literal(value: Literal) -> Box<Expression> {
    Box::new(Expression::UnaryExpression(Unary::Literal(value)))
}

#[test]
fn integer_boundaries_keep_sign_and_magnitude() -> TestResult {
    for value in [i64::MIN, -1, 0, 1, i64::MAX] {
        let decoded = round_trip(&VariableValue::Integer(Integer::from(value)))?;
        assert!(matches!(&decoded, VariableValue::Integer(i) if i.as_i64() == Some(value)));
    }
    let decoded = round_trip(&VariableValue::Integer(Integer::from(u64::MAX)))?;
    assert!(matches!(&decoded, VariableValue::Integer(i) if i.as_u64() == Some(u64::MAX)));
    assert_eq!(
        DataValue::encode(&VariableValue::Integer(Integer::from(i64::MIN)))?,
        DataValue::Signed(i64::MIN)
    );
    assert_eq!(
        DataValue::encode(&VariableValue::Integer(Integer::from(i64::MAX)))?,
        DataValue::Unsigned(i64::MAX as u64)
    );
    Ok(())
}

#[test]
fn float_bit_patterns_are_preserved() -> TestResult {
    for bits in [
        0.0_f64.to_bits(),
        (-0.0_f64).to_bits(),
        1.25_f64.to_bits(),
        f64::MIN_POSITIVE.to_bits(),
        f64::MAX.to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        0x7ff8_0000_0000_0042,
        0xfff8_0000_0000_0081,
    ] {
        let value = VariableValue::Float(Float::from(f64::from_bits(bits)));
        assert_eq!(DataValue::encode(&value)?, DataValue::Float(bits));
        assert_eq!(float_bits(&round_trip(&value)?), Some(bits));
    }
    Ok(())
}

#[test]
fn wire_equality_and_hash_are_bitwise() {
    use std::hash::{BuildHasher, RandomState};

    let state = RandomState::new();
    let nan = DataValue::Float(0x7ff8_0000_0000_0042);
    assert_eq!(nan, nan.clone());
    assert_eq!(state.hash_one(&nan), state.hash_one(nan.clone()));
    assert_ne!(
        DataValue::Float(0.0_f64.to_bits()),
        DataValue::Float((-0.0_f64).to_bits())
    );
    assert_ne!(DataValue::Signed(-1), DataValue::Unsigned(u64::MAX));
}

#[test]
fn scalars_and_temporals_round_trip() -> TestResult {
    let date = NaiveDate::from_ymd_opt(2026, 9, 8).ok_or("date")?;
    let time = NaiveTime::from_hms_nano_opt(1, 2, 3, 456).ok_or("time")?;
    let offset = FixedOffset::east_opt(-5 * 3600 - 1800).ok_or("offset")?;
    let instant = offset
        .from_local_datetime(&NaiveDateTime::new(date, time))
        .single()
        .ok_or("instant")?;
    let values = [
        VariableValue::Null,
        VariableValue::Bool(true),
        VariableValue::String("text".into()),
        VariableValue::Date(date),
        VariableValue::LocalTime(time),
        VariableValue::ZonedTime(ZonedTime::new(time, offset)),
        VariableValue::LocalDateTime(NaiveDateTime::new(date, time)),
        VariableValue::ZonedDateTime(ZonedDateTime::new(instant, Some("America/Lima".into()))),
        VariableValue::ZonedDateTime(ZonedDateTime::new(
            Utc.timestamp_opt(0, 0).single().ok_or("utc")?.into(),
            None,
        )),
        VariableValue::Duration(Duration::new(
            chrono::Duration::try_seconds(-3)
                .and_then(|duration| duration.checked_add(&chrono::Duration::nanoseconds(-7)))
                .ok_or("duration")?,
            -2,
            11,
        )),
        VariableValue::Awaiting,
    ];
    for value in &values {
        assert_stable(value)?;
    }
    match round_trip(&values[5])? {
        VariableValue::ZonedTime(value) => {
            assert_eq!(value.offset().local_minus_utc(), -5 * 3600 - 1800);
            assert_eq!(*value.time(), time);
        }
        other => panic!("unexpected {other:?}"),
    }
    match round_trip(&values[7])? {
        VariableValue::ZonedDateTime(value) => {
            assert_eq!(*value.datetime(), instant);
            assert_eq!(value.timezone_name().as_deref(), Some("America/Lima"));
        }
        other => panic!("unexpected {other:?}"),
    }
    match round_trip(&values[9])? {
        VariableValue::Duration(value) => {
            assert_eq!(value.duration().num_seconds(), -3);
            assert_eq!(value.duration().subsec_nanos(), -7);
            assert_eq!((*value.year(), *value.month()), (-2, 11));
        }
        other => panic!("unexpected {other:?}"),
    }
    Ok(())
}

#[test]
fn nested_collections_round_trip() -> TestResult {
    let mut inner = BTreeMap::new();
    inner.insert(
        "nan".to_string(),
        VariableValue::Float(Float::from(f64::from_bits(0x7ff8_0000_0000_0042))),
    );
    inner.insert("neg".to_string(), VariableValue::Integer(Integer::from(-9)));
    let mut outer = BTreeMap::new();
    outer.insert(
        "list".to_string(),
        VariableValue::List(vec![
            VariableValue::Object(inner),
            VariableValue::List(vec![VariableValue::Null, VariableValue::Awaiting]),
        ]),
    );
    let value = VariableValue::Object(outer);
    assert_stable(&value)?;
    let decoded = round_trip(&value)?;
    let nan = decoded
        .pointer("/list/0/nan")
        .and_then(float_bits)
        .ok_or("nested float")?;
    assert_eq!(nan, 0x7ff8_0000_0000_0042);
    Ok(())
}

#[test]
fn variables_helpers_round_trip() -> TestResult {
    let mut values = BTreeMap::new();
    values.insert("a".to_string(), VariableValue::Bool(false));
    values.insert(
        "b".to_string(),
        VariableValue::Integer(Integer::from(u64::MAX)),
    );
    let encoded = encode_variables(&values)?;
    let bytes = rmp_serde::to_vec(&encoded)?;
    let decoded: BTreeMap<String, VariableValue> =
        decode_variables(rmp_serde::from_slice(&bytes)?)?;
    assert_eq!(decoded, values);
    Ok(())
}

#[test]
fn elements_and_references_round_trip() -> TestResult {
    let mut properties = ElementPropertyMap::new();
    properties.insert("name", crate::models::ElementValue::String("n".into()));
    let node = Element::Node {
        metadata: metadata(),
        properties: properties.clone(),
    };
    let relation = Element::Relation {
        metadata: metadata(),
        in_node: ElementReference::new("source", "in"),
        out_node: ElementReference::new("source", "out"),
        properties,
    };
    for element in [node, relation] {
        let value = VariableValue::Element(Arc::new(element.clone()));
        assert!(
            matches!(round_trip(&value)?, VariableValue::Element(decoded) if *decoded == element)
        );
    }
    assert!(matches!(
        round_trip(&VariableValue::ElementMetadata(metadata()))?,
        VariableValue::ElementMetadata(decoded) if decoded == metadata()
    ));
    assert!(matches!(
        round_trip(&VariableValue::ElementReference(reference()))?,
        VariableValue::ElementReference(decoded) if decoded == reference()
    ));
    Ok(())
}

#[test]
fn ranges_round_trip() -> TestResult {
    for (start, end) in [
        (RangeBound::Index(-2), RangeBound::Index(5)),
        (RangeBound::Unbounded, RangeBound::Index(0)),
        (RangeBound::Index(i64::MIN), RangeBound::Unbounded),
        (RangeBound::Unbounded, RangeBound::Unbounded),
    ] {
        let range = ListRange { start, end };
        assert!(matches!(
            round_trip(&VariableValue::ListRange(range.clone()))?,
            VariableValue::ListRange(decoded) if decoded == range
        ));
    }
    Ok(())
}

fn sample_expression() -> Expression {
    let property = Expression::UnaryExpression(Unary::Property {
        name: "n".into(),
        key: "age".into(),
    });
    let add = |left: Expression, right: Expression| {
        Expression::BinaryExpression(Binary::Add(Box::new(left), Box::new(right)))
    };
    let mut object = BTreeMap::new();
    object.insert(
        Arc::<str>::from("k"),
        add(property.clone(), *literal(Literal::Integer(-1))),
    );
    Expression::ListExpression(ast::ListExpression {
        elements: vec![
            Expression::FunctionExpression(ast::FunctionExpression {
                name: "abs".into(),
                args: vec![property.clone()],
                position_in_query: 7,
            }),
            Expression::CaseExpression(ast::CaseExpression {
                match_: Some(Box::new(property.clone())),
                when: vec![(*literal(Literal::Boolean(true)), *literal(Literal::Null))],
                else_: Some(literal(Literal::Text("x".into()))),
            }),
            Expression::ObjectExpression(ast::ObjectExpression { elements: object }),
            Expression::IteratorExpression(ast::IteratorExpression {
                item_identifier: "i".into(),
                list_expression: Box::new(Expression::UnaryExpression(Unary::Identifier(
                    "xs".into(),
                ))),
                filter: Some(Box::new(Expression::UnaryExpression(Unary::Not(Box::new(
                    property.clone(),
                ))))),
                map_expression: None,
            }),
            Expression::UnaryExpression(Unary::ListRange {
                start_bound: Some(literal(Literal::Integer(1))),
                end_bound: None,
            }),
            Expression::UnaryExpression(Unary::Alias {
                source: Box::new(property),
                alias: "a".into(),
            }),
            Expression::UnaryExpression(Unary::Literal(Literal::Object(vec![(
                "nested".into(),
                Literal::Expression(literal(Literal::Duration("PT1S".into()))),
            )]))),
        ],
    })
}

#[test]
fn expression_values_round_trip() -> TestResult {
    let expression = sample_expression();
    let value = VariableValue::Expression(expression.clone());
    assert_stable(&value)?;
    assert!(matches!(
        round_trip(&value)?,
        VariableValue::Expression(decoded) if decoded == expression
    ));
    Ok(())
}

#[test]
fn every_binary_tag_round_trips() -> TestResult {
    for tag in 0..=19_u8 {
        let encoded = DataExpression::Binary(
            tag,
            Box::new(DataExpression::Unary(DataUnary::Literal(DataLiteral::Null))),
            Box::new(DataExpression::Unary(DataUnary::Literal(DataLiteral::Null))),
        );
        assert_eq!(DataExpression::encode(&encoded.clone().decode()?), encoded);
    }
    Ok(())
}

#[test]
fn real_literal_keeps_nonfinite_bits() -> TestResult {
    for bits in [
        (-0.0_f64).to_bits(),
        f64::INFINITY.to_bits(),
        0x7ff8_0000_0000_0042,
    ] {
        let expression = *literal(Literal::Real(f64::from_bits(bits)));
        assert_eq!(
            DataExpression::encode(&expression),
            DataExpression::Unary(DataUnary::Literal(DataLiteral::Real(bits)))
        );
        let decoded = DataExpression::encode(&expression).decode()?;
        assert!(matches!(
            decoded,
            Expression::UnaryExpression(Unary::Literal(Literal::Real(value))) if value.to_bits() == bits
        ));
    }
    Ok(())
}

#[test]
fn invalid_data_is_rejected() {
    assert_eq!(
        DataValue::ZonedTime(NaiveTime::MIN, 86_400).decode().err(),
        Some(DataValueError::InvalidFixedOffset)
    );
    for nanos in [1_000_000_000, -1_000_000_000] {
        assert_eq!(
            DataValue::Duration {
                seconds: 0,
                nanos,
                years: 0,
                months: 0
            }
            .decode()
            .err(),
            Some(DataValueError::InvalidDurationRemainder)
        );
    }
    assert_eq!(
        DataValue::Duration {
            seconds: i64::MAX,
            nanos: 0,
            years: 0,
            months: 0
        }
        .decode()
        .err(),
        Some(DataValueError::DurationOutOfRange)
    );
    let null = || Box::new(DataExpression::Unary(DataUnary::Literal(DataLiteral::Null)));
    assert_eq!(
        DataValue::Expression(DataExpression::Binary(20, null(), null()))
            .decode()
            .err(),
        Some(DataValueError::InvalidBinaryTag(20))
    );
    assert_eq!(
        DataValue::Expression(DataExpression::Unary(DataUnary::Operator(4, null())))
            .decode()
            .err(),
        Some(DataValueError::InvalidUnaryTag(4))
    );
    let nested = DataValue::List(vec![DataValue::Object(BTreeMap::from([(
        "bad".to_string(),
        DataValue::ZonedTime(NaiveTime::MIN, i32::MAX),
    )]))]);
    assert_eq!(
        nested.decode().err(),
        Some(DataValueError::InvalidFixedOffset)
    );
}
