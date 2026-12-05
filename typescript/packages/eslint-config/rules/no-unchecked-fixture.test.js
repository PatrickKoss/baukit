import rule from './no-unchecked-fixture.js';
import { testRule } from './rule-tester.js';

testRule('no-unchecked-fixture', rule, {
  valid: [
    'const fixture = parseJson(text, isFixture);',
    'const value = JSON.parse(text) as unknown;',
    'const copy = JSON.parse(JSON.stringify(fixture)) as Fixture;',
    'await page.addInitScript(() => { const state = JSON.parse(text) as State; });',
  ],
  invalid: [
    ['const fixture = JSON.parse(text) as Fixture;', 'fixture'],
    ['const ids = (JSON.parse(text) as { id: string }[]).map(({ id }) => id);', 'fixture'],
    ['const fixture = JSON.parse(text) as unknown as Fixture;', 'fixture'],
  ],
});
