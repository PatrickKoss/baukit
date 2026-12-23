use std::{
    borrow::Cow,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use axum::http::Method;
use baukit_resilience::Outcome;
use baukit_telemetry::MetricLabel;
use tokio::net::TcpStream;
use tracing::Instrument;
use url::{Host, Url};

use crate::{
    EgressClientError, EgressError, EgressOptions, EgressTransport, HostAllowlist, Resolver,
    SystemResolver, UnrecordedReason,
    breaker::{Guard, error_outcome},
    client::{
        HTTP_SCHEME, check_destination, checked_addresses, deployment_hosts, record_error,
        request_span, request_timeout,
    },
    metrics::record_request,
    named_hosts::NamedHosts,
};

/// Opens raw TCP tunnels to destinations the address policy allows.
///
/// Use it on the proxy side of an HTTP `CONNECT`, where the caller forwards
/// bytes it cannot read. The connector dials the destination itself. It uses no
/// upstream proxy and sends nothing on the stream.
///
/// The allowlists, address policy, DNS pinning, circuit breaker and in-flight
/// cap work as in [`GuardedClient`](crate::GuardedClient), with state of their
/// own. Options about requests and responses have no effect. After the stream is
/// returned, the caller bounds its lifetime and its bytes.
#[derive(Clone)]
pub struct GuardedConnector<R: Resolver = SystemResolver> {
    resolver: R,
    options: EgressOptions,
    deployment_hosts: Option<HostAllowlist>,
    guard: Guard,
    hosts: NamedHosts,
    transport: EgressTransport,
}

impl GuardedConnector {
    /// Builds a connector that resolves through the operating system.
    ///
    /// `destination` is the `destination` metric label, so it must be a fixed
    /// name, never a host or URL.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::with_resolver`].
    pub fn new(
        destination: impl Into<Cow<'static, str>>,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        Self::with_resolver(destination, SystemResolver, options)
    }
}

impl<R: Resolver> GuardedConnector<R> {
    /// Builds a connector that resolves through `resolver`.
    ///
    /// # Errors
    ///
    /// Returns [`EgressClientError`] when [`ALLOWED_HOSTS_ENV`](crate::ALLOWED_HOSTS_ENV)
    /// is set to an invalid [`HostAllowlist`].
    pub fn with_resolver(
        destination: impl Into<Cow<'static, str>>,
        resolver: R,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        let guard = Guard::new(
            MetricLabel::bounded(destination),
            options.circuit_breaker().copied(),
            options.max_in_flight(),
        );
        let deployment_hosts = deployment_hosts()?;
        Ok(Self {
            resolver,
            deployment_hosts,
            hosts: NamedHosts::register(guard.destination(), &options),
            options,
            guard,
            transport: EgressTransport::Live,
        })
    }

    /// Opens tunnels through `transport`. With [`EgressTransport::Cassette`],
    /// every tunnel fails with [`EgressError::Unrecorded`].
    #[must_use]
    pub fn with_transport(mut self, transport: EgressTransport) -> Self {
        self.transport = transport;
        self
    }

    /// Resolves, checks and dials `destination`, and returns the connected stream.
    ///
    /// Only the scheme, host and port of `destination` are used. Pass `https` for
    /// a tunnel that carries TLS. `http` needs a policy that allows plain HTTP.
    /// The connection goes to an address that passed the check, without a second
    /// lookup. The connect timeout covers all addresses together.
    ///
    /// The call runs in an `egress.request` span with method `CONNECT`, and adds
    /// one `egress_requests_total` sample with status `none`. The in-flight slot
    /// is released when this returns.
    ///
    /// # Errors
    ///
    /// Before any connection, returns [`EgressError::Destination`] or
    /// [`EgressError::BlockedAddress`] when the URL or its resolved addresses fail
    /// the policy, [`EgressError::Resolve`] when DNS fails,
    /// [`EgressError::CircuitOpen`] or [`EgressError::Saturated`] when the guard
    /// refuses the call, and [`EgressError::Unrecorded`] under a cassette.
    /// Returns [`EgressError::Timeout`] when the lookup, the connect or the caller's
    /// request deadline runs out, and [`EgressError::Transport`] when no address
    /// accepts the connection.
    pub async fn connect_tunnel(&self, destination: &Url) -> Result<TcpStream, EgressError> {
        let span = request_span(&Method::CONNECT, destination, &self.hosts);
        let result = self.open(destination).instrument(span.clone()).await;
        if let Err(error) = &result {
            record_error(&span, error);
        }
        record_request(self.guard.destination(), result.as_ref().map(|_| None));
        result
    }

    async fn open(&self, destination: &Url) -> Result<TcpStream, EgressError> {
        if let EgressTransport::Cassette(_) = &self.transport {
            return Err(EgressError::Unrecorded {
                method: Method::CONNECT,
                reason: UnrecordedReason::Tunnel,
            });
        }
        check_destination(destination, &self.options, self.deployment_hosts.as_ref())?;
        let (timeout, judged) = request_timeout(&self.options)?;
        let admitted = self.guard.admit(destination)?;
        let connected = tokio::time::timeout(timeout, self.resolve_and_dial(destination))
            .await
            .unwrap_or(Err(EgressError::Timeout));
        let outcome = connected.as_ref().map_or_else(
            |error| error_outcome(error, judged),
            |_stream| Outcome::Success,
        );
        drop(self.guard.finish(admitted, outcome));
        connected
    }

    async fn resolve_and_dial(&self, destination: &Url) -> Result<TcpStream, EgressError> {
        let port = destination
            .port_or_known_default()
            .ok_or(EgressError::Resolve)?;
        let addresses = match destination.host() {
            Some(Host::Ipv4(address)) => vec![IpAddr::V4(address)],
            Some(Host::Ipv6(address)) => vec![IpAddr::V6(address).to_canonical()],
            Some(Host::Domain(name)) => {
                checked_addresses(
                    &self.resolver,
                    name,
                    self.options.policy(),
                    self.options.resolve_timeout(),
                    destination.scheme() == HTTP_SCHEME,
                )
                .await?
            }
            None => return Err(EgressError::Resolve),
        };
        dial(&addresses, port, self.options.connect_timeout()).await
    }
}

/// Connects to the first address that accepts. Each address gets an equal share
/// of `timeout`, so one that drops packets cannot starve the next.
async fn dial(
    addresses: &[IpAddr],
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, EgressError> {
    let share = u32::try_from(addresses.len())
        .ok()
        .and_then(|count| timeout.checked_div(count))
        .unwrap_or(timeout);
    let mut last = EgressError::Resolve;
    for address in addresses {
        let connecting = TcpStream::connect(SocketAddr::new(*address, port));
        last = match tokio::time::timeout(share, connecting).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => EgressError::Transport(Box::new(error)),
            Err(_) => EgressError::Timeout,
        };
    }
    Err(last)
}
