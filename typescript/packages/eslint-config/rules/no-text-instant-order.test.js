import rule from './no-text-instant-order.js';
import { testRule } from './rule-tester.js';

const ROWS = 'declare const a: { created_at: string; readAt: string | null; at_ms: number };\n';

const SEEN =
  'interface Seen { seenAt: string } declare const x: Seen; declare const y: Seen; x.seenAt < y.seenAt;\n';

testRule(
  'no-text-instant-order',
  rule,
  {
    valid: [
      `${SEEN}const toSeen = (time: number): Seen => ({ seenAt: new Date(time).toISOString() });`,
      `${ROWS}a.at_ms < 5;`,
      'declare const a: { createdAt: number }; declare const b: typeof a; a.createdAt < b.createdAt;',
      'declare const startedAt: Date; startedAt < new Date();',
      `${ROWS}a.created_at === a.readAt;`,
      'declare const a: { name: string }; a.name.localeCompare(a.name);',
      'declare const a: { day: string }; a.day < a.day;',
      "import { compareInstants } from '@baukit/localization-core'; declare const a: { created_at: string }; compareInstants(a.created_at, a.created_at) < 0;",
      `${ROWS}Date.parse(a.created_at) < Date.now();`,
      `${ROWS}a.readAt !== null && a.readAt >= a.created_at;`,
      'declare const log: { lastSuccessAt: string; lastFailure: { at: string } }; const lastFailure = log.lastFailure; lastFailure.at > log.lastSuccessAt;',
      `${ROWS}const { at_ms } = a; const readAt = a.readAt; (readAt ?? '') === '' || readAt! > a.created_at;`,
    ],
    invalid: [
      [`${SEEN}const toSeen = (seenAt: string): Seen => ({ seenAt });`, 'order'],
      [`${ROWS}[a].sort((x, y) => x.created_at.localeCompare(y.created_at));`, 'order'],
      [`${ROWS}declare const b: typeof a; b.created_at >= a.created_at;`, 'order'],
      [
        'declare const s: Record<string, { syncedAt: string }>; s.local!.syncedAt > s.server!.syncedAt;',
        'order',
      ],
      [`${ROWS}declare const now: string; a['created_at'] < now;`, 'order'],
      [`${ROWS}declare const now: string; now > a.created_at;`, 'order'],
      [`${ROWS}declare const b: typeof a; (b.readAt ?? '') < a.created_at;`, 'order'],
      [
        `${ROWS}const updatedAt = a.created_at; declare const b: typeof a; b.readAt!.localeCompare(updatedAt);`,
        'order',
      ],
    ],
  },
  { typed: true },
);
