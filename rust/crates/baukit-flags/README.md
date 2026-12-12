# baukit-flags

`baukit-flags` evaluates feature flags through a `FlagPort`. Each call takes a
key, a typed default and an `EvaluationContext`, and returns a `FlagResult`
shaped like OpenFeature's evaluation details: value, variant, reason and, on
failure, an error code. Evaluation never fails. A missing flag, a value of the
wrong type or an unreachable provider returns the caller's default with reason
`ERROR`.

```toml
[dependencies]
baukit-flags = { version = "0.44" }
```

## Adapters

`Flags` picks the adapter at startup and implements the port by matching:

- `Flags::Static(StaticFlags)` holds values fixed at startup. Build it with
  `with_value`, from a flagd flag file with `from_flagd_json` (each flag's
  `defaultVariant`), and apply `BAUKIT_FLAG_<KEY>` environment overrides with
  `with_env_overrides(std::env::vars())`. The variable name is the key in upper
  case with `-` and `.` turned into `_`.
- `Flags::Flagd(Box<FlagdOfrep>)` posts to flagd's OFREP endpoint,
  `/ofrep/v1/evaluate/flags/{key}`, through a `baukit-egress` `GuardedClient`.
  `FlagdOfrep::in_cluster(url)` may reach only that scheme, host and port and
  gives up after 500 ms. A flagd that is down, slow or answers garbage yields the
  default with error code `PROVIDER_NOT_READY` or `PARSE_ERROR`. The egress
  circuit breaker stops calling a flagd that keeps failing.

```rust
use baukit_flags::{EvaluationContext, FlagKey, FlagPort, Flags, StaticFlags};

const NEW_CHECKOUT: FlagKey<bool> = FlagKey::new("new-checkout", false);

# async fn run() {
let flags = Flags::Static(StaticFlags::new().with_value("new-checkout", true));
let context = EvaluationContext::for_subject("user-1").with_attribute("plan", "pro");
let result = flags.flag(NEW_CHECKOUT, &context).await;
assert!(result.value);
# }
```

`baukit generate flags` writes `FlagKey` constants like `NEW_CHECKOUT` from
`flags.toml`, so code names flags by constant and `baukit check` can tell which
declared flags are still used.

## Telemetry

Every evaluation through `Flags` adds a `feature_flag.evaluation` event to the
current span with `feature_flag.key`, `feature_flag.provider.name`,
`feature_flag.result.variant`, `feature_flag.result.reason` and, on failure,
`error.type`. It also increments
`baukit_feature_flag_evaluations_total{key,variant,reason}`. Keys come from
`flags.toml` and variants from the flag file, so the label set stays bounded.
OFREP calls also count under `egress_requests_total{destination="flagd"}`.
