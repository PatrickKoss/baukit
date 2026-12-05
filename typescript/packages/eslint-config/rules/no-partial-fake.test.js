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
    ['test("x", () => { open(popup as unknown as Window); });', 'fake'],
  ],
});
