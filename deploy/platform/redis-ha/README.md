# Shared Redis Sentinel HA base

This optional, secret-free base installs three Redis pods, each with a Redis
server and Sentinel sidecar, for expendable shared platform state such as
application-level rate-limit counters. The application contract URL is:

```text
redis+sentinel://redis-sentinel.platform-redis.svc:26379/mymaster
```

Sentinel monitors master name `mymaster` with quorum 2. The Sentinel in
`redis-0` marks an unavailable master down after 5 seconds, the one in
`redis-1` after 7 and the one in `redis-2` after 9, so the two surviving
Sentinels do not start a failover at the same moment and split the vote.
Sentinel uses a 10-second failover timeout and synchronizes one replica at a
time.

Both containers start through `redis-ha.sh`, which the kustomization ships as
the `redis-ha-scripts` ConfigMap. On start the script asks the Sentinels in the
other pods for the current master:

- One master reported: Redis starts as its replica and Sentinel monitors it.
- No answer: `redis-0` starts as master after 60 seconds of tries 5 seconds
  apart, the other pods replicate from it after three tries. This is the
  cold-start path. `redis-0` waits longer because kube-router rejects a new
  pod's traffic until it programs the pod IP, which took over 15 seconds on CI
  runners. A restarted `redis-0` that gave up earlier started as an empty
  master, and the replicas resynced to it.
- This pod reported as master: the pod was master and restarted before the
  failover finished. Redis waits up to 109 seconds for the Sentinels to promote
  another pod and starts as master only if they still agree on this pod. A
  Sentinel whose timer stalled for more than 2 seconds sits in TILT mode for
  30 seconds and neither votes nor fails over. When two Sentinels start the
  failover at the same moment, each votes for itself and the election fails.
  Sentinel retries twice the failover timeout (20 seconds) after the try
  before, so the wait covers the slowest detection (9 seconds), one TILT
  period, three retries and one more failover timeout for the election and
  promotion. Starting as master earlier would make the replicas resync to the empty data set.
- Different masters reported: Redis keeps retrying, then exits so the kubelet
  restarts it.

Sentinel waits for the local Redis and monitors the master that Redis chose,
so on a cold start no Sentinel monitors a guess. Sentinel rewrites and fsyncs
its config on every vote, and the vote request to the other Sentinel leaves
only after that write, so the config sits on a memory-backed `emptyDir`. On
disk, a slow fsync held the request back until the other Sentinel had voted
for itself. Both containers have a startup
probe that allows 3 minutes for this before the liveness probe takes over.

Every pod announces its stable headless name
(`redis-N.redis-headless.platform-redis.svc.cluster.local`) to Sentinel, with
`announce-hostnames` and `resolve-hostnames` on, so a restarted pod with a new
IP keeps its identity. `test_redis_ha.py` covers the decisions with a stubbed
`redis-cli`, and `deploy/platform/e2e/tests/redis-ha` kills the master on a
live cluster.

## Choosing a Redis base

Choose `deploy/platform/redis/` for the smallest footprint when a Redis
restart is acceptable and automatic failover is unnecessary. Choose this
`redis-ha` base when continued service after one Redis pod is lost justifies
three Redis and three Sentinel processes. Both bases use the
`platform-redis` namespace and overlap on the `redis` Service and policy names,
so they are mutually exclusive per cluster. Switch a single Flux/Kustomize
composition from one path to the other; do not compose both paths together.

The overlapping `redis` Service remains a normal ClusterIP in both bases,
which avoids an immutable Service change during a switch. In HA mode it can be
used for best-effort direct reads, but it selects masters and replicas and is
not a safe write endpoint. Applications should use the Sentinel URL above so
they discover the current writable master. `redis-headless` exists only for
stable peer DNS, and `redis-sentinel` exposes all Sentinel sidecars on port
26379.

## Disruption and priority

The pods run as `platform-standard`. A PodDisruptionBudget with
`maxUnavailable: 1` lets a drain evict one pod at a time, so Sentinel keeps its
quorum of 2. On a single node the evicted pod has nowhere to go, so the budget
stops the drain after the first eviction. Use the `redis` base on one-node
clusters.

## Durability and sizing

Persistence is intentionally disabled (`--save ""` and `--appendonly no`).
Redis data, Sentinel configuration, and scratch space are `emptyDir` volumes.
Replication covers an individual pod loss, but a full StatefulSet restart
resets all rate-limit buckets. Do not store sessions, durable queues, or
business data here.

Each Redis container requests 10m CPU / 16 MiB and is limited to 100m CPU /
64 MiB; each Sentinel requests 5m CPU / 8 MiB and is limited to 250m CPU /
32 MiB. At 50m CPU a loaded 4-CPU node throttled Sentinel in 37% of its CFS
periods, and a throttled timer that stalls for more than 2 seconds puts
Sentinel into TILT mode; at 250m it was throttled in under 9%. With
`components/redis-ha-acl`, each `acl-reload` container requests 1m CPU / 4 MiB
and is limited to 20m CPU / 16 MiB; on the e2e cluster it used 1m CPU and under
1 MiB. Redis is capped at 48 MB with `allkeys-lru`. These values target
near-zero traffic and should be patched from measurements when traffic or key
cardinality grows. `components/redis-ha-tls` raises the Redis limit to 80 MiB, because every TLS
connection holds its own buffers and a certificate reload builds a second TLS context.

## NetworkPolicy client opt-in

The namespace denies ingress and egress by default. Port 6379 and Sentinel
port 26379 accept client traffic only when both the source Namespace and source
Pod carry:

```yaml
baukit.dev/redis-client: "true"
```

Redis pods may reach each other on 6379 and 26379 for replication and Sentinel
gossip, plus cluster DNS for peer-name resolution. No Secret, credentials,
product labels, or product configuration live in this base; the ACL component
below reads a Secret the consumer provides.

## ACL users (opt-in)

Without further composition Redis accepts every command from any client that
the NetworkPolicy lets in. To share one Redis between products, compose
`deploy/platform/components/redis-ha-acl` next to this base and give each
product its own key namespace and ACL user:

```yaml
resources:
  - ../../baukit/deploy/platform/redis-ha
  - redis-ha-acl.enc.yaml   # Secret platform-redis/redis-ha-acl
components:
  - ../../baukit/deploy/platform/components/redis-ha-acl
```

The consumer provides Secret `redis-ha-acl` in `platform-redis` with four keys:

| Key | Content |
|---|---|
| `users.acl` | The Redis ACL file, one `user` line per user, see below. |
| `replication-password` | Cleartext password of user `replication`. |
| `sentinel-password` | Cleartext password of user `sentinel`. |
| `monitor-password` | Cleartext password of user `monitor`. |

The user names are fixed. The passwords in `users.acl` can be cleartext
(`>password`) or SHA-256 hashes (`#<hex>`); the three separate keys must be
cleartext because Redis and Sentinel send them. `users.acl` must contain:

```text
user default on nopass resetkeys resetchannels -@all +ping +info
user replication on >REPLICATION_PASSWORD resetkeys resetchannels -@all +psync +replconf +ping
user sentinel on >SENTINEL_PASSWORD resetkeys resetchannels &__sentinel__:hello -@all +multi +exec +slaveof +replicaof +ping +info +role +publish +subscribe +config|rewrite +client|setname +client|kill +script|kill
user monitor on >MONITOR_PASSWORD resetkeys resetchannels -@all +ping +info +config|get +client|setname +slowlog|get +slowlog|len +latency|latest +latency|histogram
```

and one line per tenant, with its namespace from
`rate_limit.redis_key_namespace`:

```text
user <tenant> on ><password> resetkeys ~<namespace>* resetchannels -@all +eval +role +time +hmget +hset +pexpire +get +set +incrby +pexpireat
```

- `default` keeps only `PING` and `INFO` without a password. The probes run
  `redis-cli ping`, and the Sentinel container reads `INFO replication` from
  its local Redis before it writes its config. Any key access as `default`
  gets `NOPERM`.
- `replication` is what every replica sends as `masteruser`/`masterauth`.
  `PSYNC` and `REPLCONF` are the replication handshake.
- `sentinel` is the user Sentinel authenticates with (`sentinel auth-user`,
  `auth-pass`). The list is the one the Redis Sentinel documentation gives:
  `INFO`, `ROLE` and `PING` to monitor, `SLAVEOF`/`REPLICAOF`, `MULTI`, `EXEC`,
  `CONFIG REWRITE`, `CLIENT KILL` and `SCRIPT KILL` to fail over, and
  `PUBLISH`/`SUBSCRIBE` on `__sentinel__:hello` to find the other Sentinels.
- `monitor` is the exporter's read-only user. It reads no keys.
- A tenant reaches only keys under its namespace. `EVAL` runs the rate-limit
  scripts, and Redis also checks the commands a script calls (`TIME`, `HMGET`,
  `HSET`, `PEXPIRE`, `GET`, `SET`, `INCRBY`, `PEXPIREAT`). `ROLE` lets the
  Sentinel client check that it reached the master. There is no `FLUSHALL`,
  `FLUSHDB`, `CONFIG`, `KEYS`, `SCAN` or `DEBUG`.

An operator user such as `user admin on >PASSWORD ~* &* +@all` is optional.
The e2e overlay has one because its test writes a key and waits for
replication.

Clients authenticate through the Sentinel URL. The credentials apply to the
Redis data nodes; Sentinel itself stays unauthenticated:

```text
redis+sentinel://<tenant>:<password>@redis-sentinel.platform-redis.svc:26379/mymaster
```

Sentinel stays open because Sentinel ACLs would need the same user on every
Sentinel plus `sentinel sentinel-user`/`sentinel-pass` for Sentinel-to-Sentinel
traffic. The NetworkPolicy limits who reaches port 26379. Keys stay unreadable
without a login on a data node, but a client that reaches Sentinel can also run
its commands, such as `SENTINEL FAILOVER`.

### Changing users without a restart

The component adds an `acl-reload` container (the same pinned Redis image,
`redis-ha.sh acl-reload`) to every pod. The Secret is mounted as a directory,
not with `subPath`, so the kubelet swaps in a changed `users.acl` in place,
usually within a minute of the Secret change. `acl-reload` checks the file's
SHA-256 every 5 seconds and on a change runs `ACL LOAD` against the Redis in
its own pod. Each pod loads its own copy, nothing restarts and Sentinel does
not fail over. Connections of users whose line did not change stay open. A
user added to the Secret can log in on every pod about a minute later, and a
removed user can no longer log in.

Redis does not load the mounted file directly. At start the redis container
copies it to `/tmp/redis-users.acl` and appends one line:

```text
user baukit-acl-reload on #<sha256 of a per-pod random password> resetkeys resetchannels -@all +acl|load
```

The password is 32 random bytes the redis container writes to the pod's `tmp`
volume on first start, readable only by the Redis user. That user may run
`ACL LOAD` and nothing else, so the reload needs no admin user in the Secret.
With `components/redis-ha-tls` the line ends in `+acl|load +config|set`, its only
other right. `CONFIG SET` loads a new certificate. Redis cannot limit it to the
TLS settings, so the user could change others too.
`acl-reload` rewrites the copy before each `ACL LOAD`. The user name
`baukit-acl-reload` is reserved; a Secret that defines it fails with
`Duplicate user`. Because the copy appends at the end, line numbers in Redis
errors match the Secret's `users.acl`.

When Redis rejects the new file, `ACL LOAD` changes nothing and the users
loaded last keep working. `acl-reload` logs the file and line Redis named,
with quoted tokens replaced by `<redacted>` because a token can be a password,
and tries the same file again every 60 seconds. Every rejected try counts in
`redis_commands_failed_calls_total{cmd="acl|load"}`, and the platform alert
pack fires `BaukitRedisAclLoadFailing` after 10 minutes of failures. Fix the
Secret; a restarted Redis would read the broken file and not start.

Two limits remain:

- `replication-password`, `sentinel-password` and `monitor-password` are read
  at container start. To rotate one, add the new password to the user's line
  next to the old one (`>old >new`), let it load, change the key and restart
  the pods one at a time
  (`kubectl -n platform-redis rollout restart statefulset/redis`), then drop
  the old password.
- Users created with `ACL SETUSER` at runtime vanish at the next Secret change
  or restart, since `ACL SAVE` writes only the copy in `/tmp`. Put every user
  in the Secret.

## TLS and client certificates (opt-in)

`components/redis-ha-tls` encrypts ports 6379 and 26379 and lets a client log in
with a certificate instead of a password. It needs Redis 8.6 or later for
`tls-auth-clients-user`, cert-manager, and `components/redis-ha-acl`. Passwords
keep working, and no client has to present a certificate.

Apply `deploy/platform/redis-ca` after cert-manager. It creates a private CA in
the `cert-manager` namespace and the ClusterIssuer `redis-ca`. Then compose the
component after the ACL one:

```yaml
resources:
  - ../../baukit/deploy/platform/redis-ha
  - redis-ha-acl.enc.yaml
components:
  - ../../baukit/deploy/platform/components/redis-ha-acl
  - ../../baukit/deploy/platform/components/redis-ha-tls
```

cert-manager issues the server certificate into Secret
`platform-redis/redis-server-tls`. Clients change the URL scheme to
`rediss+sentinel://` and trust the CA through `rate_limit.redis_ca_file`. The CA
certificate is public. Every Secret that `redis-ca` issues has it as `ca.crt`, and
a client without a certificate gets a copy from:

```bash
kubectl -n platform-redis get secret redis-server-tls -o jsonpath='{.data.ca\.crt}' | base64 -d
```

The plain ports close when the component is added. Pods that already use TLS
cannot talk to pods that do not, and every client needs the new URL scheme, so
plan an interruption. Delete the three pods together to keep it short:
`kubectl -n platform-redis delete pod -l app.kubernetes.io/name=redis`.

### Giving a tenant a certificate

Redis takes the ACL user from the common name of the certificate. For a
certificate login, the tenant's ACL user has the name of the tenant's namespace:

```text
user shop on resetkeys ~shop-production:* resetchannels -@all +eval +role +time +hmget +hset +pexpire +get +set +incrby +pexpireat
```

A user without a password can log in only with a certificate. Add `>password` to
allow both. The tenant then creates the Certificate in its own namespace, and
cert-manager writes the Secret there:

```yaml
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: redis-client
  namespace: shop
spec:
  secretName: redis-client
  commonName: shop
  duration: 72h
  renewBefore: 24h
  privateKey:
    algorithm: ECDSA
    size: 256
    rotationPolicy: Always
  usages:
    - digital signature
    - client auth
  issuerRef:
    group: cert-manager.io
    kind: ClusterIssuer
    name: redis-ca
```

The Kyverno policy `restrict-tenant-client-certificates` denies any other common
name, other usages, alternative names, client certificates from another issuer, and
a CertificateRequest the tenant sends to `redis-ca` itself. It also denies a
`duration` above 168h and a Certificate without one, for which cert-manager would
ask for 90 days. It checks namespaces
labelled `baukit.dev/tenant: "true"`. Platform namespaces are not checked.

The `baukit-app` chart maps the keys of the cert-manager Secret to the file names
the settings expect. Replace `SHOP` with the product's environment prefix:

```yaml
config:
  existingSecretRefs:
    - name: redis-client
      items:
        - key: tls.crt
          path: SHOP__RATE_LIMIT__REDIS_CREDENTIALS__CERT
        - key: tls.key
          path: SHOP__RATE_LIMIT__REDIS_CREDENTIALS__KEY
        - key: ca.crt
          path: redis-ca.crt
```

The remaining settings are `RATE_LIMIT__REDIS_URL`
(`rediss+sentinel://redis-sentinel.platform-redis.svc:26379/mymaster`),
`RATE_LIMIT__REDIS_CA_FILE` (`/etc/baukit/secrets/redis-ca.crt`),
`RATE_LIMIT__REDIS_CREDENTIALS__METHOD` (`client_certificate`) and
`RATE_LIMIT__REDIS_CREDENTIALS__USERNAME` (`shop`). The
[crate README](../../../rust/crates/baukit-ratelimit/README.md#login) describes them.

### Renewal

`acl-reload` also watches the mounted certificate, key and CA. On a change it runs
`CONFIG SET` for the three files on the Redis in its pod. Redis reads them
together and keeps the old ones when they do not load. Open connections stay open
and new ones get the new certificate.

Sentinel has no command that reloads a certificate. The script in the Sentinel
container restarts the Sentinel process on the config it last wrote, while the
container keeps running. It does so only for files that the Redis in its pod has
loaded: `acl-reload` writes their checksum to the pod's `tmp` volume, and the script
compares it with the mounted files before it stops the old process. Each pod waits 15 seconds times its ordinal first, so the
three Sentinels rarely restart together. The kubelets do not update the Secret at
the same moment, so an overlap can happen. A failover that starts then waits until two
Sentinels are back.

A Sentinel refuses connections while it restarts. A client that opens a connection at that
moment through the `redis-sentinel` Service can hit it. Name the three Sentinels in
the URL instead, and the client asks the next one:

```text
rediss+sentinel://redis-0.redis-headless.platform-redis.svc.cluster.local:26379,redis-1.redis-headless.platform-redis.svc.cluster.local:26379,redis-2.redis-headless.platform-redis.svc.cluster.local:26379/mymaster
```

A failed load is logged by `acl-reload` and tried again. It counts in
`redis_commands_failed_calls_total{cmd="config|set"}`, and
`BaukitRedisCertificateLoadFailing` fires after 10 minutes of failures. Its
[runbook](../../../docs/runbooks/platform/redis-certificate-load-failing.md) has the checks.

With a broken Secret the running Redis and Sentinel processes keep the previous
certificate, and failover works. A Redis or Sentinel container that starts anew reads
the broken files and fails until the Secret is fixed, so do not restart the pods.

Redis checks a client certificate only when the connection opens. A connection
stays open after its certificate expires, until either side closes it.

### When a certificate leaks

Redis keeps no revocation list and asks no OCSP server, so cert-manager cannot
withdraw a certificate. Whoever has the key can log in as that user until the
certificate expires, if the NetworkPolicy lets them reach Redis. Short lifetimes
limit that time, for a tenant to 168h at most, and renewing alone does not end it: the old certificate stays
valid next to the new one.

To stop one leaked certificate at once:

1. Add a user under another name, with a password and the same key namespace, and
   switch the tenant to the `password` method.
2. Remove the line of the leaked user from `users.acl`. `ACL LOAD` closes its
   connections, about a minute after the Secret changes. The certificate is then
   only the `default` user, which may run `PING` and `INFO`.
3. Find out how the key leaked, renew with
   `cmctl renew --namespace shop redis-client`, and wait until the leaked
   certificate has expired.
4. Add the line back and return the tenant to its certificate.

When the CA key leaks, every user is affected. Remove the users that log in by
certificate from `users.acl`, or add passwords and switch them as above. Then delete Secret
`cert-manager/redis-ca`, wait until cert-manager has issued a new CA, and renew
`platform-redis/redis-server` and every client certificate with `cmctl renew`.
Clients and servers trust one CA at a time, so connections fail until both sides
have the new one. The same holds for a planned change of the CA key. A routine
renewal of the CA certificate keeps its key, and certificates signed before stay valid.

## Metrics

A `redis_exporter` sidecar (v1.97.0, pinned by digest) in every pod reads the local Redis on
127.0.0.1 and serves `redis_*` metrics on port 9121 (`metrics`). The base ships a
PodMonitor for it, and Prometheus in `observability` is the only allowed client
of that port. With `components/redis-ha-acl`, the `exporter-password` init container writes
`monitor-password` into a JSON password file in a memory volume, and the exporter reads it with
`REDIS_PASSWORD_FILE`, so the password stays out of the environment. Order this base after the Kustomization that installs the
Prometheus Operator CRDs.
