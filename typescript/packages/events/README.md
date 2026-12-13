# `@baukit/events`

`@baukit/events` is the TypeScript half of Baukit's version 1 event envelope. `baukit-events` is the
Rust half.

## Exports

| Export                                                                                                       | What it is                                                                                  |
| ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------- |
| `EventEnvelopeSchema`, `EventEnvelope`                                                                       | Zod schema and type for the envelope. It rejects unknown fields.                            |
| `EventPayloadSchema`, `EventPayloadValueSchema`                                                              | The payload object: up to `MAX_EVENT_PAYLOAD_KEYS` (32) camelCase keys of JSON values.      |
| `IngestOutcomeSchema`, `IngestOutcome`                                                                       | The ingestion response, `{ outcome, ledgerEntryId }`.                                       |
| `INGEST_OUTCOME_STATUSES`                                                                                    | `granted`, `no_rule`, `capped`, `duplicate` and `rejected`.                                 |
| `validateEventEnvelope(envelope, expectedUserId, now)`                                                       | The checks that need the connection subject and the current time. Returns a code or `null`. |
| `EVENT_VALIDATION_CODES`, `EventValidationCode`                                                              | The stable codes.                                                                           |
| `EVENT_SCHEMA_VERSION`, `MAX_EVENT_AGE_SECONDS`, `MAX_EVENT_CLOCK_SKEW_SECONDS` and the other `MAX_*` limits | The contract's numbers.                                                                     |

The fields are `eventId`, `type`, `userId`, `occurredAt`, `sourceApp`, `schemaVersion` and `payload`.
The optional `traceparent` carries the W3C trace context of the span that emitted the event. It must
be a version `00` value in lowercase hex with non-zero ids; an envelope without it parses as before.
`validateEventEnvelope` returns one of these codes, checked in this order:

| Code                       | When                                                                  |
| -------------------------- | --------------------------------------------------------------------- |
| `event_schema_unsupported` | `schemaVersion` is not 1.                                             |
| `event_id_invalid`         | `eventId` is empty, padded, longer than 64 characters or has a NUL.   |
| `event_type_invalid`       | `type` is not three lower-snake-case segments, `<app>.<noun>.<verb>`. |
| `event_user_mismatch`      | `userId` differs from `expectedUserId`.                               |
| `event_too_old`            | `occurredAt` is more than seven days before `now`.                    |
| `event_in_future`          | `occurredAt` is more than five minutes after `now`.                   |

## Example

```ts
import { EventEnvelopeSchema, validateEventEnvelope } from '@baukit/events';

const envelope = EventEnvelopeSchema.parse({
  eventId: 'evt-1',
  type: 'orders.order.placed',
  userId: 'user-1',
  occurredAt: '2026-01-01T12:00:00Z',
  sourceApp: 'orders',
  schemaVersion: 1,
  payload: { orderId: 'o-1' },
});

export const accepted = validateEventEnvelope(envelope, 'user-1', '2026-01-02T12:00:00Z');
export const rejected = validateEventEnvelope(envelope, 'user-2', '2026-01-02T12:00:00Z');
// accepted is null, rejected is 'event_user_mismatch'
```

## Content Security Policy

Zod 4 calls `new Function('')` when it builds its first object schema, to find out whether it may
compile parsers. Under a CSP without `'unsafe-eval'` the browser blocks that call and reports a
violation, even though Zod catches the error. This package builds its schemas with Zod's `jitless`
setting on, so importing it and parsing with it never calls `Function`.

The setting is global. Zod keeps it on `globalThis`, so it reaches every Zod 4 copy on the page. The
package therefore puts your value back as soon as its schemas exist. If your product builds Zod object
schemas of its own, including one made with `EventEnvelopeSchema.extend(...)`, set it yourself in a
module that your entry point imports first:

```ts
import { z } from 'zod';

z.config({ jitless: true });
```

Object schemas then parse without compiled code, which is slower. Leave the setting off on a server.

## Boundaries

The package does not choose event names or payload fields. Products document and validate those
schemas at their own ingestion boundary. Persistence, authorization, delivery, the outbox and retry
policy stay in the product.

The fixture at `fixtures/events/event-envelope-v1.json` is what both halves test against, so a change
to one without the other fails. The reasoning is in
[ADR 0003](../../../docs/adr/0003-event-envelope.md). See the
[suite and platform guide](../../../docs/guide/suite-and-platform.md).
