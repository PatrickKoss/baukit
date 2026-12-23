# Traefik

This base installs Traefik chart `43.1.0` (Traefik `v3.8.2`) as a Deployment
in the `traefik` namespace behind a `LoadBalancer` Service. On k3s, ServiceLB
(klipper-lb) answers that Service: its `svclb-traefik` pods in `kube-system`
hold host ports 80 and 443 and forward to the Traefik pods. Traefik itself uses
no hostPort and no `hostNetwork`, so the `traefik` namespace can run the
`restricted` Pod Security level, and a rolling update can start the surge pod
while the old pod still serves (`maxUnavailable: 0`, `maxSurge: 1`).

The base runs one replica. The baremetal overlay sets `deployment.replicas: 2`
so a drain or rollout never leaves the edge empty. The PodDisruptionBudget uses
`maxUnavailable: 1`: with one replica it never blocks a node drain, and with two
it keeps one pod serving. The pods run with `priorityClassName:
platform-critical` from the cluster-baseline base. Helm creates and replaces the
chart CRDs on install and upgrade (`crds: CreateReplace`).

The API/dashboard is disabled. Ping on the internal `traefik` entrypoint and
Prometheus metrics on internal port 9100 are not exposed by the Service.

Keep ServiceLB enabled on k3s (do not pass `--disable=servicelb`). A cluster
without ServiceLB needs another LoadBalancer implementation, for example the
Hetzner CCM with a managed Load Balancer.

Before applying this base, disable k3s's packaged Traefik and Gateway API CRDs
on every server:

```yaml
# /etc/rancher/k3s/config.yaml
disable: [traefik, gateway-api-crd]
```

Restart k3s after changing that file and remove any old packaged Traefik
resources before Flux reconciles this release. On an existing cluster the
order of the restart and the `gateway-api` base does not matter for the CRDs,
see `../gateway-api/README.md`.

The chart release ships `default-rate-limit` and `default-connection-limit`
Middleware objects and attaches them to both public entrypoints, so every route
gets the baseline limits. An overlay may patch the thresholds or replace the
entrypoint middleware list with a reviewed alternative. The objects are
rendered through the chart so Helm installs the Traefik CRDs before creating
them.

## Startup waits for the NetworkPolicy sync

k3s enforces NetworkPolicies with kube-router. It adds a new pod's IP to the
ipsets of every policy that admits it in one full sync, which runs
asynchronously once the pod has an IP, and Ready plays no part in it
(`OnPodUpdate` in k3s-io/kube-router `pkg/controllers/netpol/pod.go`). Until
that sync lands, every backend's chain rejects the new Traefik pod's dials, and
Traefik answers `502 Bad Gateway` with `connect: connection refused`. Without a
gate the pod went Ready up to 6 s before its sync in 1 of 10 rollouts under
load.

The chart release adds Deployment and Service `traefik-sync-target`, one pod
that runs the Traefik binary with a single entrypoint on port 8090 and nothing
on it but `/ping`. It uses the Traefik image, so it needs no image of its own
and moves with the Traefik pin, and it starts no other program. A busybox
`nc -lk -e /bin/true` listener did the same job, but Falco's upstream rule
"Netcat Remote Code Execution in Container" rightly fires on `nc -e`, and
busybox `nc -k` works only with `-e`. The pod requests and limits 32 MiB with
`GOMEMLIMIT=20MiB`: 30 parallel clients drove the heap to 32 MiB without the
limit and to 18 MiB with it. NetworkPolicy `allow-sync-target-from-traefik` admits only pods
labelled `app.kubernetes.io/name: traefik` on that port, and
`allow-traefik-to-sync-target` lets Traefik dial it. Traefik's `startupProbe`
runs `nc -z -w 2 traefik-sync-target 8090` inside the Traefik pod every second.
The dial gets through only after the sync that writes the target's set, and that
same sync writes the backends' sets, so readiness starts only after the backends
admit the pod. kubelet's `httpGet` and `tcpSocket` probes come from the node and
would prove nothing here.

The probe allows 120 failures at 1 s, so a sync that takes tens of seconds
still starts the pod. It is a startup probe, not a readiness probe: a running
pod never runs it again, so a dead target cannot take a serving Traefik out of
service. If the target is down or its policy is wrong during a rollout, the new
pod never starts. kubelet restarts its container after 120 s with back-off, the
Deployment sees no progress after `progressDeadlineSeconds`, and helm-controller
fails the upgrade after its 5 m timeout. With `maxUnavailable: 0` the old pods
keep serving all along. A Traefik container that restarts inside a running pod
runs the startup probe again and waits for the target too.

The target is not a trust boundary: it answers `/ping` with `OK` and serves
nothing else, and only Traefik pods and the node's kubelet probes reach it. e2e `api-disruption` step
`traefik-start-waits-for-sync` empties the target's policy, rolls Traefik under
load, checks that the new pod stays unstarted for 45 s while the old pod serves
every request, then restores the policy and waits for the rollout.

## Edge hardening

Every TLS router uses the `default` TLSOption in the `traefik` namespace,
which the chart renders from `tlsOptions.default`: TLS 1.2 is the minimum,
`sniStrict` rejects handshakes whose SNI matches no certificate, curves are
X25519, P-256 and P-384, and TLS 1.2 offers only ECDHE AES-GCM and
ChaCha20-Poly1305 suites. Go fixes the TLS 1.3 suites.

Traefik `v3.8.0` applies no TLSOption to Gateway listeners
([traefik#13818](https://github.com/traefik/traefik/issues/13818)), so the base
sets `GODEBUG=fips140=on`. Go then refuses CBC and ChaCha20 suites and clients
that offer only X25519, and it allows P-521. The setting covers every TLS
connection of the process, outgoing ones too, so the `default` TLSOption's
ChaCha20 suites and plain X25519 no longer apply. Replace `GODEBUG` with
`tlsOptions` once a Traefik release applies them to Gateway listeners.

The `web` entrypoint answers every request with a permanent redirect to
`websecure` (`ports.web.http.redirections.entryPoint`). The `websecure`
entrypoint attaches `default-security-headers` after the limit middlewares. It
sets HSTS for one year with `includeSubDomains`, `X-Content-Type-Options:
nosniff`, `X-Frame-Options: DENY` and `Referrer-Policy:
strict-origin-when-cross-origin`. A route that must be framed or must not
preload HSTS needs its own reviewed entrypoint, not a weaker default.

Access logs are JSON without request headers and without the path
(`RequestPath`), because a path or its query can hold a sign-in code or an
invitation. A line still has the time, host, method, router, service, status and
duration. To see which part of an app failed, read the access log of its web
image, which has the first path segment, or the `request completed` lines of its
API, which have the route pattern.
`global.checkNewVersion` and `global.sendAnonymousUsage` are off.

### Gateway `platform`

Gateway `platform` has one HTTPS listener, `https`, on one named platform host,
never a wildcard. It accepts routes from
namespaces labelled `baukit.dev/ingress-backend: "true"`, which
`components/tenant` sets on tenant namespaces. A ListenerSet is refused.

| Overlay | `hostname` | Certificate Secret in `traefik` |
|---|---|---|
| local, e2e | `platform.localhost` | `local-default-tls` |
| baremetal, hetzner | `platform.example.com`, a placeholder | `platform-wildcard-tls`, which the consumer creates |

On baremetal and hetzner the consumer replaces both values with a Flux
`spec.patches` entry on its Traefik Kustomization:

```yaml
patches:
  - target: {group: gateway.networking.k8s.io, kind: Gateway, name: platform}
    patch: |-
      - op: replace
        path: /spec/listeners/0/hostname
        value: platform.apps.example.org
```

The listener names one host because a wildcard listener breaks every
`IngressRoute` and `Ingress` under it once product Gateways exist. Traefik's
Gateway provider (`buildListenerRule` in `pkg/provider/kubernetes/gateway`)
turns `*.example.org` into a root router `Host("**.example.org") &&
!(Host(<product host>) || ...)`, with one exclusion per product listener, and
gives it TLS options of its own. A router's priority is the length of its rule,
so with a few product listeners that router outranks an `IngressRoute` rule like
``Host(`shop.example.org`)`` and takes its requests. The TLS handshake for that
host still picks the `default` options, because the `IngressRoute`'s exact SNI
entry wins over the wildcard one. The `snicheck` middleware on the listener
router then sees different TLS options and answers 421 Misdirected Request.
With only `platform` the rule stayed shorter than any host rule, so nothing broke
until the second Gateway.

Keep a hostname on every HTTPS listener, because Traefik mishandles one without
([traefik#14386](https://github.com/traefik/traefik/issues/14386)). Every
`HTTPRoute` sets `sectionName: https`
([traefik#14418](https://github.com/traefik/traefik/issues/14418)).

All HTTPRoutes of a listener hostname share one root router, and the entrypoint
middlewares run per root router. A client IP has one budget of 100 requests per
second and 100 open requests per listener hostname. Products therefore attach to
their own Gateway, not to `platform`.

### Product Gateways

`../components/product-gateway` stamps one Gateway per tenant namespace, in
`traefik`, with listeners `api` and `web` on the product's hosts and the same
certificate Secret as `platform`. Its listeners admit routes only from that
namespace. All Gateways live in `traefik` next to the Secret, so none needs a
ReferenceGrant. The e2e suite `traefik-route-budgets` measures that one
product's exhausted budget leaves the other product and `platform` at 200. It
is the one suite with `concurrent: false`: Traefik resets the budget counters
on every configuration reload, and the other suites change routes and
EndpointSlices, so chainsaw runs it alone before the concurrent suites start.

### Client IP

`default-rate-limit` and `default-connection-limit` key on the client IP with
`sourceCriterion.ipStrategy.depth: 0`, which means the TCP peer address, and
Traefik writes that address into `X-Forwarded-For` for the backend. Both are
only right if the peer is the client.

With the Service's default `externalTrafficPolicy: Cluster`, the svclb pod and
kube-proxy SNAT every connection, even on a single node: Traefik sees a pod or
node address and every client of that node shares one bucket. The base sets
`externalTrafficPolicy: Local`. On a node with a Traefik pod, kube-proxy then
hands the connection to that pod with the client address intact, before it
reaches the svclb pod.

kube-proxy does that only for the addresses in the Service status. Every other
connection reaches the svclb pod: on a node without a Traefik pod, on another
address of a node that has one, and in a cluster of several nodes for a moment
while a svclb pod restarts.
The svclb pod forwards from its own pod address. Traefik would see a
`10.42.x.x` client: an IP allowlist with the pod network would admit everybody,
and all clients of that node would share one rate-limit bucket. Two settings
make such a connection fail instead:

- `allocateLoadBalancerNodePorts: false`. The svclb pod forwards to the node
  port, and without one it forwards to port 0, where nothing can listen. That
  holds from the first packet of a new svclb pod.
- NetworkPolicy `deny-traefik-servicelb-ingress` in `kube-system`
  (`servicelb-network-policy.yaml`) denies all ingress to the svclb pods of this
  Service. It covers a Service that still has its node ports, but k3s applies a
  policy only after the pod has started: on a three-node k3d cluster with node
  ports, a replaced svclb pod answered with the masked address for up to 2
  seconds. It needs the k3s network policy controller, so do not pass
  `--disable-network-policy`.

ServiceLB takes the addresses in the status from the nodes with a ready Traefik
pod:

```sh
kubectl -n traefik get svc traefik -o jsonpath='{.status.loadBalancer.ingress}'
kubectl get nodes -o wide
```

- **A node without a Traefik pod refuses 80 and 443.** Its address answers once a
  Traefik pod runs there, and the node that Traefik left starts to refuse. Point
  DNS only at nodes that run Traefik, or run a Traefik pod on every node.
- **A node with a Traefik pod refuses on every address outside the status.** If any
  of these nodes has an external address (`EXTERNAL-IP`), the status lists only
  external addresses. The private network address of the same node then refuses,
  and so does every Traefik node without an external address. The address of a
  VPN or of a second network card is never in the status by itself.
- **Behind 1:1 NAT the status needs the address that arrives at the node.** That is
  usually the internal one. With the public address in `node-external-ip`, every
  request through the NAT is refused. Leave `node-external-ip` out there.
- **To add an address, set `node-external-ip` in the k3s configuration** of every
  node that can run Traefik, with all addresses that clients use, separated by
  commas, and restart k3s. Leave the `node-ip` address out of that list: with it,
  Kubernetes drops the other external addresses. The status can therefore not hold
  the `node-ip` address and another address together.

If clients need both, for example the private address and the public one, accept the
masked address for the one that is not in the status. An overlay does that with
both patches together:

```yaml
patches:
  - patch: |
      apiVersion: networking.k8s.io/v1
      kind: NetworkPolicy
      metadata:
        name: deny-traefik-servicelb-ingress
        namespace: kube-system
      $patch: delete
  - target:
      kind: HelmRelease
      name: traefik
    patch: |
      - op: replace
        path: /spec/values/service/spec/allocateLoadBalancerNodePorts
        value: true
```

Then no route may rely on an IP allowlist that contains the pod network, and all
clients of such an address share one rate-limit bucket per node.

To see whether clients use such an address, compare the access log with the
addresses of the svclb pods while the Service still has its node ports and the
policy is not there yet. A count above 0 names a node on which these clients will be
refused:

```sh
kubectl -n traefik logs -l app.kubernetes.io/name=traefik --since=24h --tail=-1 >traefik.log
kubectl -n kube-system get pods \
  -l svccontroller.k3s.cattle.io/svcname=traefik,svccontroller.k3s.cattle.io/svcnamespace=traefik \
  -o jsonpath='{range .items[*]}{.status.podIP} {.spec.nodeName}{"\n"}{end}' |
  while read -r ip node; do echo "$node $(grep -cF "\"ClientHost\":\"$ip\"" traefik.log)"; done
```

`allocateLoadBalancerNodePorts: false` does not take the ports from a Service that
already has them, so an updated cluster keeps them until you remove them once:

```sh
kubectl -n traefik patch svc traefik --type json \
  -p '[{"op":"remove","path":"/spec/ports/0/nodePort"},{"op":"remove","path":"/spec/ports/1/nodePort"}]'
```

Give another `LoadBalancer` Service that needs the client address both
`externalTrafficPolicy: Local` and `allocateLoadBalancerNodePorts: false`. The
policy selects only the svclb pods of `traefik/traefik`. With
`externalTrafficPolicy: Cluster` the address is masked on every node, whatever the
node port setting.

`ports.web.forwardedHeaders` and `ports.websecure.forwardedHeaders` trust no
peer (`trustedIPs: []`, `insecure: false`), so Traefik drops a client-sent
`X-Forwarded-For` and the backend gets exactly one entry, the client. That is
why products behind this edge set `trusted_proxy_hops` to 1, as
`templates/backend/deploy/values.yaml` and the `baukit-app` chart do.

An overlay that puts a load balancer that terminates TCP in front of Traefik,
such as a managed Hetzner Load Balancer, loses the client address whatever the
traffic policy. It must then turn on PROXY protocol on the load balancer and
set `ports.web.proxyProtocol.trustedIPs` and
`ports.websecure.proxyProtocol.trustedIPs` to the load balancer's private
addresses, never `0.0.0.0/0`. PROXY protocol adds no `X-Forwarded-For` hop, so
`trusted_proxy_hops` stays 1 and the limit middlewares stay at depth 0.

The k3d `serverlb` container that publishes 80 and 443 on `127.0.0.1` is an
nginx TCP proxy, so requests from the host still arrive from its address. Only
clients on the k3d Docker network reach ServiceLB directly.

`deploy/platform/e2e/tests/traefik-edge` checks the TLS versions, the redirect,
the headers and the access log on a live cluster. Its `client-ip-preserved`
step calls the LoadBalancer address from two containers on the k3d network and
expects the backend to see each container's own address in `X-Forwarded-For`.
`deploy/platform/e2e/run.sh --three-nodes` runs the same step against every
node. There a node without a Traefik pod must refuse the connection.

## Local default certificate

`overlays/local/components/traefik` issues `local-default-tls` from the
`local-self-signed` ClusterIssuer for `localhost` and `*.localhost`, and adds
it to the `default` TLSStore (chart value `tlsStore.default`) both as a store
certificate and as the default certificate. With `sniStrict`, Traefik serves
only certificates whose SAN matches the SNI, and it never falls back to the
default certificate, so the store certificate entry is what makes routes
without their own secret work. The `local-traefik` Flux Kustomization depends
on `local-issuer` for that reason.

Local hosts must be exactly one label under `localhost`, such as
`fixture.localhost` or `api-fixture.localhost`. A wildcard covers one label
only: `localhost` itself is in the SAN list, but `api.fixture.localhost` is
not, and Traefik refuses its handshake. A product that needs deeper names
brings its own Certificate. The certificate is self-signed, so browsers and
clients must trust it explicitly or skip verification.

The base and other overlays get no default certificate: every host there
needs a TLS secret of its own.

## Monitoring

The chart emits a ServiceMonitor. The observability stack must install the
Prometheus Operator CRDs before the HelmRelease reconciles (typically by a Flux
`dependsOn` in the consuming overlay). The API check is disabled only so Helm
can render before that CRD exists; Kubernetes still requires the CRD at apply
time. The overlay supplies domains, the wildcard certificate, trusted proxy
CIDRs if a proxy is later introduced (see Client IP), and the replica count.

The ServiceMonitor adds a `backend` label, `<namespace>-<service>` for an
HTTPRoute. Traefik's service name contains a hash of the match rule, so a route
edit renames it. Prometheus stores that name as `exported_service`, because
`service` is the scraped Service. Group by `backend`.

No dashboard route, ops route, Certificate, domain, credential, or Secret is
created here.

## Timeouts and retries

The `web` and `websecure` entrypoints close a client that takes more than 60 s
to send its request (`readTimeout`) or to read the response (`writeTimeout`),
and drop idle keep-alive connections after 180 s (`idleTimeout`). The default
ServersTransport gives a backend 5 s to accept the connection (`dialTimeout`)
and 35 s to send response headers (`responseHeaderTimeout`), 5 s above the app
request timeout so the app answers its own timeout first. Idle upstream
connections close after 5 s (`idleConnTimeout`). The API's 10 s header read
timeout also runs while a keep-alive connection sits idle, so the API closes it
after 10 s. With Traefik's 90 s default, Traefik would reuse a connection the API
had just closed and answer 502, even for a `POST` it must not retry. Chart `43.1.0` maps
its `serversTransport` value only to the v3.8 read and write timeouts, so these
two go in through `additionalArguments`.

The `websecure` entrypoint retries every route through `default-retry` (2
attempts, 100 ms initial interval). It is the last entrypoint middleware, so a
retry costs no second token of the rate limit. Traefik `v3.8.0` retries only
when it cannot reach a pod, stops once a pod answers whatever the status, and
never retries `POST`, `PATCH` or `LOCK`.

There is no circuit-breaker Middleware: with one or
two API pods it would turn a partial failure into a full outage.
