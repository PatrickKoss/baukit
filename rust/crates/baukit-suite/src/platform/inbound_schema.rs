use baukit_events::{
    EVENT_SCHEMA_VERSION, MAX_EVENT_ID_CHARACTERS, MAX_EVENT_PAYLOAD_KEY_CHARACTERS,
    MAX_EVENT_PAYLOAD_KEYS, MAX_EVENT_TYPE_SEGMENT_CHARACTERS, MAX_SOURCE_APP_CHARACTERS,
    MAX_USER_ID_CHARACTERS,
};
use utoipa::openapi::schema::AdditionalProperties;
use utoipa::openapi::{ObjectBuilder, RefOr, Schema, Type};
use utoipa::{PartialSchema, ToSchema};

use crate::domain::SUITE_MAX_BODY_BYTES;

const UNPADDED_PATTERN: &str = r"^[^\s\u0000](?:[^\u0000]*[^\s\u0000])?$";
const INSTANT_PATTERN: &str = r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,3})?Z$";
const TRACEPARENT_PATTERN: &str = "^00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$";

/// The event envelope that `PlatformEventDecoder` accepts.
pub(super) struct InboundEvent;

impl ToSchema for InboundEvent {}

impl PartialSchema for InboundEvent {
    fn schema() -> RefOr<Schema> {
        let segment = format!(
            "[a-z][a-z0-9_]{{0,{}}}",
            MAX_EVENT_TYPE_SEGMENT_CHARACTERS - 1
        );
        let source_app = format!("^[a-z][a-z0-9_-]{{0,{}}}$", MAX_SOURCE_APP_CHARACTERS - 1);
        let payload_key = format!(
            "^[a-z][a-zA-Z0-9]{{0,{}}}$",
            MAX_EVENT_PAYLOAD_KEY_CHARACTERS - 1
        );
        ObjectBuilder::new()
            .description(Some(format!(
                "An event envelope of at most {SUITE_MAX_BODY_BYTES} bytes."
            )))
            .property("eventId", identifier(MAX_EVENT_ID_CHARACTERS))
            .required("eventId")
            .property("type", text(format!(r"^{segment}(?:\.{segment}){{2}}$")))
            .required("type")
            .property("userId", identifier(MAX_USER_ID_CHARACTERS))
            .required("userId")
            .property("occurredAt", text(INSTANT_PATTERN))
            .required("occurredAt")
            .property("sourceApp", text(source_app))
            .required("sourceApp")
            .property(
                "schemaVersion",
                ObjectBuilder::new()
                    .schema_type(Type::Integer)
                    .enum_values(Some([EVENT_SCHEMA_VERSION])),
            )
            .required("schemaVersion")
            .property(
                "payload",
                ObjectBuilder::new()
                    .max_properties(Some(MAX_EVENT_PAYLOAD_KEYS))
                    .property_names(Some(text(payload_key)))
                    .additional_properties(Some(AdditionalProperties::FreeForm(true))),
            )
            .required("payload")
            .property("traceparent", text(TRACEPARENT_PATTERN))
            .additional_properties(Some(AdditionalProperties::FreeForm(false)))
            .into()
    }
}

fn text(pattern: impl Into<String>) -> ObjectBuilder {
    ObjectBuilder::new()
        .schema_type(Type::String)
        .pattern(Some(pattern))
}

fn identifier(max_characters: usize) -> ObjectBuilder {
    text(UNPADDED_PATTERN)
        .min_length(Some(1))
        .max_length(Some(max_characters))
}
