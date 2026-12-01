//! Replays `fixtures/trace/generated-v1.json`.

use std::path::PathBuf;

use baukit_trace::{TraceError, TraceMap, TraceRecord, TraceValue, encode_line};
use serde_json::Value;

type Parsed<T> = Result<T, String>;

fn vectors() -> Parsed<Value> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/trace/generated-v1.json");
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn value(json: &Value) -> Parsed<TraceValue> {
    Ok(match json {
        Value::String(text) => TraceValue::from(text.as_str()),
        Value::Bool(flag) => TraceValue::from(*flag),
        Value::Number(number) => TraceValue::Int(
            number
                .as_i64()
                .ok_or_else(|| format!("not an i64: {number}"))?,
        ),
        Value::Array(items) => TraceValue::List(items.iter().map(value).collect::<Parsed<_>>()?),
        Value::Object(_) => TraceValue::Map(map(json)?),
        Value::Null => return Err("the schema has no null".to_owned()),
    })
}

fn map(json: &Value) -> Parsed<TraceMap> {
    let object = json
        .as_object()
        .ok_or_else(|| format!("not an object: {json}"))?;
    object
        .iter()
        .map(|(key, item)| Ok((key.as_str(), value(item)?)))
        .collect()
}

fn counter(input: &Value, field: &str) -> Parsed<u64> {
    input
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{field} is not a u64"))
}

fn text<'a>(input: &'a Value, field: &str) -> Parsed<&'a str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{field} is not a string"))
}

fn field<'a>(input: &'a Value, name: &str) -> Parsed<&'a Value> {
    input.get(name).ok_or_else(|| format!("missing {name}"))
}

fn record(input: &Value) -> Parsed<TraceRecord> {
    let mut record = TraceRecord::new(
        text(input, "model")?,
        text(input, "node")?,
        text(input, "event")?,
    );
    record.args = map(field(input, "args")?)?;
    record.state = map(field(input, "state")?)?;
    if let Some(vc) = input.get("vc") {
        let object = vc.as_object().ok_or("vc is not an object")?;
        let entries = object
            .iter()
            .map(|(node, time)| {
                Ok((
                    node.as_str(),
                    time.as_u64()
                        .ok_or_else(|| format!("vc {node} is not a u64"))?,
                ))
            })
            .collect::<Parsed<Vec<_>>>()?;
        record = record.with_vc(entries);
    }
    Ok(record)
}

fn encode(input: &Value) -> Parsed<Result<String, TraceError>> {
    Ok(encode_line(
        counter(input, "seq")?,
        counter(input, "clock")?,
        &record(input)?,
    ))
}

fn cases<'a>(vectors: &'a Value, kind: &str) -> Parsed<&'a Vec<Value>> {
    vectors
        .get(kind)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{kind} is not an array"))
}

#[test]
fn every_valid_vector_encodes_to_its_exact_line() {
    let vectors = vectors().unwrap();
    let valid = cases(&vectors, "valid").unwrap();
    assert!(!valid.is_empty());
    for case in valid {
        let name = text(case, "name").unwrap();
        let line = encode(&case["input"])
            .unwrap()
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(line, text(case, "line").unwrap(), "{name}");
    }
}

#[test]
fn every_invalid_vector_is_rejected_with_its_error_class() {
    let vectors = vectors().unwrap();
    let invalid = cases(&vectors, "invalid").unwrap();
    assert!(!invalid.is_empty());
    for case in invalid {
        let name = text(case, "name").unwrap();
        let class = match encode(&case["input"]).unwrap().expect_err(name) {
            TraceError::InvalidKey(_) => "invalid_key",
            TraceError::InvalidName { .. } => "invalid_name",
            TraceError::OutOfRange { .. } => "out_of_range",
            other => panic!("{name}: unexpected {other}"),
        };
        assert_eq!(class, text(case, "error").unwrap(), "{name}");
    }
}

#[test]
fn encoded_lines_parse_back_to_the_input_values() {
    let vectors = vectors().unwrap();
    for case in cases(&vectors, "valid").unwrap() {
        let name = text(case, "name").unwrap();
        let input = &case["input"];
        let parsed: Value = serde_json::from_str(text(case, "line").unwrap()).unwrap();
        for key in ["model", "seq", "clock", "node", "event", "args", "state"] {
            assert_eq!(parsed[key], input[key], "{name} {key}");
        }
        assert_eq!(parsed.get("vc"), input.get("vc"), "{name}");
        assert_eq!(parsed["v"], 1, "{name}");
    }
}
