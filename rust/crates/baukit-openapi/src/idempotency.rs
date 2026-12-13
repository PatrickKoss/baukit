use utoipa::openapi::path::{Parameter, ParameterBuilder, ParameterIn};
use utoipa::openapi::{ObjectBuilder, Required, Type};

/// The request header that makes a repeated write safe.
pub const IDEMPOTENCY_KEY_HEADER: &str = "Idempotency-Key";

const VISIBLE_ASCII_PATTERN: &str = "^[!-~]+$";

/// Returns the documented `Idempotency-Key` header parameter of a route that requires a key.
///
/// Pass the bounds of the route's `baukit_http::IdempotencyKeyRule`, so the schema states what the
/// handler enforces.
#[must_use]
pub fn idempotency_key_parameter(min_bytes: usize, max_bytes: usize) -> Parameter {
    ParameterBuilder::new()
        .name(IDEMPOTENCY_KEY_HEADER)
        .parameter_in(ParameterIn::Header)
        .required(Required::True)
        .description(Some(format!(
            "{min_bytes} to {max_bytes} visible ASCII characters. Send the same key again to \
             repeat a request."
        )))
        .schema(Some(
            ObjectBuilder::new()
                .schema_type(Type::String)
                .min_length(Some(min_bytes))
                .max_length(Some(max_bytes))
                .pattern(Some(VISIBLE_ASCII_PATTERN)),
        ))
        .build()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_parameter_states_the_accepted_keys() {
        let parameter = serde_json::to_value(idempotency_key_parameter(8, 64)).expect("JSON");
        assert_eq!(parameter["name"], "Idempotency-Key");
        assert_eq!(parameter["in"], "header");
        assert_eq!(parameter["required"], true);
        assert_eq!(
            parameter["schema"],
            json!({"type": "string", "minLength": 8, "maxLength": 64, "pattern": "^[!-~]+$"})
        );
    }
}
