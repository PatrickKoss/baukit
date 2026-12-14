use std::{collections::BTreeMap, sync::OnceLock};

use baukit_core::limits::{
    CompactJsonLimitError, InvalidLimitRange, LimitExceeded, LimitRangeError, NulCharacter,
    check_compact_json_utf8_bytes, check_json_no_nul, check_measurement, check_no_nul,
    check_trimmed_unicode_scalars,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

const SUPPORTED_POLICY_VERSION: u32 = 1;
const MAX_SAFE_INTEGER: u64 = (1_u64 << 53) - 1;
const LIMITS_JSON: &str = include_str!("../../../../limits.json");

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LimitsPolicy {
    #[serde(rename = "$comment")]
    _comment: String,
    pub version: u32,
    pub text: TextLimits,
    pub collection: CollectionLimits,
    pub document: DocumentLimits,
    pub rows: RowLimits,
    pub body: BodyLimits,
    pub batch: BatchLimits,
    #[serde(default)]
    pub ranges: BTreeMap<String, RangeBounds>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TextLimits {
    pub max_characters: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CollectionLimits {
    pub max_elements: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DocumentLimits {
    pub max_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RowLimits {
    pub max_count: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BodyLimits {
    pub max_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BatchLimits {
    pub max_items: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RangeBounds {
    pub minimum: u64,
    pub maximum: u64,
}

#[derive(Debug, Error)]
pub enum LimitsPolicyError {
    #[error("limits policy is invalid: {0}")]
    InvalidJson(#[from] serde_json::Error),
    #[error("unsupported limits policy version {0}")]
    UnsupportedVersion(u32),
    #[error("limits policy value `{0}` must be greater than zero")]
    ZeroValue(&'static str),
    #[error("limits policy range `{0}` must use ordered non-negative safe integers")]
    InvalidRange(String),
}

pub fn parse_limits_policy(source: &str) -> Result<LimitsPolicy, LimitsPolicyError> {
    let policy: LimitsPolicy = serde_json::from_str(source)?;
    policy.validate()?;
    Ok(policy)
}

impl LimitsPolicy {
    fn validate(&self) -> Result<(), LimitsPolicyError> {
        if self.version != SUPPORTED_POLICY_VERSION {
            return Err(LimitsPolicyError::UnsupportedVersion(self.version));
        }
        for (name, value) in [
            ("text.max_characters", self.text.max_characters),
            ("collection.max_elements", self.collection.max_elements),
            ("document.max_bytes", self.document.max_bytes),
            ("rows.max_count", self.rows.max_count),
            ("body.max_bytes", self.body.max_bytes),
            ("batch.max_items", self.batch.max_items),
        ] {
            if value == 0 {
                return Err(LimitsPolicyError::ZeroValue(name));
            }
        }
        for (name, bounds) in &self.ranges {
            if bounds.minimum > bounds.maximum || bounds.maximum > MAX_SAFE_INTEGER {
                return Err(LimitsPolicyError::InvalidRange(format!("ranges.{name}")));
            }
        }
        Ok(())
    }
}

/// The embedded `limits.json` failed to parse; the message names the cause.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("embedded limits.json is invalid: {0}")]
pub struct LimitsPolicyUnavailable(&'static str);

/// The policy embedded from `limits.json`, parsed once.
///
/// # Errors
///
/// Returns [`LimitsPolicyUnavailable`] when the embedded policy does not parse.
pub fn limits_policy() -> Result<&'static LimitsPolicy, LimitsPolicyUnavailable> {
    static POLICY: OnceLock<Result<LimitsPolicy, String>> = OnceLock::new();
    POLICY
        .get_or_init(|| parse_limits_policy(LIMITS_JSON).map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|message| LimitsPolicyUnavailable(message.as_str()))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitReason {
    TextTooLong,
    JsonbTooLarge,
    TooManyElements,
    TooManyRows,
    BodyTooLarge,
    BatchTooLarge,
    OutOfRange,
}

impl LimitReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TextTooLong => "text_too_long",
            Self::JsonbTooLarge => "jsonb_too_large",
            Self::TooManyElements => "too_many_elements",
            Self::TooManyRows => "too_many_rows",
            Self::BodyTooLarge => "body_too_large",
            Self::BatchTooLarge => "batch_too_large",
            Self::OutOfRange => "out_of_range",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum LimitError {
    #[error("limit exceeded for {field}: {reason:?}")]
    Exceeded {
        reason: LimitReason,
        field: &'static str,
        measured: usize,
        allowed: usize,
    },
    #[error("limit exceeded for {field}: out_of_range")]
    OutOfRange {
        field: &'static str,
        measured: u64,
        minimum: u64,
        maximum: u64,
    },
    #[error(transparent)]
    InvalidRange(#[from] InvalidLimitRange),
    #[error("{field} {source}")]
    NulCharacter {
        field: &'static str,
        source: NulCharacter,
    },
    #[error("{field} could not be encoded as JSON")]
    JsonEncoding { field: &'static str },
    #[error(transparent)]
    PolicyUnavailable(#[from] LimitsPolicyUnavailable),
}

impl LimitError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Exceeded { reason, .. } => reason.as_str(),
            Self::OutOfRange { .. } => LimitReason::OutOfRange.as_str(),
            Self::NulCharacter { .. } => "validation_failed",
            Self::InvalidRange(_) | Self::JsonEncoding { .. } | Self::PolicyUnavailable(_) => {
                "internal"
            }
        }
    }

    pub fn details(&self) -> BTreeMap<String, Value> {
        match *self {
            Self::Exceeded {
                field,
                measured,
                allowed,
                ..
            } => BTreeMap::from([
                ("field".to_owned(), Value::from(field)),
                ("measured".to_owned(), Value::from(measured)),
                ("allowed".to_owned(), Value::from(allowed)),
            ]),
            Self::OutOfRange {
                field,
                measured,
                minimum,
                maximum,
            } => BTreeMap::from([
                ("field".to_owned(), Value::from(field)),
                ("measured".to_owned(), Value::from(measured)),
                ("minimum".to_owned(), Value::from(minimum)),
                ("maximum".to_owned(), Value::from(maximum)),
            ]),
            Self::NulCharacter { field, source } => {
                BTreeMap::from([(field.to_owned(), Value::from(source.to_string()))])
            }
            Self::InvalidRange(_) | Self::JsonEncoding { .. } | Self::PolicyUnavailable(_) => {
                BTreeMap::new()
            }
        }
    }
}

pub fn check_range(
    field: &'static str,
    measured: u64,
    minimum: u64,
    maximum: u64,
) -> Result<(), LimitError> {
    baukit_core::limits::check_range(measured, minimum, maximum)
        .map(|_| ())
        .map_err(|error| match error {
            LimitRangeError::InvalidBounds(error) => LimitError::InvalidRange(error),
            LimitRangeError::OutOfRange(error) => LimitError::OutOfRange {
                field,
                measured: error.measured(),
                minimum: error.minimum(),
                maximum: error.maximum(),
            },
        })
}

pub fn check_text(field: &'static str, value: &str) -> Result<(), LimitError> {
    check_no_nul(value).map_err(|source| LimitError::NulCharacter { field, source })?;
    map_limit_exceeded(
        field,
        LimitReason::TextTooLong,
        check_trimmed_unicode_scalars(value, limits_policy()?.text.max_characters),
    )
}

/// Checks `value` with its padding, as `maxLength` in an OpenAPI schema does.
pub fn check_sent_text(field: &'static str, value: &str) -> Result<(), LimitError> {
    check_no_nul(value).map_err(|source| LimitError::NulCharacter { field, source })?;
    check_count(
        field,
        value.chars().count(),
        limits_policy()?.text.max_characters,
        LimitReason::TextTooLong,
    )
}

pub fn check_json_document(field: &'static str, value: &Value) -> Result<(), LimitError> {
    check_json_no_nul(value).map_err(|source| LimitError::NulCharacter { field, source })?;
    match check_compact_json_utf8_bytes(value, limits_policy()?.document.max_bytes) {
        Ok(_) => Ok(()),
        Err(CompactJsonLimitError::Limit(error)) => Err(LimitError::Exceeded {
            reason: LimitReason::JsonbTooLarge,
            field,
            measured: error.measured(),
            allowed: error.allowed(),
        }),
        Err(CompactJsonLimitError::Encoding(_)) => Err(LimitError::JsonEncoding { field }),
    }
}

pub fn check_collection(field: &'static str, count: usize) -> Result<(), LimitError> {
    check_count(
        field,
        count,
        limits_policy()?.collection.max_elements,
        LimitReason::TooManyElements,
    )
}

pub fn check_rows(field: &'static str, count: usize) -> Result<(), LimitError> {
    check_count(
        field,
        count,
        limits_policy()?.rows.max_count,
        LimitReason::TooManyRows,
    )
}

pub fn check_body(field: &'static str, byte_length: usize) -> Result<(), LimitError> {
    check_count(
        field,
        byte_length,
        limits_policy()?.body.max_bytes,
        LimitReason::BodyTooLarge,
    )
}

pub fn check_batch(field: &'static str, count: usize) -> Result<(), LimitError> {
    check_count(
        field,
        count,
        limits_policy()?.batch.max_items,
        LimitReason::BatchTooLarge,
    )
}

fn check_count(
    field: &'static str,
    actual: usize,
    maximum: usize,
    reason: LimitReason,
) -> Result<(), LimitError> {
    map_limit_exceeded(field, reason, check_measurement(actual, maximum))
}

fn map_limit_exceeded(
    field: &'static str,
    reason: LimitReason,
    result: Result<baukit_core::limits::LimitMeasurement, LimitExceeded>,
) -> Result<(), LimitError> {
    result.map(|_| ()).map_err(|error| LimitError::Exceeded {
        reason,
        field,
        measured: error.measured(),
        allowed: error.allowed(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(Deserialize)]
    struct Corpus {
        range_policies: Vec<PolicyFixture>,
    }

    #[derive(Deserialize)]
    struct PolicyFixture {
        name: String,
        bounds: Value,
        valid: bool,
    }

    #[test]
    fn shared_range_policies_validate_bounds_at_parse_time() {
        let corpus: Corpus = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/resource-budget-measurements-v1.json"
        ))
        .expect("shared fixture should parse");
        assert!(!corpus.range_policies.is_empty());
        for fixture in corpus.range_policies {
            let mut policy: Value = serde_json::from_str(LIMITS_JSON).expect("policy should parse");
            policy["ranges"] = json!({"interval_seconds": fixture.bounds});
            let parsed = parse_limits_policy(&policy.to_string());
            assert_eq!(
                parsed.is_ok(),
                fixture.valid,
                "{}: {parsed:?}",
                fixture.name
            );
            if let Ok(parsed) = parsed {
                let bounds = parsed.ranges["interval_seconds"];
                assert_eq!(
                    json!({"minimum": bounds.minimum, "maximum": bounds.maximum}),
                    fixture.bounds
                );
            }
        }
    }

    #[test]
    fn nul_characters_name_the_field() {
        let errors = [
            check_text("title", "a\0b"),
            check_json_document("title", &json!({"a": ["\0"]})),
        ];
        for error in errors {
            let error = error.expect_err("NUL should be rejected");
            assert_eq!(error.code(), "validation_failed");
            assert_eq!(
                serde_json::to_value(error.details()).expect("details should serialize"),
                json!({"title": "must not contain a NUL character"})
            );
        }
    }

    #[test]
    fn maximum_only_policies_keep_working() {
        let mut policy: Value = serde_json::from_str(LIMITS_JSON).expect("policy should parse");
        policy
            .as_object_mut()
            .expect("policy is an object")
            .remove("ranges");
        let parsed =
            parse_limits_policy(&policy.to_string()).expect("maximum-only policy should parse");
        assert!(parsed.ranges.is_empty());
        assert_eq!(parsed.text.max_characters, 200);
    }

    #[test]
    fn range_errors_preserve_details_and_reject_inverted_bounds() {
        let bounds = limits_policy()
            .expect("embedded policy should parse")
            .ranges["interval_seconds"];
        for measured in [bounds.minimum, 86400, bounds.maximum] {
            assert_eq!(
                check_range("intervalSeconds", measured, bounds.minimum, bounds.maximum),
                Ok(())
            );
        }
        for measured in [bounds.minimum - 1, bounds.maximum + 1] {
            let error = check_range("intervalSeconds", measured, bounds.minimum, bounds.maximum)
                .expect_err("value outside the range should fail");
            assert_eq!(error.code(), "out_of_range");
            assert_eq!(
                serde_json::to_value(error.details()).expect("details should serialize"),
                json!({
                    "field": "intervalSeconds", "measured": measured,
                    "minimum": bounds.minimum, "maximum": bounds.maximum,
                })
            );
        }
        assert!(matches!(
            check_range("intervalSeconds", 3600, 2678400, 3600),
            Err(LimitError::InvalidRange(_))
        ));
        assert_eq!(
            serde_json::from_str::<LimitReason>("\"out_of_range\"")
                .expect("reason should deserialize"),
            LimitReason::OutOfRange
        );
    }

    #[test]
    fn loads_the_shared_product_fixture() {
        let parsed = parse_limits_policy(include_str!("../../../../limits.json"))
            .expect("shared limits fixture should parse");
        assert_eq!(
            limits_policy().expect("embedded policy should parse"),
            &parsed
        );
        assert_eq!(parsed.version, SUPPORTED_POLICY_VERSION);
    }

    #[test]
    fn rejects_an_unknown_version_and_zero_values() {
        let unknown_version = LIMITS_JSON.replace("\"version\": 1", "\"version\": 2");
        assert!(matches!(
            parse_limits_policy(&unknown_version),
            Err(LimitsPolicyError::UnsupportedVersion(2))
        ));

        let zero_text = LIMITS_JSON.replace("\"max_characters\": 200", "\"max_characters\": 0");
        assert!(matches!(
            parse_limits_policy(&zero_text),
            Err(LimitsPolicyError::ZeroValue("text.max_characters"))
        ));
    }

    #[test]
    fn rejects_unknown_policy_fields() {
        let unknown_field = LIMITS_JSON.replace("\"version\": 1", "\"version\": 1, \"extra\": 1");
        assert!(matches!(
            parse_limits_policy(&unknown_field),
            Err(LimitsPolicyError::InvalidJson(_))
        ));
    }

    #[test]
    fn checks_boundaries_and_stable_reason_codes() {
        let policy = limits_policy().expect("embedded policy should parse");
        assert_eq!(
            check_text("title", &"é".repeat(policy.text.max_characters)),
            Ok(())
        );
        assert_eq!(
            check_text("title", &"é".repeat(policy.text.max_characters + 1)),
            Err(LimitError::Exceeded {
                reason: LimitReason::TextTooLong,
                field: "title",
                measured: policy.text.max_characters + 1,
                allowed: policy.text.max_characters,
            })
        );
        assert_eq!(
            check_collection("entries", policy.collection.max_elements + 1)
                .expect_err("oversized collection should fail")
                .code(),
            LimitReason::TooManyElements.as_str()
        );
        assert_eq!(
            check_rows("records", policy.rows.max_count + 1)
                .expect_err("too many rows should fail")
                .code(),
            LimitReason::TooManyRows.as_str()
        );
        assert_eq!(
            check_body("request", policy.body.max_bytes + 1)
                .expect_err("oversized body should fail")
                .code(),
            LimitReason::BodyTooLarge.as_str()
        );
        assert_eq!(
            check_batch("changes", policy.batch.max_items + 1)
                .expect_err("oversized batch should fail")
                .code(),
            LimitReason::BatchTooLarge.as_str()
        );

        let reasons = [
            LimitReason::TextTooLong,
            LimitReason::JsonbTooLarge,
            LimitReason::TooManyElements,
            LimitReason::TooManyRows,
            LimitReason::BodyTooLarge,
            LimitReason::BatchTooLarge,
            LimitReason::OutOfRange,
        ];
        assert_eq!(
            reasons.map(LimitReason::as_str),
            [
                "text_too_long",
                "jsonb_too_large",
                "too_many_elements",
                "too_many_rows",
                "body_too_large",
                "batch_too_large",
                "out_of_range"
            ]
        );
        assert_eq!(
            serde_json::to_value(reasons).expect("reasons should serialize"),
            json!([
                "text_too_long",
                "jsonb_too_large",
                "too_many_elements",
                "too_many_rows",
                "body_too_large",
                "batch_too_large",
                "out_of_range"
            ])
        );
    }

    #[test]
    fn measures_compact_json_in_utf8_bytes() {
        let value = json!({ "value": "é" });
        let byte_length = value.to_string().len();
        let oversized = json!({ "value": "x".repeat(limits_policy().expect("embedded policy should parse").document.max_bytes) });

        assert!(byte_length > value.to_string().chars().count());
        let error =
            check_json_document("metadata", &oversized).expect_err("oversized JSON should fail");
        assert_eq!(error.code(), LimitReason::JsonbTooLarge.as_str());
        assert_eq!(
            serde_json::to_value(error.details()).expect("details should serialize"),
            json!({
                "field": "metadata",
                "measured": oversized.to_string().len(),
                "allowed": limits_policy().expect("embedded policy should parse").document.max_bytes,
            })
        );
    }
}
