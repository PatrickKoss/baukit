//! A guarded outbound HTTP client for destinations that users supply.
//!
//! Webhook URLs and provider endpoints come from users, so a plain HTTP client
//! can be pointed at `169.254.169.254`, a database on the private network, or
//! a host name whose DNS answer changes after it was checked. [`GuardedClient`]
//! closes those paths:
//!
//! - it resolves host names through the [`Resolver`] port and rejects the
//!   lookup when any answer fails the [`AddressPolicy`];
//! - it connects only to the answers it checked, once per new connection, so a
//!   second lookup cannot swap in another address;
//! - it never follows redirects and ignores proxy settings from the
//!   environment;
//! - it bounds the lookup, the connection, the whole request, and the response
//!   body;
//! - it returns an [`EgressError`] whose [`EgressError::retry_class`] uses
//!   [`baukit_http::classify_http_status_with_options`], and whose messages
//!   never contain the URL.
//!
//! `401` and `403` are revoked by default. Enable
//! [`EgressOptions::with_forbidden_rate_limit`] to recognize rate-limit headers
//! on `403` responses. `401` always stays revoked.
//! Every `5xx` with a valid `Retry-After` reports the capped delay through
//! [`EgressError::retry_class`]. Enable [`EgressOptions::with_error_body_limit`]
//! to capture a bounded error body and read its [`ErrorBody::problem_code`].
//! Bodies may contain personal data; error messages and debug output omit raw bytes.
//!
//! The address policy follows the IANA special-purpose address registries and
//! is pinned by the shared vectors in `fixtures/egress/address-policy-v1.json`.
//! [`AddressPolicy::PublicOnly`] is the default. For in-cluster services such
//! as Prometheus, use [`AddressPolicy::AllowPrivate`] with a non-empty
//! [`PrivateNetworks`] list. [`PrivateNetwork`] accepts private or shared CIDR
//! ranges with no host bits, such as `10.43.0.0/16` or `fd12:3456::/48`.
//! HTTPS can reach public and listed addresses; plain HTTP reaches listed
//! addresses only. Every DNS answer must pass, including [`StaticResolver`]
//! answers. Cloud metadata stays blocked, even inside a listed network.
//! [`AddressPolicy::AllowLoopback`] is for local development and tests.
//! [`AddressPolicy::PublicHttp`] opts into HTTP to public addresses.
//! [`AddressPolicy::OnlyEndpoint`] accepts one exact scheme, host and effective
//! port. [`AllowedEndpoint::new`] builds an operator-configured internal
//! endpoint that may resolve to private and loopback answers.
//! [`AllowedEndpoint::tenant`] builds one from a tenant-supplied host, which
//! accepts public answers only. The HTTP flag selects HTTP only or HTTPS only.
//! Metadata stays blocked.
//!
//! [`GuardedClient::execute_stream`] returns an [`EgressStreamResponse`] with
//! status, headers and chunked body reads under the same whole-request timeout,
//! total byte limit and request tracing as [`GuardedClient::execute`]. Opt into
//! empty-body redirect responses with [`EgressOptions::with_redirect_responses`].
//! Send each next URL through the guard again; redirects are never followed.
//!
//! [`GuardedConnector::connect_tunnel`] applies the same checks and returns a raw
//! TCP stream, for a proxy that forwards bytes it cannot read. The `unix-socket`
//! feature adds `UnixSocketChannel`, a gRPC channel to a local daemon's socket.
//! The `grpc` feature adds `GuardedGrpcChannel`, a gRPC channel over TCP with the
//! checks of [`GuardedClient`].
//!
//! [`UnguardedCalls`] counts the calls of a library that opens its own connections, such as
//! an SMTP client, in the same metrics. It checks nothing.
//!
//! # Example
//!
//! ```rust,no_run
//! use baukit_egress::{EgressOptions, EgressRequest, GuardedClient, ErrorBody};
//! use url::Url;
//!
//! # async fn deliver(body: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
//! let options = EgressOptions::default().with_error_body_limit(4096)?;
//! let client = GuardedClient::new("provider", options)?;
//! let url = Url::parse("https://hooks.example.com/deliver")?;
//! match client.execute(EgressRequest::post(url).with_body(body)).await {
//!     Ok(response) => tracing::debug!(status = %response.status(), "request succeeded"),
//!     Err(error) => {
//!         let retry_after = error.retry_class().retry_after();
//!         let problem_code = error.error_body().and_then(ErrorBody::problem_code);
//!         tracing::warn!(code = error.code(), problem_code, ?retry_after, "delivery failed");
//!         return Err(error.into());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The delivery scheduler honors `retry_after()` when retrying a `503` or `429`.
//! A `409` is permanent; log its problem code, such as `inventory_sequence_gap`.
//!
//! # Hosts in telemetry
//!
//! The `egress.request` span and the [`EGRESS_DESTINATION_INFO`] gauge name a host
//! only when the client's options do: the endpoint of [`AddressPolicy::OnlyEndpoint`]
//! built with [`AllowedEndpoint::new`] or [`AllowedEndpoint::from_url`], the entries of
//! [`EgressOptions::with_host_allowlist`] and [`EgressOptions::with_named_host`]. Every other host is
//! `user-chosen`, so a client for webhook URLs leaves no receiver in a trace. A host
//! under a wildcard entry appears as the wildcard.
//!
//! ```rust
//! use baukit_egress::{EgressOptions, GuardedClient, HostAllowlist};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let hosts = HostAllowlist::parse("api.provider.example")?;
//! let client = GuardedClient::new("provider", EgressOptions::default().with_host_allowlist(hosts))?;
//! # let _ = client;
//! # Ok(())
//! # }
//! ```
//!
//! # In-cluster services
//!
//! ```rust,no_run
//! use baukit_egress::{AddressPolicy, EgressOptions, EgressRequest, GuardedClient, PrivateNetworks};
//! use url::Url;
//!
//! # async fn collect() -> Result<(), Box<dyn std::error::Error>> {
//! let networks = PrivateNetworks::new(["10.43.0.0/16".parse()?])?;
//! let options = EgressOptions::default().with_policy(AddressPolicy::AllowPrivate(networks));
//! let client = GuardedClient::new("provider", options)?;
//! let url = Url::parse("http://prometheus.monitoring.svc:9090/api/v1/query?query=up")?;
//! let response = client.execute(EgressRequest::get(url)).await?;
//! # let _ = response;
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]

mod breaker;
mod capture;
mod cassette;
mod client;
mod connector;
mod endpoint;
mod error;
#[cfg(feature = "grpc")]
mod grpc;
mod host_allowlist;
mod metrics;
mod named_hosts;
mod options;
mod policy;
mod resolver;
mod unguarded_calls;
#[cfg(all(unix, feature = "unix-socket"))]
mod unix_socket;

pub use baukit_resilience::BreakerPolicy;
pub use cassette::{CassetteTransport, EgressTransport, UnrecordedReason};
pub use client::{
    EgressClientError, EgressRequest, EgressResponse, EgressStreamResponse, GuardedClient,
    ResponseBody, validate_destination,
};
pub use connector::GuardedConnector;
pub use endpoint::{AllowedEndpoint, AllowedEndpointError, EndpointOrigin};
pub use error::{DestinationRejection, EgressError, ErrorBody};
#[cfg(feature = "grpc")]
pub use grpc::GuardedGrpcChannel;
pub use host_allowlist::{ALLOWED_HOSTS_ENV, HostAllowlist, HostAllowlistError};
pub use metrics::{
    EGRESS_CIRCUIT_STATE, EGRESS_CIRCUIT_TRANSITIONS_TOTAL, EGRESS_DESTINATION_INFO,
    EGRESS_REQUEST_DURATION_SECONDS, EGRESS_REQUESTS_TOTAL,
};
pub use options::{EgressOptions, EgressOptionsError, MAX_ERROR_HEADER_VALUE_BYTES};
pub use policy::{
    AddressPolicy, PrivateNetwork, PrivateNetworkError, PrivateNetworks, is_public_address,
};
pub use resolver::{ResolveError, Resolver, StaticResolver, SystemResolver, resolve_destination};
pub use unguarded_calls::UnguardedCalls;
#[cfg(all(unix, feature = "unix-socket"))]
pub use unix_socket::UnixSocketChannel;

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
