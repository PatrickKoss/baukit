//! Takes secret values out of rendered objects before they reach a work file or kyverno.

use serde_json::Value;

const ENCRYPTED_PREFIX: &str = "ENC[";
const PLACEHOLDER: &str = "redacted";
/// [`PLACEHOLDER`] in base64, as `Secret.data` demands.
const ENCODED_PLACEHOLDER: &str = "cmVkYWN0ZWQ=";

/// The object without secret values or SOPS metadata, and whether SOPS had encrypted it.
pub fn redact(mut object: Value) -> (Value, bool) {
    let encrypted = object
        .as_object_mut()
        .is_some_and(|fields| fields.remove("sops").is_some());
    if object.get("kind").and_then(Value::as_str) == Some("Secret") {
        for (field, placeholder) in [("data", ENCODED_PLACEHOLDER), ("stringData", PLACEHOLDER)] {
            if let Some(values) = object.get_mut(field).and_then(Value::as_object_mut) {
                for value in values.values_mut() {
                    *value = Value::String(placeholder.to_owned());
                }
            }
        }
    }
    if encrypted {
        redact_ciphertext(&mut object);
    }
    (object, encrypted)
}

fn redact_ciphertext(value: &mut Value) {
    match value {
        Value::String(text) if text.starts_with(ENCRYPTED_PREFIX) => {
            PLACEHOLDER.clone_into(text);
        }
        Value::Array(items) => items.iter_mut().for_each(redact_ciphertext),
        Value::Object(fields) => fields.values_mut().for_each(redact_ciphertext),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn encrypted_objects_keep_names_and_keys_only() {
        let (object, encrypted) = redact(json!({
            "kind": "Secret",
            "metadata": {"name": "a"},
            "type": "Opaque",
            "data": {"key": "ENC[AES256_GCM,data:b]"},
            "stringData": {"url": "ENC[AES256_GCM,data:c]"},
            "sops": {"mac": "ENC[AES256_GCM,data:d]"},
        }));
        assert!(encrypted);
        assert_eq!(
            object,
            json!({
                "kind": "Secret",
                "metadata": {"name": "a"},
                "type": "Opaque",
                "data": {"key": ENCODED_PLACEHOLDER},
                "stringData": {"url": PLACEHOLDER},
            })
        );
    }

    #[test]
    fn plain_secrets_lose_their_values_and_other_objects_stay() {
        let (secret, encrypted) = redact(json!({"kind": "Secret", "stringData": {"a": "hunter2"}}));
        assert!(!encrypted);
        assert_eq!(
            secret,
            json!({"kind": "Secret", "stringData": {"a": PLACEHOLDER}})
        );
        let config = json!({"kind": "ConfigMap", "data": {"a": "b"}});
        assert_eq!(redact(config.clone()), (config, false));
    }

    #[test]
    fn ciphertext_outside_a_secret_goes_too() {
        let (object, encrypted) = redact(
            json!({"kind": "ConfigMap", "data": {"a": ["ENC[x]", "b"]}, "sops": {"mac": "m"}}),
        );
        assert!(encrypted);
        assert_eq!(object.pointer("/data/a"), Some(&json!([PLACEHOLDER, "b"])));
    }
}
