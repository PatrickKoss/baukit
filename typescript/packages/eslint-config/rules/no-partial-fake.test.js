import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './no-partial-fake.js';
import { testRule } from './rule-tester.js';

testRule('no-partial-fake', rule, {
  valid: [
    'const api: Pick<Api, "list"> = { list };',
    'const value = input as unknown;',
    'await page.evaluate(() => (window as unknown as { report: () => void }).report());',
  ],
  invalid: [
    ['const api = { list } as unknown as Api;', 'fake'],
    ['render(({ list }) as unknown as Api);', 'fake'],
    ['test("x", () => { const popup = { close }; open(popup as unknown as Window); });', 'fake'],
    ['const flags = globalThis as unknown as { __DEV__: boolean };', 'fake'],
    ['const statics = AbortSignal as unknown as Record<string, unknown>;', 'fake'],
    [
      'jest.spyOn(AppState, "addEventListener").mockImplementation(((event: string) => ({ remove })) as unknown as typeof AppState.addEventListener);',
      'fake',
    ],
    ['const payload = { limit: -1 }; create(payload as unknown as AccountValue);', 'fake'],
  ],
});

test('no-partial-fake names the cast-free forms and no suppression', () => {
  const { fake } = rule.meta.messages;
  assert.match(fake, /validator take `unknown`/);
  assert.match(fake, /Reflect\.set/);
  assert.match(fake, /spyOn/);
  assert.match(fake, /as JSON through the parser/);
  assert.doesNotMatch(fake, /@ts-expect-error/);
});
