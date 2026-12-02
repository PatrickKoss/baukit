{% if context.auth_enabled %}use std::sync::Arc;

use baukit_test::FakeIdentityAccountDeleter;

{% endif %}use {{ context.app_crate }}_api::ApiPorts;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}
/// In-memory repositories{% if context.auth_enabled %} and a fake identity deleter{% endif %} for API tests.
pub enum InMemoryPorts {}

impl ApiPorts for InMemoryPorts {
    type Items = InMemoryItemRepository;
{% if context.auth_enabled %}    type Users = InMemoryUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
{% endif %}}
