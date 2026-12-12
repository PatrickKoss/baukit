use std::{collections::BTreeSet, fmt, fmt::Write as _};

use aws_lc_rs::hmac;
use baukit_core::capture::CapturedBody;
use serde_json::{Map, Value};

/// The value that replaces a secret header in a cassette.
pub const REDACTED: &str = "[redacted]";

/// The prefix of every keyed hash in a cassette.
pub const KEYED_HASH_PREFIX: &str = "hmac-sha256:";

/// Headers a cassette never keeps, whatever the configuration says.
pub const ALWAYS_SECRET_HEADERS: [&str; 4] = [
    "authorization",
    "cookie",
    "set-cookie",
    "proxy-authorization",
];

const KEY_ID_LABEL: &[u8] = b"baukit-capture-key-id";
const KEY_ID_BYTES: usize = 8;

/// Redacts headers, bodies and query values before a cassette is written.
///
/// Secret headers become [`REDACTED`]. JSON fields on the redaction list and
/// query values become a keyed HMAC-SHA256, so equal values stay equal on
/// replay without the cassette holding them. Bodies that are not JSON keep only
/// their length and keyed hash. Its `Debug` output names only the key id.
#[derive(Clone)]
pub struct Redactor {
    key: hmac::Key,
    key_id: String,
    secret_headers: BTreeSet<String>,
    fields: BTreeSet<String>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Redactor")
            .field("key_id", &self.key_id)
            .field("secret_headers", &self.secret_headers)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

impl Redactor {
    /// Builds a redactor from the key bytes, extra secret header names and JSON field names.
    ///
    /// Header names compare case-insensitively. Field names compare after
    /// [`normalize_field`], so `owner_id` also covers `ownerId`.
    pub fn new<'a>(
        key: &[u8],
        secret_headers: impl IntoIterator<Item = &'a str>,
        fields: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let key = hmac::Key::new(hmac::HMAC_SHA256, key);
        let tag = hmac::sign(&key, KEY_ID_LABEL);
        let prefix: Vec<u8> = tag.as_ref().iter().copied().take(KEY_ID_BYTES).collect();
        let key_id = hex(&prefix);
        let secret_headers = ALWAYS_SECRET_HEADERS
            .into_iter()
            .chain(secret_headers)
            .map(str::to_ascii_lowercase)
            .collect();
        let fields = fields.into_iter().map(normalize_field).collect();
        Self {
            key,
            key_id,
            secret_headers,
            fields,
        }
    }

    /// The key id a cassette header records. It reveals nothing about the key.
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// The keyed hash of `bytes`, prefixed with [`KEYED_HASH_PREFIX`].
    #[must_use]
    pub fn keyed_hash(&self, bytes: &[u8]) -> String {
        format!(
            "{KEYED_HASH_PREFIX}{}",
            hex(hmac::sign(&self.key, bytes).as_ref())
        )
    }

    /// Replaces the value of every secret header with [`REDACTED`].
    #[must_use]
    pub fn headers(&self, headers: &[(String, String)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(name, value)| {
                let name = name.to_ascii_lowercase();
                let value = if self.secret_headers.contains(&name) {
                    REDACTED.to_owned()
                } else {
                    value.clone()
                };
                (name, value)
            })
            .collect()
    }

    /// Redacts a body: JSON keeps its shape with listed fields hashed, anything else
    /// keeps only its length and keyed hash.
    #[must_use]
    pub fn body(&self, bytes: &[u8]) -> CapturedBody {
        if bytes.is_empty() {
            return CapturedBody::Empty;
        }
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) => CapturedBody::Json {
                value: self.json(value),
            },
            Err(_) => CapturedBody::Opaque {
                length: bytes.len(),
                hash: self.keyed_hash(bytes),
            },
        }
    }

    /// Redacts a JSON value: every field on the list, at any depth, becomes the
    /// keyed hash of its JSON encoding.
    #[must_use]
    pub fn json(&self, value: Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .into_iter()
                    .map(|(name, value)| {
                        let value = if self.fields.contains(&normalize_field(&name)) {
                            Value::String(self.keyed_hash(value.to_string().as_bytes()))
                        } else {
                            self.json(value)
                        };
                        (name, value)
                    })
                    .collect::<Map<_, _>>(),
            ),
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|item| self.json(item)).collect())
            }
            other => other,
        }
    }

    /// Drops a URL's credentials and fragment and hashes every query value.
    #[must_use]
    pub fn target(&self, target: &str) -> String {
        let target = target.split('#').next().unwrap_or_default();
        let target = strip_userinfo(target);
        let Some((path, query)) = target.split_once('?') else {
            return target;
        };
        let query = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| match pair.split_once('=') {
                Some((name, value)) => format!("{name}={}", self.keyed_hash(value.as_bytes())),
                None => pair.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("&");
        format!("{path}?{query}")
    }
}

/// The form a JSON field name and a redaction list entry compare in: lowercase,
/// without `_` and `-`.
#[must_use]
pub fn normalize_field(name: &str) -> String {
    name.chars()
        .filter(|character| !matches!(character, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn strip_userinfo(target: &str) -> String {
    let Some((scheme, rest)) = target.split_once("://") else {
        return target.to_owned();
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{tail}")
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _infallible = write!(text, "{byte:02x}");
            text
        })
}
