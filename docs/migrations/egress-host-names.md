# Hosts in outbound telemetry

`baukit-egress` now names a host in the `egress.request` span only when the client's options list it.
For every other client `server.address` is `user-chosen` and `server.port` is absent. The new gauge
`egress_destination_info{destination, server_address}` lists the configured hosts of each client.

A client names its hosts in one of three ways:

- `AddressPolicy::OnlyEndpoint` with `AllowedEndpoint::new` or `AllowedEndpoint::from_url`. These clients
  keep their host in traces and need no change.
- `EgressOptions::with_host_allowlist`. An exact entry shows the host, a wildcard entry shows the wildcard.
- `EgressOptions::with_named_host(&url)`. It names one host and permits or refuses nothing.

`BAUKIT_EGRESS_ALLOWED_HOSTS` still restricts every client and names no host.

## Steps

1. Look at each `GuardedClient`, `GuardedConnector` and `GuardedGrpcChannel` your product builds with another
   policy. Until you change it, its traces show `user-chosen`.
2. For a client that calls fixed hosts, list them. The client then refuses every other host with
   `EgressError::Destination(DestinationRejection::Host)`, so include hosts for uploads, downloads and redirects
   you follow yourself. An allowlist takes names only. For an IP address use `OnlyEndpoint`, or `with_named_host`
   when the client must also reach other hosts.

   ```rust
   let hosts = HostAllowlist::parse("api.provider.example")?;
   let options = EgressOptions::default().with_host_allowlist(hosts);
   ```

3. Leave a client for URLs that users typed as it is. If it also calls fixed hosts, split it in two.
4. Check that no host a user typed reaches `AllowedEndpoint::new`, `AllowedEndpoint::from_url`,
   `with_host_allowlist` or `with_named_host`. Use `AllowedEndpoint::tenant` or `AllowedEndpoint::tenant_from_url` for it.
5. Change trace queries and dashboards that filter on `server.address` of such a client. The `destination`
   label of `egress_requests_total` tells clients apart in metrics.
6. If you match on the text of `EgressError`'s `Debug` output, use `EgressError::code()`. `Debug` no longer prints
   socket addresses or header values.
7. If you downcast the cause of `EgressError::Transport` to `reqwest::Error`, keep a fallback. The cause is a fixed
   text when its message contains a host the options do not list, as with a certificate for another name.
8. A copy of `baukit-service-overview.json` gains the panel "Configured outbound hosts". Take the new file.
9. If you build the suite peer client yourself, replace `ReqwestSuitePeerClient::new(config.allow_loopback)` with
   `ReqwestSuitePeerClient::from_config(&config)`, which names the configured peers. `compose` already does.
10. In a platform backend, take the template's `PlatformHubConfig::hub_client(&platform)`. It names the hosts of
    the configured hub URLs. For your own client passed to `HubClient` or `OAuthClient`, call `with_named_host`.

## Library logs

`RUST_LOG=debug` no longer shows debug lines of `hyper_util`, `reqwest`, `rustls` and `tonic`, because they contain
hosts and addresses. They stay at `info`, as `rmcp` already did. `rustls_platform_verifier` is off at every level,
also under the default `info`, because its error line names the host of a failed certificate check. The caller still
gets the failure as `EgressError::Transport`.

To see one of them, name it: `RUST_LOG=debug,hyper_util=trace`, or a raised log level with `hyper_util=trace`. Its
output then contains hosts that users typed. If an alert or a log query matches a line of these libraries, move it to
`egress_requests_total` or name the library in the filter.
