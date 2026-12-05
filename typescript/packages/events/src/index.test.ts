import { readFileSync } from 'node:fs';

import { isRecord, parseJson } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import {
  EVENT_SCHEMA_VERSION,
  EventEnvelopeSchema,
  EventPayloadSchema,
  IngestOutcomeSchema,
  MAX_EVENT_AGE_SECONDS,
  MAX_EVENT_CLOCK_SKEW_SECONDS,
  MAX_EVENT_ID_CHARACTERS,
  MAX_EVENT_PAYLOAD_KEYS,
  MAX_EVENT_TYPE_SEGMENT_CHARACTERS,
  validateEventEnvelope,
  type EventEnvelope,
  type EventValidationCode,
} from './index.js';

interface FixtureDocument {
  contract_version: number;
  representation: Record<string, unknown>;
  constants: {
    schema_version: number;
    maximum_event_id_characters: number;
    maximum_event_type_segment_characters: number;
    maximum_event_age_seconds: number;
    maximum_payload_keys: number;
    maximum_clock_skew_seconds: number;
  };
  cases: {
    name: string;
    input: { envelope: EventEnvelope; expected_user_id: string; now: string };
    expected_code: EventValidationCode | null;
  }[];
}

const fixtureUrl = new URL('../../../../fixtures/events/event-envelope-v1.json', import.meta.url);
const isFixtureDocument = (value: unknown): value is FixtureDocument =>
  isRecord(value) &&
  Array.isArray(value['cases']) &&
  isRecord(value['constants']) &&
  isRecord(value['representation']);
const fixtures = parseJson(readFileSync(fixtureUrl, 'utf8'), isFixtureDocument);
if (fixtures === undefined) throw new Error('fixtures has an unexpected shape');

describe('event envelope fixtures', () => {
  it('pins the contract representation and constants', () => {
    expect(fixtures.contract_version).toBe(EVENT_SCHEMA_VERSION);
    expect(fixtures.representation['timestamps']).toBe('rfc3339_utc_z');
    expect(fixtures.constants).toEqual({
      schema_version: EVENT_SCHEMA_VERSION,
      maximum_event_id_characters: MAX_EVENT_ID_CHARACTERS,
      maximum_event_type_segment_characters: MAX_EVENT_TYPE_SEGMENT_CHARACTERS,
      maximum_event_age_seconds: MAX_EVENT_AGE_SECONDS,
      maximum_payload_keys: MAX_EVENT_PAYLOAD_KEYS,
      maximum_clock_skew_seconds: MAX_EVENT_CLOCK_SKEW_SECONDS,
    });
  });

  it.each(fixtures.cases)('$name', ({ input, expected_code: expectedCode }) => {
    expect(validateEventEnvelope(input.envelope, input.expected_user_id, input.now)).toBe(
      expectedCode,
    );
  });

  it.each(fixtures.cases.filter(({ expected_code: code }) => code === null))(
    'zod accepts $name',
    ({ input }) => {
      expect(EventEnvelopeSchema.parse(input.envelope)).toEqual(input.envelope);
    },
  );

  it.each(
    fixtures.cases.filter(
      ({ expected_code: code }) =>
        code === 'event_id_invalid' ||
        code === 'event_type_invalid' ||
        code === 'event_schema_unsupported',
    ),
  )('zod reports the stable code for $name', ({ input, expected_code: expectedCode }) => {
    const result = EventEnvelopeSchema.safeParse(input.envelope);
    expect(result.success).toBe(false);
    if (result.success) return;
    expect(result.error.issues.map(({ message }) => message)).toContain(expectedCode);
  });
});

describe('wire names', () => {
  it('accepts camelCase payload keys and rejects snake_case ones', () => {
    expect(EventPayloadSchema.safeParse({ durationMinutes: 42, workoutId: 'w-1' }).success).toBe(
      true,
    );
    expect(EventPayloadSchema.safeParse({ duration_minutes: 42 }).success).toBe(false);
    expect(EventPayloadSchema.safeParse({ DurationMinutes: 42 }).success).toBe(false);
  });

  it('parses the ingestion outcome with ledgerEntryId only', () => {
    expect(IngestOutcomeSchema.parse({ outcome: 'granted', ledgerEntryId: 'entry-1' })).toEqual({
      outcome: 'granted',
      ledgerEntryId: 'entry-1',
    });
    expect(
      IngestOutcomeSchema.safeParse({ outcome: 'granted', ledger_entry_id: 'entry-1' }).success,
    ).toBe(false);
  });

  it('rejects snake_case envelope fields', () => {
    const [canonical] = fixtures.cases;
    if (canonical === undefined) throw new Error('fixture corpus is empty');
    const { eventId, ...rest } = canonical.input.envelope;
    expect(EventEnvelopeSchema.safeParse({ ...rest, event_id: eventId }).success).toBe(false);
  });
});

interface GeneratedCase {
  name: string;
  envelope: unknown;
  expected: { parses: boolean; code: EventValidationCode | null };
}

interface GeneratedDocument {
  now: string;
  expectedUserId: string;
  cases: GeneratedCase[];
}

const generatedUrl = new URL('../../../../fixtures/events/generated-v1.json', import.meta.url);
const isGeneratedDocument = (value: unknown): value is GeneratedDocument =>
  isRecord(value) && Array.isArray(value['cases']);
const generated = parseJson(readFileSync(generatedUrl, 'utf8'), isGeneratedDocument);
if (generated === undefined) throw new Error('generated has an unexpected shape');

describe('Rust-generated envelope corpus', () => {
  it.each(generated.cases)('$name', ({ envelope, expected }) => {
    const parsed = EventEnvelopeSchema.safeParse(envelope);
    if (!parsed.success) {
      // zod reports id, type and schema codes at parse time; Rust reports them on validate.
      if (expected.parses) {
        expect(parsed.error.issues.map(({ message }) => message)).toContain(expected.code);
      }
      return;
    }
    expect(expected.parses).toBe(true);
    expect(validateEventEnvelope(parsed.data, generated.expectedUserId, generated.now)).toBe(
      expected.code,
    );
  });
});

describe('traceparent', () => {
  const traceparent = '00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01';
  const base = {
    eventId: 'evt-1',
    type: 'orders.order.placed',
    userId: 'user-1',
    occurredAt: '2026-01-01T12:00:00Z',
    sourceApp: 'orders',
    schemaVersion: 1,
    payload: {},
  };

  it('parses an envelope without it', () => {
    const parsed = EventEnvelopeSchema.parse(base);
    expect(parsed.traceparent).toBeUndefined();
  });

  it('round-trips an envelope with it', () => {
    const parsed = EventEnvelopeSchema.parse({ ...base, traceparent });
    expect(EventEnvelopeSchema.parse(JSON.parse(JSON.stringify(parsed)))).toEqual({
      ...base,
      traceparent,
    });
  });

  it('rejects a malformed value', () => {
    expect(
      EventEnvelopeSchema.safeParse({ ...base, traceparent: 'not-a-traceparent' }).success,
    ).toBe(false);
  });
});
