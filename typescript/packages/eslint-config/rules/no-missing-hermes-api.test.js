import rule from './no-missing-hermes-api.js';
import { testRule } from './rule-tester.js';

testRule(
  'no-missing-hermes-api',
  rule,
  {
    valid: [
      "new Intl.NumberFormat('de').format(1); new Intl.DateTimeFormat('de').formatToParts();",
      '[2, 1].toReversed().map(String); [2, 1].toSpliced(0, 1); Promise.withResolvers<string>();',
      'declare const signal: AbortSignal; signal.aborted;',
      "const rules = 'PluralRules' in Intl ? new Intl.PluralRules('de') : undefined;",
      "const format = typeof Intl.RelativeTimeFormat === 'function' ? new Intl.RelativeTimeFormat('de') : undefined;",
      "function name(tag: string) { try { return new Intl.DisplayNames(['de'], { type: 'language' }).of(tag); } catch { return tag; } }",
      'declare const signal: AbortSignal; signal.throwIfAborted?.();',
      'const list = { toSorted: () => [], groupBy: () => [] }; list.toSorted(); list.groupBy();',
      'class Temporal {} new Temporal();',
      'let rules: Intl.PluralRules | undefined;',
    ],
    invalid: [
      ["new Intl.PluralRules('de').select(1);", 'missing'],
      ["new Intl.RelativeTimeFormat('de').format(-1, 'day');", 'missing'],
      ["Intl.supportedValuesOf('timeZone');", 'missing'],
      [
        'async function load(signal?: AbortSignal) { signal?.throwIfAborted(); await fetch("/a"); }',
        'missing',
      ],
      [
        'declare const signal: AbortSignal; try { signal.throwIfAborted(); } catch (error) { console.error(error); }',
        'missing',
      ],
      ["try { run(); } catch { new Intl.ListFormat('de'); }", 'missing'],
      [
        'declare const rows: readonly number[]; rows.toSorted(); [1].toSorted();',
        'missing',
        'missing',
      ],
      ['Object.groupBy([1], String); new Map([[1, 2]]).keys().map(String);', 'missing', 'missing'],
      ['new FinalizationRegistry(() => undefined);', 'missing'],
    ],
  },
  { typed: true },
);
