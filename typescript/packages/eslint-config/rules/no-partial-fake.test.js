import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './no-partial-fake.js';
import { testRule } from './rule-tester.js';

testRule('no-partial-fake', rule, {
  valid: [
    'const api: Pick<Api, "list"> = { list };',
    'const value = input as unknown;',
    'await page.evaluate(() => (window as unknown as { report: () => void }).report());',
    'const flags = globalThis as unknown as { __DEV__: boolean };',
    'const statics = AbortSignal as unknown as Record<string, unknown>;',
  ],
  invalid: [
    ['const api = { list } as unknown as Api;', 'fake'],
    ['render(({ list }) as unknown as Api);', 'fake'],
    ['test("x", () => { const popup = { close }; open(popup as unknown as Window); });', 'fake'],
    ['import { AbortSignal } from "./abort"; const s = AbortSignal as unknown as Signal;', 'fake'],
    ['const payload = { limit: -1 }; create(payload as unknown as AccountValue);', 'fake'],
  ],
});

test('no-partial-fake names the form for a value that is invalid on purpose', () => {
  assert.match(rule.meta.messages.fake, /@ts-expect-error -- reason/);
});
