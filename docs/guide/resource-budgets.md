# Set resource budgets

The product-root `limits.json` file is the shared policy for text, collection, JSON document, row, request body, batch, and whole-number range limits. Its numbers are examples. Replace them with reviewed product limits before release.

Backend code embeds the file at compile time through the domain `limits` module. A client that checks work before a request imports the same file during its build. Keep one policy file, and let the backend decide.

## Add a check in a client

The generated web app checks no limit. The generated mobile app checks the length of item names, and only without sign-in. Put the policy and the checks your screens use in `src/domain/limits.ts`. The lint config keeps React, Expo, Dexie, HTTP clients and browser globals out of `src/domain/`:

```ts
import limitsFixture from '../../../limits.json';
import {
  checkRange,
  checkTrimmedUnicodeScalars,
  enforceLimit,
  parseLimitsPolicy,
} from '@baukit/data-contracts/limits';

const LIMITS_POLICY = parseLimitsPolicy(limitsFixture, {
  version: 1,
  sections: {
    text: ['max_characters'],
    collection: ['max_elements'],
    document: ['max_bytes'],
    rows: ['max_count'],
    body: ['max_bytes'],
    batch: ['max_items'],
    ranges: ['interval_seconds'],
  },
  rangeKeys: ['ranges.interval_seconds'],
});

export function checkText(field: string, value: string): void {
  enforceLimit(field, 'text_too_long', () =>
    checkTrimmedUnicodeScalars(value, LIMITS_POLICY.text.max_characters),
  );
}

export function checkInterval(field: string, seconds: number): void {
  const { minimum, maximum } = LIMITS_POLICY.ranges.interval_seconds;
  enforceLimit(field, 'out_of_range', () => checkRange(seconds, minimum, maximum));
}
```

`checkMeasurement` checks a count or a byte length, and `checkCompactJsonUtf8Bytes` a JSON document. The schema must name every section in `limits.json`.

## Reason codes and policy format

The backend returns these stable reason codes, and client checks use the same ones: `text_too_long`, `jsonb_too_large`, `too_many_elements`, `too_many_rows`, `body_too_large`, `batch_too_large`, and `out_of_range`. Products own the copy shown for each code.

`check_text` and `check_json_document` also reject a NUL character, with the code `validation_failed` and the field name as the key in `details`. PostgreSQL cannot store the character, so text that skips the check fails in the database and answers 503. `baukit_http::refuse_nul()` is a layer that refuses the character in the path, the query and every `ApiJson` body before a handler runs.

The OpenAPI document of the backend takes the maximum length of an item name from `limits.json`. After a change to `text.max_characters`, run `scripts/openapi.sh` and `scripts/openapi-client.sh`. A reader of `maxLength` counts the padding of a text too, so the API checks the name as the client sent it, with `check_sent_text`, and then stores it trimmed. Use `check_sent_text` for every request text whose schema has a `maxLength`.

Increment `limits.json`'s policy version only when its shape or interpretation changes. A value change within the current shape keeps version 1. The parsers still accept maximum-only policies with their existing schema. Maximum-only entries remain positive integers, unless a product explicitly allows zero. Range entries accept zero, require both bounds, and reject negative or fractional bounds, unknown fields, and inverted bounds. Shared range bounds must fit JavaScript's safe integer range, 0 through 9007199254740991.

Declare an inclusive range in `limits.json`:

```json
"ranges": {
  "interval_seconds": { "minimum": 3600, "maximum": 2678400 }
}
```

The Rust parser loads `ranges` as a map of named bounds. The section may be absent in a maximum-only policy. A client names the keys in `sections.ranges` of its schema and marks each as a range in `rangeKeys`, such as `ranges.interval_seconds`. The TypeScript parser accepts range entries in any declared section; add matching fields to the Rust policy types when using another section.

Use both policy bounds when checking a duration in the backend:

```rust
let bounds = limits::limits_policy()?.ranges.get("interval_seconds").copied().ok_or(MissingRange)?;
limits::check_range("intervalSeconds", interval.as_secs(), bounds.minimum, bounds.maximum)?;
```

The Rust core helper uses `u64` for seconds so it accepts `Duration::as_secs()` on every target. Existing length and count helpers use `usize`. TypeScript uses non-negative safe integers. All range checks accept the minimum and maximum themselves. Inverted bounds fail explicitly, even when the measured value is also outside the bounds.

To add a maximum limit, add its key to `limits.json`, to the Rust policy types and to the schema of each client that reads the file, then call `enforceLimit` with its reason code. A maximum limit that may be zero goes in the schema's `allowZero` list as `section.key`.

A failed client check throws `LimitError` with `reason`, `field`, `measured`, and `allowed`. Range failures throw its subclass `LimitRangeError`, which adds `minimum` and `maximum`; its inherited `allowed` equals `maximum`. Invalid arguments and inverted bounds throw `RangeError` and pass through `enforceLimit`.

Generated backend services preserve domain limit errors. `map_limit_error` maps them to HTTP 400 in the existing error envelope. Range failures carry both bounds:

```json
{
  "error": {
    "code": "out_of_range",
    "message": "The request is invalid",
    "details": {
      "field": "intervalSeconds",
      "measured": 3599,
      "minimum": 3600,
      "maximum": 2678400
    },
    "requestId": "request-id"
  }
}
```

Maximum failures carry `field`, `measured`, and `allowed`. Inverted backend bounds are configuration errors and map to HTTP 500 `internal`. The OpenAPI error schema already permits structured details, so these fields do not change its shape. Generated tests read `tests/fixtures/resource-budget-measurements-v1.json`, the same fixture the Rust and TypeScript toolkit tests use.

## Reference

- [Resource budget contract](../platform/resource-budgets-contract.md)
- [`@baukit/data-contracts` README](../../typescript/packages/data-contracts/README.md)
