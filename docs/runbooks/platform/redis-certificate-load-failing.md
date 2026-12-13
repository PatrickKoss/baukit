# BaukitRedisCertificateLoadFailing

## Meaning

cert-manager changed the server certificate of redis-ha (composed with `components/redis-ha-tls`), and
Redis has refused to load it for 10 minutes. The `acl-reload` container runs `CONFIG SET` with the
certificate, the key and the CA every 5 seconds until Redis accepts them. Redis keeps the previous three.

A person who runs `CONFIG SET` with a wrong value in a loop raises the same signal.

## Impact

Clients keep working until the previous certificate expires. After that every new TLS connection fails.
The running Sentinels keep the previous certificate too, because the script in their container restarts
Sentinel only for files that Redis has loaded. Failover still works.

A Redis or Sentinel container that starts anew reads the broken files and does not start. Once that
happens to two Sentinels, `BaukitRedisSentinelQuorumLost` fires too.

## First checks

The alert's own signal first:

```promql triage id=certificate-load-failures expect="> 0"
sum by (namespace, pod) (increase(redis_commands_failed_calls_total{namespace="platform-redis", cmd="config|set"}[<window>]))
```

```bash
kubectl -n platform-redis logs <pod> -c acl-reload --since=24h | grep 'server certificate'
kubectl -n platform-redis logs <pod> -c redis --since=15m | grep -i 'failed'
kubectl -n platform-redis get certificate,certificaterequest
kubectl -n platform-redis get pods
```

The `redis` container logs the OpenSSL reason on every try, such as `key values mismatch`. `acl-reload`
logs a failure once and again only when the answer changes, so look back to the last renewal.

Compare the public keys of the certificate and the key. The two sums must be equal:

```bash
kubectl -n platform-redis get secret redis-server-tls -o jsonpath='{.data.tls\.crt}' | base64 -d | openssl x509 -noout -pubkey | sha256sum
kubectl -n platform-redis get secret redis-server-tls -o jsonpath='{.data.tls\.key}' | base64 -d | openssl pkey -pubout | sha256sum
```

## Fix

- The sums differ, or a file is empty: something other than cert-manager wrote the Secret. Remove that
  writer, then issue the certificate again with `cmctl renew -n platform-redis redis-server`.
- The sums are equal: read the OpenSSL reason in the `redis` log. Compare the key algorithm and size of the
  Certificate with `components/redis-ha-tls`.
- `acl-reload` loads the fixed files within a few seconds of the kubelet updating the volume, about a
  minute after the Secret changes. It logs `loaded the server certificate`. Do not restart the pods
  before that, as neither Redis nor Sentinel starts with the broken files.

## Escalation

Page the platform owner if the certificate Redis still serves expires within a day, or if a redis-ha pod
is not running while the alert fires.
