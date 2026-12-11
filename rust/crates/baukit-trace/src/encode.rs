use crate::error::TraceError;
use crate::record::TraceRecord;
use crate::value::{TraceMap, TraceValue};

const SCHEMA_VERSION: u8 = 1;

/// Encodes one schema v1 line, without the trailing newline.
///
/// # Errors
/// Returns an error for an invalid key or name, a `seq` of zero, or a counter above `i64::MAX`.
pub fn encode_line(seq: u64, clock: u64, record: &TraceRecord) -> Result<String, TraceError> {
    if seq == 0 {
        return Err(TraceError::OutOfRange {
            field: "seq",
            value: seq,
        });
    }
    let mut line = String::new();
    line.push_str(&format!("{{\"v\":{SCHEMA_VERSION},\"model\":"));
    write_string(&mut line, checked_name("model", &record.model)?);
    line.push_str(&format!(
        ",\"seq\":{},\"clock\":{}",
        in_range("seq", seq)?,
        in_range("clock", clock)?
    ));
    if let Some(vc) = &record.vc {
        line.push_str(",\"vc\":{");
        for (index, (node, time)) in vc.iter().enumerate() {
            separate(&mut line, index);
            write_key(&mut line, node)?;
            line.push_str(&in_range("vc", *time)?.to_string());
        }
        line.push('}');
    }
    line.push_str(",\"node\":");
    if record.node.is_empty() {
        return Err(TraceError::InvalidName {
            field: "node",
            value: String::new(),
        });
    }
    write_string(&mut line, &record.node);
    line.push_str(",\"event\":");
    write_string(&mut line, checked_name("event", &record.event)?);
    line.push_str(",\"args\":");
    write_map(&mut line, &record.args)?;
    line.push_str(",\"state\":");
    write_map(&mut line, &record.state)?;
    line.push('}');
    Ok(line)
}

/// TLA+-compatible identifier: `^[A-Za-z][A-Za-z0-9_]*$`.
pub(crate) fn is_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn checked_name<'a>(field: &'static str, value: &'a str) -> Result<&'a str, TraceError> {
    if is_name(value) {
        Ok(value)
    } else {
        Err(TraceError::InvalidName {
            field,
            value: value.to_owned(),
        })
    }
}

fn in_range(field: &'static str, value: u64) -> Result<i64, TraceError> {
    i64::try_from(value).map_err(|_| TraceError::OutOfRange { field, value })
}

fn is_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

fn separate(line: &mut String, index: usize) {
    if index > 0 {
        line.push(',');
    }
}

fn write_key(line: &mut String, key: &str) -> Result<(), TraceError> {
    if !is_key(key) {
        return Err(TraceError::InvalidKey(key.to_owned()));
    }
    write_string(line, key);
    line.push(':');
    Ok(())
}

fn write_map(line: &mut String, map: &TraceMap) -> Result<(), TraceError> {
    line.push('{');
    for (index, (key, value)) in map.iter().enumerate() {
        separate(line, index);
        write_key(line, key)?;
        write_value(line, value)?;
    }
    line.push('}');
    Ok(())
}

fn write_value(line: &mut String, value: &TraceValue) -> Result<(), TraceError> {
    match value {
        TraceValue::Str(text) => write_string(line, text),
        TraceValue::Int(number) => line.push_str(&number.to_string()),
        TraceValue::Bool(flag) => line.push_str(if *flag { "true" } else { "false" }),
        TraceValue::List(items) => {
            line.push('[');
            for (index, item) in items.iter().enumerate() {
                separate(line, index);
                write_value(line, item)?;
            }
            line.push(']');
        }
        TraceValue::Map(map) => write_map(line, map)?,
    }
    Ok(())
}

pub(crate) fn write_string(line: &mut String, text: &str) {
    line.push('"');
    for c in text.chars() {
        match c {
            '"' => line.push_str("\\\""),
            '\\' => line.push_str("\\\\"),
            '\u{8}' => line.push_str("\\b"),
            '\u{c}' => line.push_str("\\f"),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            c if c < ' ' => line.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => line.push(c),
        }
    }
    line.push('"');
}
