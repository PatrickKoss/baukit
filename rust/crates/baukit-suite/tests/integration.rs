#![cfg(test)]

#[cfg(feature = "jobs")]
#[path = "support/ring.rs"]
mod ring;

#[cfg(feature = "http")]
#[path = "support/system_scope.rs"]
mod system_scope;

#[cfg(all(feature = "http", feature = "jobs", feature = "delivery"))]
mod automatic_approval;
#[cfg(all(feature = "http", feature = "jobs", feature = "delivery"))]
mod compose;
#[cfg(feature = "platform")]
mod credit_daily_limit;
#[cfg(all(feature = "http", feature = "jobs", feature = "delivery"))]
mod database_failure;
#[cfg(feature = "jobs")]
mod delivery_probe_wait;
#[cfg(feature = "jobs")]
mod delivery_withheld;
#[cfg(feature = "platform")]
mod entitlement_cache_conformance;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod entitlement_cache_vs_fake;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod erasure_fence;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod event_write_guard;
#[cfg(feature = "hub-stand-in")]
mod foreign_product_events;
#[cfg(feature = "platform")]
mod hub_organizations_trace;
#[cfg(feature = "jobs")]
mod job_failure_codes;
#[cfg(feature = "jobs")]
mod job_lock_order;
#[cfg(feature = "test-support")]
mod member_copy;
#[cfg(feature = "delivery")]
mod peer_breaker;
#[cfg(feature = "platform")]
mod platform;
#[cfg(feature = "platform")]
mod platform_custom_inbox;
#[cfg(feature = "platform")]
mod platform_event_helpers;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod platform_free_answers;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod platform_held_answers;
#[cfg(feature = "platform")]
mod platform_hub;
#[cfg(feature = "platform")]
mod platform_hub_contract;
#[cfg(feature = "platform")]
mod platform_hub_erasure;
#[cfg(feature = "platform")]
mod platform_membership_cache;
#[cfg(feature = "platform")]
mod platform_plan;
#[cfg(feature = "platform")]
mod platform_plan_organizations;
#[cfg(feature = "hub-stand-in")]
mod platform_receiver_rotation;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod platform_returning_rows;
#[cfg(feature = "platform")]
mod platform_signatures;
#[cfg(all(feature = "platform", feature = "postgres"))]
mod platform_storage;
#[cfg(all(feature = "http", feature = "jobs", feature = "delivery"))]
mod protocol;
#[cfg(all(feature = "http", feature = "jobs", feature = "delivery"))]
mod span_text;
#[cfg(all(
    feature = "http",
    feature = "jobs",
    feature = "delivery",
    feature = "platform"
))]
mod webhook_count;
